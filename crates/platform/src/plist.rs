//! `Info.plist` and launch agent plist generation for macOS bundles
//! ([`info_plist`](crate::info_plist), [`agent_plist`], the agents' helper's
//! [`helper_plist`]), on every host so any
//! machine can package the app.
//!
//! Borrowed Serde views describe the bundle metadata; [`ser`] owns XML
//! encoding, escaping and the plist type mapping. Optional declarations are
//! omitted by the views, while empty dictionaries (Finder's required context)
//! remain explicit. Sequences stream from the associations without collecting
//! an intermediate plist tree.

use std::borrow::Cow;

use serde::{Serialize, Serializer, ser::SerializeMap};

use crate::{
	Agent, AppIdentity, Associations, FileRole, FileType, UrlScheme, associations::folder_action,
};

mod ser;
#[cfg(test)]
mod tests;

/// The folder type a bundle opens for [`Associations::folders`]: plain
/// folders and volumes, not packages such as apps.
pub const FOLDER_UTI: &str = "public.folder";

/// The `NSMessage` of the folders' Finder service: the services provider's
/// `openFolders:userData:error:` (`mac::app_events`).
const FOLDER_MESSAGE: &str = "openFolders";

/// See [`crate::info_plist`].
pub fn info_plist(
	app: &AppIdentity,
	associations: &Associations,
	executable: &str,
	version: &str,
	icon: Option<&str>,
) -> String {
	ser::to_string(&Info { app, associations, executable, version, icon })
		.expect("bundle metadata uses supported plist types")
}

/// The plist of `app`'s launch agent `agent` ([`Agent`]), at
/// `Contents/Library/LaunchAgents/<label>.plist` in the bundle whose
/// executable is `executable`.
///
/// launchd runs it on demand, and at load (on registration and at each
/// login) for an [`Agent::at_login`] one; nothing keeps it alive. It runs
/// `Contents/MacOS/<executable>`, for an [`Agent::in_helper`] one the
/// helper's (`<helper>/Contents/MacOS/<executable>`, `<helper>` being
/// [`helper_bundle`]), with
/// the agent's arguments, with an app's resource limits (`Interactive`: it
/// serves the app's windows) and
/// leaving what it started running when it exits, as a process the app
/// spawned would. System Settings lists it under the app.
pub fn agent_plist(app: &AppIdentity, agent: &Agent, executable: &str) -> String {
	ser::to_string(&LaunchAgent {
		label:                 agent.label(&app.id),
		program:               if agent.helper {
			format!("{}/Contents/MacOS/{executable}", helper_bundle(app))
		} else {
			format!("Contents/MacOS/{executable}")
		},
		arguments:             Sequence(
			std::iter::once(executable).chain(agent.args.iter().copied()),
		),
		bundles:               [app.id.as_str()],
		process_type:          "Interactive",
		abandon_process_group: true,
		run_at_load:           agent.at_login.then_some(true),
	})
	.expect("launch agent metadata uses supported plist types")
}

/// Where `app`'s helper is in its bundle.
///
/// The helper is the background app its [`Agent::in_helper`]
/// agents run from: `Contents/Helpers/<App> <helper>.app`
/// ([`MacBundle::helper`](crate::MacBundle::helper)). It holds a copy of the
/// app's executable and an `Info.plist` of its own ([`helper_plist`]).
pub fn helper_bundle(app: &AppIdentity) -> String {
	format!("Contents/Helpers/{}.app", helper_name(app))
}

/// The `Info.plist` of `app`'s helper ([`helper_bundle`]) whose executable
/// is `executable`.
///
/// Bundle id `<app id>.<helper, lowercased>`, name `<App> <helper>`,
/// `version`, the `icon` file in its `Contents/Resources`
/// (`CFBundleIconFile`, without `.icns`), the app's `LSMinimumSystemVersion`
/// and privacy usage descriptions (the system asks for what the programs it
/// starts use under its name), and `LSBackgroundOnly`: no Dock icon or menu
/// bar, and opening the app never reaches it. It declares none of the app's
/// associations.
pub fn helper_plist(
	app: &AppIdentity,
	executable: &str,
	version: &str,
	icon: Option<&str>,
) -> String {
	ser::to_string(&HelperInfo { app, executable, version, icon })
		.expect("bundle metadata uses supported plist types")
}

