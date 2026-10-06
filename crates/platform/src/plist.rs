//! `Info.plist` and launch agent plist generation for macOS bundles
//! ([`info_plist`](crate::info_plist), [`agent_plist`]), on every host so any
//! machine can package the app.

use std::fmt::Write;

use crate::{Agent, AppIdentity, Associations, FileRole, associations::folder_action};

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
	let mut out = String::from(concat!(
		"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
		"<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
		"\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
		"<plist version=\"1.0\">\n<dict>\n",
	));
	for (key, value) in [
		("CFBundleIdentifier", app.id.as_str()),
		("CFBundleName", app.name.as_str()),
		("CFBundleDisplayName", app.name.as_str()),
		("CFBundleExecutable", executable),
		("CFBundlePackageType", "APPL"),
		("CFBundleShortVersionString", version),
		("CFBundleVersion", version),
		("CFBundleInfoDictionaryVersion", "6.0"),
		("LSMinimumSystemVersion", "13.0"),
	] {
		entry(&mut out, 1, key, value);
	}
	if let Some(icon) = icon {
		entry(&mut out, 1, "CFBundleIconFile", icon);
	}
	line(&mut out, 1, "<key>NSHighResolutionCapable</key>");
	line(&mut out, 1, "<true/>");
	line(&mut out, 1, "<key>NSSupportsAutomaticGraphicsSwitching</key>");
	line(&mut out, 1, "<true/>");
	for &(key, reason) in app.usage {
		entry(&mut out, 1, key, reason);
	}
	if !associations.schemes.is_empty() {
		line(&mut out, 1, "<key>CFBundleURLTypes</key>");
		line(&mut out, 1, "<array>");
		for scheme in &associations.schemes {
			line(&mut out, 2, "<dict>");
			entry(&mut out, 3, "CFBundleURLName", &scheme.name);
			entry(&mut out, 3, "CFBundleTypeRole", "Viewer");
			strings(&mut out, 3, "CFBundleURLSchemes", [scheme.scheme.as_str()]);
			line(&mut out, 2, "</dict>");
		}
		line(&mut out, 1, "</array>");
	}
	if !associations.file_types.is_empty() || associations.folders {
		line(&mut out, 1, "<key>CFBundleDocumentTypes</key>");
		line(&mut out, 1, "<array>");
		for kind in &associations.file_types {
			line(&mut out, 2, "<dict>");
			entry(&mut out, 3, "CFBundleTypeName", &kind.name);
			let role = match kind.role {
				FileRole::Editor => "Editor",
				FileRole::Viewer => "Viewer",
			};
			entry(&mut out, 3, "CFBundleTypeRole", role);
			let rank = if kind.uti.is_some() {
				"Owner"
			} else {
				"Alternate"
			};
			entry(&mut out, 3, "LSHandlerRank", rank);
			if let Some(uti) = &kind.uti {
				strings(&mut out, 3, "LSItemContentTypes", [uti.as_str()]);
			} else {
				strings(
					&mut out,
					3,
					"CFBundleTypeExtensions",
					kind.extensions.iter().map(String::as_str),
				);
				strings(
					&mut out,
					3,
					"CFBundleTypeMIMETypes",
					kind.mime_types.iter().map(String::as_str),
				);
			}
			if let Some(icon) = kind.icon.as_ref().and_then(|icon| icon.file_name()) {
				entry(&mut out, 3, "CFBundleTypeIconFile", &icon.to_string_lossy());
			}
			line(&mut out, 2, "</dict>");
		}
		if associations.folders {
			// Folders dropped on the Dock icon; Finder keeps opening them.
			line(&mut out, 2, "<dict>");
			entry(&mut out, 3, "CFBundleTypeName", "Folder");
			entry(&mut out, 3, "CFBundleTypeRole", "Viewer");
			entry(&mut out, 3, "LSHandlerRank", "Alternate");
			strings(&mut out, 3, "LSItemContentTypes", [FOLDER_UTI]);
			line(&mut out, 2, "</dict>");
		}
		line(&mut out, 1, "</array>");
	}
	if associations.folders {
		// Finder's Services (Quick Actions) menu for selected folders; a
		// required context, even an empty one, has it shown without the user
		// enabling it first.
		line(&mut out, 1, "<key>NSServices</key>");
		line(&mut out, 1, "<array>");
		line(&mut out, 2, "<dict>");
		line(&mut out, 3, "<key>NSMenuItem</key>");
		line(&mut out, 3, "<dict>");
		entry(&mut out, 4, "default", &folder_action(app));
		line(&mut out, 3, "</dict>");
		entry(&mut out, 3, "NSMessage", FOLDER_MESSAGE);
		entry(&mut out, 3, "NSPortName", &app.name);
		line(&mut out, 3, "<key>NSRequiredContext</key>");
		line(&mut out, 3, "<dict/>");
		strings(&mut out, 3, "NSSendFileTypes", [FOLDER_UTI]);
		line(&mut out, 2, "</dict>");
		line(&mut out, 1, "</array>");
	}
	let exported: Vec<_> = associations
		.file_types
		.iter()
		.filter_map(|kind| kind.uti.as_ref().map(|uti| (kind, uti)))
		.collect();
	if !exported.is_empty() {
		line(&mut out, 1, "<key>UTExportedTypeDeclarations</key>");
		line(&mut out, 1, "<array>");
		for (kind, uti) in exported {
			line(&mut out, 2, "<dict>");
			entry(&mut out, 3, "UTTypeIdentifier", uti);
			entry(&mut out, 3, "UTTypeDescription", &kind.name);
			strings(&mut out, 3, "UTTypeConformsTo", ["public.data"]);
			line(&mut out, 3, "<key>UTTypeTagSpecification</key>");
			line(&mut out, 3, "<dict>");
			strings(
				&mut out,
				4,
				"public.filename-extension",
				kind.extensions.iter().map(String::as_str),
			);
			strings(&mut out, 4, "public.mime-type", kind.mime_types.iter().map(String::as_str));
			line(&mut out, 3, "</dict>");
			if let Some(icon) = kind.icon.as_ref().and_then(|icon| icon.file_name()) {
				entry(&mut out, 3, "UTTypeIconFile", &icon.to_string_lossy());
			}
			line(&mut out, 2, "</dict>");
		}
		line(&mut out, 1, "</array>");
	}
	out.push_str("</dict>\n</plist>\n");
	out
}

