//! The app's identity: a reverse-DNS id and a display name, set once at
//! startup and used wherever the system needs to know who the app is (macOS
//! bundle id of generated bundles, Windows `AppUserModelID`, registry
//! `ProgIDs`, keychain services, single-instance locks).

use std::sync::OnceLock;

/// Who the app is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppIdentity {
	/// Reverse-DNS id (`so.stencil.kraken`): ASCII letters, digits, `.` and
	/// `-`.
	pub id:   String,
	/// Name shown to people (`Kraken`).
	pub name: String,
}

static IDENTITY: OnceLock<AppIdentity> = OnceLock::new();

/// Sets the process's identity; call before [`run`](crate::run). Later
/// calls are ignored (returns `false`).
pub fn set_app_identity(identity: AppIdentity) -> bool {
	IDENTITY.set(identity).is_ok()
}

/// The identity from [`set_app_identity`], else one derived from the
/// executable's name (`so.stencil.<exe>`, name = the executable's name).
pub fn app_identity() -> &'static AppIdentity {
	IDENTITY.get_or_init(|| {
		let exe = std::env::current_exe()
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
		AppIdentity { id: format!("so.stencil.{id}"), name: exe }
	})
}
