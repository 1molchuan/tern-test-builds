//! The app's identity: a reverse-DNS id, a display name and an icon, set
//! once at startup and used wherever the system needs to know who the app is
//! (macOS bundle id and icon of generated bundles, the Dock icon of unbundled
//! runs, Windows `AppUserModelID`, registry `ProgIDs`, keychain services,
//! single-instance locks).

use std::{fmt, sync::OnceLock};

use crate::Agent;

/// Who the app is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppIdentity {
	/// Reverse-DNS id (`so.stencil.example`): ASCII letters, digits, `.` and
	/// `-`.
	pub id:     String,
	/// Name shown to people (`Example`).
	pub name:   String,
	/// The app's icon (`None`: the system's generic one).
	pub icon:   Option<&'static AppIcon>,
	/// Privacy usage descriptions as `(Info.plist key, reason)` pairs
	/// (`("NSMicrophoneUsageDescription", "…")`): written into generated
	/// macOS bundles so the system can ask for the protected resource for
	/// the app and the processes it spawns.
	pub usage:  &'static [(&'static str, &'static str)],
	/// Helpers the system runs for the app from its bundle
	/// ([`start_agent`](crate::start_agent)): generated macOS bundles carry
	/// their launch agents.
	pub agents: &'static [Agent],
}

/// An app's icon in every encoding a platform asks for. `#[app(icon)]`
/// embeds only the target's: an encoding no host of the target reads is
/// empty.
#[derive(PartialEq, Eq)]
pub struct AppIcon {
	/// PNG renders by pixel size, ascending (16…1024); empty on macOS and
	/// iOS.
	pub png:  &'static [(u32, &'static [u8])],
	/// macOS icon family (`.icns`); empty elsewhere.
	pub icns: &'static [u8],
	/// Windows icon (`.ico`); empty elsewhere.
	pub ico:  &'static [u8],
}

impl AppIcon {
	/// The smallest PNG at least `px` wide (else the largest; empty without
	/// PNGs).
	pub fn png_for(&self, px: u32) -> &'static [u8] {
		self
			.png
			.iter()
			.find(|&&(size, _)| size >= px)
			.or_else(|| self.png.last())
			.map_or_default(|&(_, bytes)| bytes)
	}
}

impl fmt::Debug for AppIcon {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let sizes: Vec<u32> = self.png.iter().map(|&(size, _)| size).collect();
		f.debug_struct("AppIcon")
			.field("png", &sizes)
			.field("icns", &format_args!("{} bytes", self.icns.len()))
			.field("ico", &format_args!("{} bytes", self.ico.len()))
			.finish()
	}
}

static IDENTITY: OnceLock<AppIdentity> = OnceLock::new();

/// Sets the process's identity; call before [`run`](crate::run). Later
/// calls are ignored (returns `false`).
pub fn set_app_identity(identity: AppIdentity) -> bool {
	let set = IDENTITY.set(identity).is_ok();
	if !set {
		tracing::debug!("the app identity was already set");
	}
	set
}

/// The identity from [`set_app_identity`], else one derived from the
/// executable's name (`so.stencil.<exe>`, name = the executable's name).
pub fn app_identity() -> &'static AppIdentity {
	IDENTITY.get_or_init(|| {
		let exe = std::env::current_exe()
			.inspect_err(|error| tracing::warn!(error = %error, "cannot find the executable"))
			.ok()
			.and_then(|path| {
				path
					.file_stem()
					.map(|stem| stem.to_string_lossy().into_owned())
			})
			.unwrap_or_else(|| String::from("app"));
		let id: String = exe
			.chars()
			.map(|ch| {
				if ch.is_ascii_alphanumeric() || ch == '-' {
					ch
				} else {
					'-'
				}
			})
			.collect();
		AppIdentity {
			id:     format!("so.stencil.{id}"),
			name:   exe,
			icon:   None,
			usage:  &[],
			agents: &[],
		}
	})
}

#[cfg(test)]
mod tests {
	use super::AppIcon;

	#[test]
	fn png_for_picks_the_smallest_render_at_least_that_wide() {
		const ICON: AppIcon =
			AppIcon { png: &[(16, b"16"), (32, b"32"), (256, b"256")], icns: &[], ico: &[] };
		assert_eq!(ICON.png_for(1), b"16");
		assert_eq!(ICON.png_for(16), b"16");
		assert_eq!(ICON.png_for(17), b"32");
		assert_eq!(ICON.png_for(64), b"256");
		assert_eq!(ICON.png_for(1024), b"256");
		assert!(
			AppIcon { png: &[], icns: &[], ico: &[] }
				.png_for(16)
				.is_empty()
		);
	}
}