/// The plist of `app`'s launch agent `agent` ([`Agent`]), at
/// `Contents/Library/LaunchAgents/<label>.plist` in the bundle whose
/// executable is `executable`.
///
/// launchd runs it on demand only (nothing runs it at load or keeps it
/// alive): `Contents/MacOS/<executable>` with the agent's arguments, with an
/// app's resource limits (`Interactive`: it serves the app's windows) and
/// leaving what it started running when it exits, as a process the app
/// spawned would. System Settings lists it under the app.
pub fn agent_plist(app: &AppIdentity, agent: &Agent, executable: &str) -> String {
	let mut out = String::from(concat!(
		"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
		"<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
		"\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
		"<plist version=\"1.0\">\n<dict>\n",
	));
	entry(&mut out, 1, "Label", &agent.label(&app.id));
	entry(&mut out, 1, "BundleProgram", &format!("Contents/MacOS/{executable}"));
	let args = std::iter::once(executable).chain(agent.args.iter().copied());
	strings(&mut out, 1, "ProgramArguments", args);
	strings(&mut out, 1, "AssociatedBundleIdentifiers", [app.id.as_str()]);
	entry(&mut out, 1, "ProcessType", "Interactive");
	line(&mut out, 1, "<key>AbandonProcessGroup</key>");
	line(&mut out, 1, "<true/>");
	out.push_str("</dict>\n</plist>\n");
	out
}

/// Appends `text` at `depth` tabs.
fn line(out: &mut String, depth: usize, text: &str) {
	for _ in 0..depth {
		out.push('\t');
	}
	out.push_str(text);
	out.push('\n');
}

/// Appends a string entry.
fn entry(out: &mut String, depth: usize, key: &str, value: &str) {
	line(out, depth, &format!("<key>{}</key>", escape(key)));
	line(out, depth, &format!("<string>{}</string>", escape(value)));
}

/// Appends a string-array entry (nothing for no values).
fn strings<'a>(
	out: &mut String,
	depth: usize,
	key: &str,
	values: impl IntoIterator<Item = &'a str>,
) {
	let mut values = values.into_iter().peekable();
	if values.peek().is_none() {
		return;
	}
	line(out, depth, &format!("<key>{}</key>", escape(key)));
	line(out, depth, "<array>");
	for value in values {
		let mut item = String::new();
		let _ = write!(item, "<string>{}</string>", escape(value));
		line(out, depth + 1, &item);
	}
	line(out, depth, "</array>");
}