/// `<App> <helper>`: the name of `app`'s helper ([`helper_bundle`]).
fn helper_name(app: &AppIdentity) -> String {
	format!("{} {}", app.name, app.bundle.mac.helper)
}

/// The keys every bundle `<app> bundle` writes declares first.
fn serialize_identity<M: SerializeMap>(
	map: &mut M,
	id: &str,
	name: &str,
	executable: &str,
	version: &str,
	min_version: &str,
) -> Result<(), M::Error> {
	for (key, value) in [
		("CFBundleIdentifier", id),
		("CFBundleName", name),
		("CFBundleDisplayName", name),
		("CFBundleExecutable", executable),
		("CFBundlePackageType", "APPL"),
		("CFBundleShortVersionString", version),
		("CFBundleVersion", version),
		("CFBundleInfoDictionaryVersion", "6.0"),
		("LSMinimumSystemVersion", min_version),
	] {
		map.serialize_entry(key, value)?;
	}
	Ok(())
}

struct HelperInfo<'a> {
	app:        &'a AppIdentity,
	executable: &'a str,
	version:    &'a str,
	icon:       Option<&'a str>,
}

impl Serialize for HelperInfo<'_> {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		let app = self.app;
		let id = format!("{}.{}", app.id, app.bundle.mac.helper.to_ascii_lowercase());
		let name = helper_name(app);
		let mut map = serializer.serialize_map(None)?;
		serialize_identity(
			&mut map,
			&id,
			&name,
			self.executable,
			self.version,
			app.bundle.mac.min_version,
		)?;
		if let Some(icon) = self.icon {
			map.serialize_entry("CFBundleIconFile", icon)?;
		}
		map.serialize_entry("LSBackgroundOnly", &true)?;
		for (key, reason) in app.bundle.usage {
			map.serialize_entry(key, reason)?;
		}
		map.end()
	}
}

struct Info<'a> {
	app:          &'a AppIdentity,
	associations: &'a Associations,
	executable:   &'a str,
	version:      &'a str,
	icon:         Option<&'a str>,
}

impl Serialize for Info<'_> {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		let mut map = serializer.serialize_map(None)?;
		serialize_identity(
			&mut map,
			&self.app.id,
			&self.app.name,
			self.executable,
			self.version,
			self.app.bundle.mac.min_version,
		)?;
		if let Some(icon) = self.icon {
			map.serialize_entry("CFBundleIconFile", icon)?;
		}
		map.serialize_entry("NSHighResolutionCapable", &true)?;
		map.serialize_entry("NSSupportsAutomaticGraphicsSwitching", &true)?;
		let bundle = &self.app.bundle;
		if bundle.mac.one_time_codes_need_content_type {
			map.serialize_entry("NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac", &true)?;
		}
		if bundle.mac.web_content_arbitrary_loads {
			map.serialize_entry("NSAppTransportSecurity", &TransportSecurity {
				arbitrary_web_content: true,
			})?;
		}
		for (key, reason) in bundle.usage {
			map.serialize_entry(key, reason)?;
		}
		for (key, value) in bundle.mac.plist {
			map.serialize_entry(key, value)?;
		}
		let associations = self.associations;
		if !associations.schemes.is_empty() {
			map.serialize_entry(
				"CFBundleURLTypes",
				&Sequence(associations.schemes.iter().map(UrlType::from)),
			)?;
		}
		if !associations.file_types.is_empty() || associations.folders {
			let documents = associations
				.file_types
				.iter()
				.map(DocumentType::from)
				.chain(
					associations
						.folders
						.then_some(())
						.into_iter()
						.map(|()| DocumentType::folder()),
				);
			map.serialize_entry("CFBundleDocumentTypes", &Sequence(documents))?;
		}
		if associations.folders {
			// Even an empty required context shows the Finder service without
			// the user having to enable it first.
			map.serialize_entry("NSServices", &[FolderService {
				menu:       ServiceMenu { default: folder_action(self.app) },
				message:    FOLDER_MESSAGE,
				port:       &self.app.name,
				context:    EmptyDictionary {},
				file_types: [FOLDER_UTI],
			}])?;
		}
		let exported = associations
			.file_types
			.iter()
			.filter_map(ExportedType::from_file);
		if exported.clone().next().is_some() {
			map.serialize_entry("UTExportedTypeDeclarations", &Sequence(exported))?;
		}
		map.end()
	}
}