/// XML-escapes `text`.
fn escape(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for ch in text.chars() {
		match ch {
			'&' => out.push_str("&amp;"),
			'<' => out.push_str("&lt;"),
			'>' => out.push_str("&gt;"),
			'"' => out.push_str("&quot;"),
			_ => out.push(ch),
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{FileType, UrlScheme};

	fn app() -> AppIdentity {
		AppIdentity {
			id:     String::from("so.stencil.example"),
			name:   String::from("Example & Co"),
			icon:   None,
			usage:  &[],
			agents: &[],
		}
	}

	#[test]
	fn an_agent_runs_the_bundled_executable_on_demand_under_the_app() {
		let agent = Agent::new("daemon", &["daemon", "--quiet"]);
		let plist = agent_plist(&app(), &agent, "example");
		assert!(plist.contains("<key>Label</key>\n\t<string>so.stencil.example.daemon</string>"));
		assert!(
			plist.contains("<key>BundleProgram</key>\n\t<string>Contents/MacOS/example</string>")
		);
		assert!(plist.contains(concat!(
			"<key>ProgramArguments</key>\n\t<array>\n\t\t<string>example</string>\n",
			"\t\t<string>daemon</string>\n\t\t<string>--quiet</string>\n\t</array>"
		)));
		assert!(plist.contains(
			"<key>AssociatedBundleIdentifiers</key>\n\t<array>\n\t\t<string>so.stencil.example</\
			 string>"
		));
		// Started on demand only: launchd neither runs it at login nor
		// restarts it after it idles out.
		assert!(!plist.contains("RunAtLoad") && !plist.contains("KeepAlive"));
	}

	#[test]
	fn usage_descriptions_are_escaped_string_entries() {
		let app =
			AppIdentity { usage: &[("NSMicrophoneUsageDescription", "Programs <run> here")], ..app() };
		let plist = info_plist(&app, &Associations::default(), "example", "1", None);
		assert!(plist.contains(
			"<key>NSMicrophoneUsageDescription</key>\n\t<string>Programs &lt;run&gt; here</string>"
		));
	}

	#[test]
	fn declares_schemes_and_both_kinds_of_file_types() {
		let associations = Associations {
			schemes:    vec![UrlScheme {
				scheme: String::from("example"),
				name:   String::from("Example link"),
			}],
			file_types: vec![
				FileType {
					name:       String::from("Example workspace"),
					extensions: vec![String::from("example")],
					mime_types: Vec::new(),
					role:       FileRole::Editor,
					uti:        Some(String::from("so.stencil.example.workspace")),
					icon:       Some("assets/doc.icns".into()),
				},
				FileType {
					name:       String::from("Markdown"),
					extensions: vec![String::from("md")],
					mime_types: vec![String::from("text/markdown")],
					role:       FileRole::Viewer,
					uti:        None,
					icon:       None,
				},
			],
			folders:    false,
			terminal:   false,
		};
		let plist = info_plist(&app(), &associations, "example", "0.1.0", Some("Example"));
		assert!(plist.contains("<key>CFBundleIconFile</key>\n\t<string>Example</string>"));
		assert!(plist.contains("<string>Example &amp; Co</string>"));
		assert!(plist.contains(
			"<key>CFBundleURLSchemes</key>\n\t\t\t<array>\n\t\t\t\t<string>example</string>"
		));
		// A type the app defines is owned, named by its UTI and exported.
		assert!(plist.contains("<string>Owner</string>"));
		assert!(plist.contains(
			"<key>LSItemContentTypes</key>\n\t\t\t<array>\n\t\t\t\t<string>so.stencil.example.\
			 workspace</string>"
		));
		assert!(plist.contains(
			"<key>UTTypeIdentifier</key>\n\t\t\t<string>so.stencil.example.workspace</string>"
		));
		assert!(plist.contains("<key>UTTypeIconFile</key>\n\t\t\t<string>doc.icns</string>"));
		// An existing type is an alternate handler found by extension.
		assert!(plist.contains("<string>Alternate</string>"));
		assert!(plist.contains(
			"<key>CFBundleTypeExtensions</key>\n\t\t\t<array>\n\t\t\t\t<string>md</string>"
		));
		assert_eq!(plist.matches("<key>UTTypeIdentifier</key>").count(), 1);
	}

	#[test]
	fn folders_are_an_alternate_document_type_and_a_finder_service() {
		let associations = Associations { folders: true, ..Associations::default() };
		let plist = info_plist(&app(), &associations, "example", "1", None);
		assert!(plist.contains(concat!(
			"\t\t\t<key>LSHandlerRank</key>\n\t\t\t<string>Alternate</string>\n",
			"\t\t\t<key>LSItemContentTypes</key>\n\t\t\t<array>\n",
			"\t\t\t\t<string>public.folder</string>\n"
		)));
		assert!(
			plist.contains("<key>default</key>\n\t\t\t\t<string>Open in Example &amp; Co</string>")
		);
		assert!(plist.contains("<key>NSMessage</key>\n\t\t\t<string>openFolders</string>"));
		assert!(plist.contains("<key>NSRequiredContext</key>\n\t\t\t<dict/>"));
		assert!(plist.contains(
			"<key>NSSendFileTypes</key>\n\t\t\t<array>\n\t\t\t\t<string>public.folder</string>"
		));
		assert!(!plist.contains("UTExportedTypeDeclarations"));
	}

	#[test]
	fn the_bundle_supports_retina_and_graphics_switching() {
		let plist = info_plist(&app(), &Associations::default(), "example", "1", None);
		assert!(
			plist.contains("<key>NSHighResolutionCapable</key>\n\t<true/>"),
			"{plist}"
		);
		assert!(
			plist.contains("<key>NSSupportsAutomaticGraphicsSwitching</key>\n\t<true/>"),
			"{plist}"
		);
	}

	#[test]
	fn nothing_to_declare_leaves_the_keys_out() {
		let plist = info_plist(&app(), &Associations::default(), "example", "1", None);
		assert!(!plist.contains("CFBundleIconFile"));
		assert!(!plist.contains("CFBundleURLTypes"));
		assert!(!plist.contains("CFBundleDocumentTypes"));
		assert!(!plist.contains("UTExportedTypeDeclarations"));
		assert!(!plist.contains("NSServices"));
	}
}