/// A value of an app's own `Info.plist` key
/// ([`MacBundle::plist`](crate::MacBundle::plist)), constant so apps declare
/// it statically.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlistValue {
	/// `<true/>` or `<false/>`.
	Bool(bool),
	/// `<integer>`.
	Integer(i64),
	/// `<string>`.
	String(&'static str),
	/// `<array>`.
	Array(&'static [Self]),
	/// `<dict>`, keys in order.
	Dict(&'static [(&'static str, Self)]),
}

impl Serialize for PlistValue {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		match *self {
			Self::Bool(value) => serializer.serialize_bool(value),
			Self::Integer(value) => serializer.serialize_i64(value),
			Self::String(value) => serializer.serialize_str(value),
			Self::Array(items) => serializer.collect_seq(items),
			Self::Dict(entries) => {
				let mut map = serializer.serialize_map(Some(entries.len()))?;
				for (key, value) in entries {
					map.serialize_entry(key, value)?;
				}
				map.end()
			},
		}
	}
}

/// Borrows an iterator instead of collecting a second copy of the metadata.
struct Sequence<I>(I);

impl<I> Serialize for Sequence<I>
where
	I: Iterator + Clone,
	I::Item: Serialize,
{
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serializer.collect_seq(self.0.clone())
	}
}

#[derive(Serialize)]
struct TransportSecurity {
	#[serde(rename = "NSAllowsArbitraryLoadsInWebContent")]
	arbitrary_web_content: bool,
}

#[derive(Serialize)]
struct UrlType<'a> {
	#[serde(rename = "CFBundleURLName")]
	name:    &'a str,
	#[serde(rename = "CFBundleTypeRole")]
	role:    &'static str,
	#[serde(rename = "CFBundleURLSchemes")]
	schemes: [&'a str; 1],
}

impl<'a> From<&'a UrlScheme> for UrlType<'a> {
	fn from(scheme: &'a UrlScheme) -> Self {
		Self { name: &scheme.name, role: "Viewer", schemes: [&scheme.scheme] }
	}
}

#[derive(Serialize)]
struct DocumentType<'a> {
	#[serde(rename = "CFBundleTypeName")]
	name:          &'a str,
	#[serde(rename = "CFBundleTypeRole")]
	role:          &'static str,
	#[serde(rename = "LSHandlerRank")]
	rank:          &'static str,
	#[serde(rename = "LSItemContentTypes", skip_serializing_if = "Option::is_none")]
	content_types: Option<[&'a str; 1]>,
	#[serde(rename = "CFBundleTypeExtensions", skip_serializing_if = "<[String]>::is_empty")]
	extensions:    &'a [String],
	#[serde(rename = "CFBundleTypeMIMETypes", skip_serializing_if = "<[String]>::is_empty")]
	mime_types:    &'a [String],
	#[serde(rename = "CFBundleTypeIconFile", skip_serializing_if = "Option::is_none")]
	icon:          Option<Cow<'a, str>>,
}

impl<'a> From<&'a FileType> for DocumentType<'a> {
	fn from(kind: &'a FileType) -> Self {
		Self {
			name:          &kind.name,
			role:          match kind.role {
				FileRole::Editor => "Editor",
				FileRole::Viewer => "Viewer",
			},
			rank:          if kind.uti.is_some() {
				"Owner"
			} else {
				"Alternate"
			},
			content_types: kind.uti.as_deref().map(|uti| [uti]),
			extensions:    if kind.uti.is_some() {
				&[]
			} else {
				&kind.extensions
			},
			mime_types:    if kind.uti.is_some() {
				&[]
			} else {
				&kind.mime_types
			},
			icon:          document_icon(kind),
		}
	}
}

impl DocumentType<'_> {
	const fn folder() -> Self {
		// Folders dropped on the Dock icon; Finder keeps opening them.
		Self {
			name:          "Folder",
			role:          "Viewer",
			rank:          "Alternate",
			content_types: Some([FOLDER_UTI]),
			extensions:    &[],
			mime_types:    &[],
			icon:          None,
		}
	}
}

#[derive(Serialize)]
struct FolderService<'a> {
	#[serde(rename = "NSMenuItem")]
	menu:       ServiceMenu,
	#[serde(rename = "NSMessage")]
	message:    &'static str,
	#[serde(rename = "NSPortName")]
	port:       &'a str,
	#[serde(rename = "NSRequiredContext")]
	context:    EmptyDictionary,
	#[serde(rename = "NSSendFileTypes")]
	file_types: [&'static str; 1],
}

#[derive(Serialize)]
struct ServiceMenu {
	default: String,
}

#[derive(Serialize)]
struct EmptyDictionary {}

#[derive(Serialize)]
struct ExportedType<'a> {
	#[serde(rename = "UTTypeIdentifier")]
	identifier:  &'a str,
	#[serde(rename = "UTTypeDescription")]
	description: &'a str,
	#[serde(rename = "UTTypeConformsTo")]
	conforms_to: [&'static str; 1],
	#[serde(rename = "UTTypeTagSpecification")]
	tags:        TypeTags<'a>,
	#[serde(rename = "UTTypeIconFile", skip_serializing_if = "Option::is_none")]
	icon:        Option<Cow<'a, str>>,
}

impl<'a> ExportedType<'a> {
	fn from_file(kind: &'a FileType) -> Option<Self> {
		Some(Self {
			identifier:  kind.uti.as_deref()?,
			description: &kind.name,
			conforms_to: ["public.data"],
			tags:        TypeTags { extensions: &kind.extensions, mime_types: &kind.mime_types },
			icon:        document_icon(kind),
		})
	}
}

#[derive(Serialize)]
struct TypeTags<'a> {
	#[serde(rename = "public.filename-extension", skip_serializing_if = "<[String]>::is_empty")]
	extensions: &'a [String],
	#[serde(rename = "public.mime-type", skip_serializing_if = "<[String]>::is_empty")]
	mime_types: &'a [String],
}

fn document_icon(kind: &FileType) -> Option<Cow<'_, str>> {
	kind
		.icon
		.as_ref()?
		.file_name()
		.map(|name| name.to_string_lossy())
}

#[derive(Serialize)]
struct LaunchAgent<'a, I: Iterator + Clone>
where
	I::Item: Serialize,
{
	#[serde(rename = "Label")]
	label:                 String,
	#[serde(rename = "BundleProgram")]
	program:               String,
	#[serde(rename = "ProgramArguments", bound(serialize = "I::Item: Serialize"))]
	arguments:             Sequence<I>,
	#[serde(rename = "AssociatedBundleIdentifiers")]
	bundles:               [&'a str; 1],
	#[serde(rename = "ProcessType")]
	process_type:          &'static str,
	#[serde(rename = "AbandonProcessGroup")]
	abandon_process_group: bool,
	#[serde(rename = "RunAtLoad", skip_serializing_if = "Option::is_none")]
	run_at_load:           Option<bool>,
}
