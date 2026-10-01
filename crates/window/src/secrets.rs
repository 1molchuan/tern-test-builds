//! [`Secrets`]: the app's secure storage (Electron's `safeStorage` plus
//! keychain secrets), the same handle on every driver.
//!
//! [`secrets`] hands out the store of the running driver:
//! - a window: the system's ([`stencil_platform::secrets`], the app id as the
//!   service: the login keychain, Credential Manager, the Secret Service;
//!   unsupported on the web), falling back to one `0600` file per account under
//!   `<state dir>/<app name>/secrets` whenever the system's store fails (no
//!   Secret Service or `secret-tool` on Linux, a locked keychain the user would
//!   not unlock, a secret too large for Credential Manager), so a secret is
//!   never lost to a missing keyring;
//! - a window of a development build the system cannot recognize across
//!   rebuilds (ad-hoc signed or unsigned on macOS, see
//!   [`stencil_platform::secrets::stable_identity`]): the same files under
//!   `<state dir>/<app name>/dev-secrets` only, so rebuilds neither prompt for
//!   keychain access nor lose what earlier builds stored;
//! - a headless session (`shot`, `serve`, tests): a fresh in-memory store per
//!   boot that never touches the system.
//!
//! The `system` control command lists the account names (never values) of
//! the latter two under `secrets`.
//!
//! Take the handle on the UI thread (in `boot` or a handler) and clone it
//! into workers: a headless session's store belongs to the session's thread,
//! and [`secrets`] called elsewhere gets the process's store (a window's,
//! else an in-memory one).

use std::{
	cell::RefCell,
	collections::BTreeMap,
	sync::{Arc, LazyLock},
};
#[cfg(not(target_arch = "wasm32"))]
use std::{
	fmt::Write as _,
	fs, io,
	path::Path,
	sync::{Once, OnceLock},
};

use parking_lot::Mutex;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::{Value, json};
use stencil_platform::HostError;

/// Marks what an unprotected store's [`Secrets::encrypt`] produced.
const MASK_MAGIC: &[u8] = b"stencil-masked:";
/// What an unprotected store's [`Secrets::encrypt`] XORs bytes with (keeps
/// plain text out of snapshots and files; not encryption).
const MASK: u8 = 0xa5;

/// The process's store once a window chose it ([`use_window_store`]).
#[cfg(not(target_arch = "wasm32"))]
static WINDOW: OnceLock<Secrets> = OnceLock::new();

/// The process's in-memory store, when no window chose one.
static MEMORY: LazyLock<Secrets> = LazyLock::new(Secrets::memory);

thread_local! {
	/// The store of the headless session running on this thread.
	static SESSION: RefCell<Option<Secrets>> = const { RefCell::new(None) };
}

/// Where a [`Secrets`] keeps secrets.
#[derive(Clone, Debug)]
enum Store {
	/// The system's store, service = the app id.
	Platform,
	/// The system's store, and these files while it fails: a secret in a
	/// file is newer than the system's (a successful system write deletes
	/// the file), so reads try the file first.
	#[cfg(not(target_arch = "wasm32"))]
	Fallback(Files),
	/// These files alone (development builds).
	#[cfg(not(target_arch = "wasm32"))]
	Files(Files),
	/// Accounts and their secrets in memory.
	Memory(Arc<Mutex<BTreeMap<String, Vec<u8>>>>),
}

/// The app's secure storage: secrets per account, and encryption with a key
/// only this user can use.
///
/// Cheap to clone and usable from any thread; every call may block (the
/// system can prompt to unlock the keychain), so call it from a worker in a
/// window.
///
/// [`secrets`] hands out the running driver's store: in a window, the
/// system's (the app id as the service) backed by owner-only files when it
/// fails, or those files alone in a development build the system would
/// re-ask about after every rebuild; in a headless session, a fresh
/// in-memory store per boot that never touches the system. Take it on the
/// UI thread (in `boot` or a handler) and clone it into workers.
#[derive(Clone, Debug)]
pub struct Secrets(Store);

impl Secrets {
	/// A fresh, empty in-memory store.
	fn memory() -> Self {
		Self(Store::Memory(Arc::default()))
	}

	/// The system's store for the app id.
	const fn platform() -> Self {
		Self(Store::Platform)
	}

	/// The system service: the app id.
	fn service() -> &'static str {
		&stencil_platform::app_identity().id
	}

	/// The secret stored for `account`, `None` when there is none.
	///
	/// # Errors
	/// The system store is unavailable or locked (and the user refused to
	/// unlock it) with no files to fall back to, the platform has none (the
	/// web), or a file cannot be read.
	pub fn get(&self, account: &str) -> Result<Option<Vec<u8>>, HostError> {
		match &self.0 {
			Store::Platform => stencil_platform::secrets::get(Self::service(), account),
			#[cfg(not(target_arch = "wasm32"))]
			Store::Fallback(files) => match files.get(account)? {
				Some(secret) => Ok(Some(secret)),
				None => Ok(files
					.recover(stencil_platform::secrets::get(Self::service(), account))
					.flatten()),
			},
			#[cfg(not(target_arch = "wasm32"))]
			Store::Files(files) => files.get(account),
			Store::Memory(map) => Ok(map.lock().get(account).cloned()),
		}
	}

	/// Stores `secret` for `account`, replacing any.
	///
	/// # Errors
	/// As [`Secrets::get`], or the secret is too large for the system store
	/// (Windows: 2560 bytes) with no files to fall back to.
	pub fn set(&self, account: &str, secret: &[u8]) -> Result<(), HostError> {
		match &self.0 {
			Store::Platform => stencil_platform::secrets::set(Self::service(), account, secret),
			#[cfg(not(target_arch = "wasm32"))]
			Store::Fallback(files) => {
				match files.recover(stencil_platform::secrets::set(Self::service(), account, secret)) {
					// The system holds it now: a file left from a failure
					// would shadow it.
					Some(()) => files.delete(account).map(drop),
					None => files.set(account, secret),
				}
			},
			#[cfg(not(target_arch = "wasm32"))]
			Store::Files(files) => files.set(account, secret),
			Store::Memory(map) => {
				map.lock().insert(account.to_owned(), secret.to_owned());
				Ok(())
			},
		}
	}

	/// Deletes the secret for `account`; whether there was one.
	///
	/// # Errors
	/// As [`Secrets::get`].
	pub fn delete(&self, account: &str) -> Result<bool, HostError> {
		match &self.0 {
			Store::Platform => stencil_platform::secrets::delete(Self::service(), account),
			#[cfg(not(target_arch = "wasm32"))]
			Store::Fallback(files) => {
				let filed = files.delete(account)?;
				let kept = files
					.recover(stencil_platform::secrets::delete(Self::service(), account))
					.unwrap_or(false);
				Ok(filed || kept)
			},
			#[cfg(not(target_arch = "wasm32"))]
			Store::Files(files) => files.delete(account),
			Store::Memory(map) => Ok(map.lock().remove(account).is_some()),
		}
	}

	/// Encrypts `plain` with the app's per-user key (Electron's
	/// `safeStorage.encryptString`). Development and headless stores, and a
	/// window's while the system's fails, only mask the bytes.
	///
	/// # Errors
	/// As [`Secrets::get`].
	pub fn encrypt(&self, plain: &[u8]) -> Result<Vec<u8>, HostError> {
		match &self.0 {
			Store::Platform => stencil_platform::secrets::encrypt(Self::service(), plain),
			#[cfg(not(target_arch = "wasm32"))]
			Store::Fallback(files) => Ok(files
				.recover(stencil_platform::secrets::encrypt(Self::service(), plain))
				.unwrap_or_else(|| mask(plain))),
			_ => Ok(mask(plain)),
		}
	}

	/// Decrypts what [`Secrets::encrypt`] returned.
	///
	/// # Errors
	/// As [`Secrets::get`], or `cipher` did not come from this kind of store
	/// for this user (tampered, another user or machine).
	pub fn decrypt(&self, cipher: &[u8]) -> Result<Vec<u8>, HostError> {
		match &self.0 {
			Store::Platform => stencil_platform::secrets::decrypt(Self::service(), cipher),
			#[cfg(not(target_arch = "wasm32"))]
			Store::Fallback(_) if !cipher.starts_with(MASK_MAGIC) => {
				stencil_platform::secrets::decrypt(Self::service(), cipher)
			},
			_ => cipher
				.strip_prefix(MASK_MAGIC)
				.map(|masked| masked.iter().map(|b| b ^ MASK).collect())
				.ok_or_else(|| HostError::Failed("not encrypted by an unprotected store".to_owned())),
		}
	}

	/// The accounts with a secret, sorted, for a development or in-memory
	/// store; `None` for a window's (the system's are never listed).
	pub fn accounts(&self) -> Option<Vec<String>> {
		match &self.0 {
			Store::Platform => None,
			#[cfg(not(target_arch = "wasm32"))]
			Store::Fallback(_) => None,
			#[cfg(not(target_arch = "wasm32"))]
			Store::Files(files) => Some(files.accounts()),
			Store::Memory(map) => Some(map.lock().keys().cloned().collect()),
		}
	}

	/// The `system` control command's `secrets`: the account names of a
	/// development or in-memory store, `null` for a window's.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn json(&self) -> Value {
		json!(self.accounts())
	}
}

/// `plain` as an unprotected store's [`Secrets::encrypt`] keeps it.
fn mask(plain: &[u8]) -> Vec<u8> {
	let mut cipher = MASK_MAGIC.to_vec();
	cipher.extend(plain.iter().map(|b| b ^ MASK));
	cipher
}

/// A directory with one owner-only file per account, named by the
/// account's bytes in lowercase hex (any account name is one safe path
/// component).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
struct Files(Arc<Path>);

#[cfg(not(target_arch = "wasm32"))]
impl Files {
	/// `account`'s secret, `None` when it has no file.
	fn get(&self, account: &str) -> Result<Option<Vec<u8>>, HostError> {
		let path = self.0.join(file_name(account));
		match fs::read(&path) {
			Ok(secret) => Ok(Some(secret)),
			Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
			Err(e) => Err(file_failure(&path, &e)),
		}
	}

	/// Replaces `account`'s file with `secret`: written owner-only to a
	/// temporary file, then renamed over, so readers never see half a
	/// secret.
	fn set(&self, account: &str, secret: &[u8]) -> Result<(), HostError> {
		let dir = &self.0;
		let name = file_name(account);
		let path = dir.join(&name);
		let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
		let mut builder = fs::DirBuilder::new();
		builder.recursive(true);
		let mut options = fs::OpenOptions::new();
		options.write(true).create(true).truncate(true);
		#[cfg(unix)]
		{
			use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
			builder.mode(0o700);
			options.mode(0o600);
		}
		builder.create(dir).map_err(|e| file_failure(dir, &e))?;
		io::Write::write_all(&mut options.open(&tmp).map_err(|e| file_failure(&tmp, &e))?, secret)
			.and_then(|()| fs::rename(&tmp, &path))
			.map_err(|e| {
				let _ = fs::remove_file(&tmp);
				file_failure(&path, &e)
			})
	}

	/// Deletes `account`'s file; whether there was one.
	fn delete(&self, account: &str) -> Result<bool, HostError> {
		let path = self.0.join(file_name(account));
		match fs::remove_file(&path) {
			Ok(()) => Ok(true),
			Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
			Err(e) => Err(file_failure(&path, &e)),
		}
	}

	/// The accounts with a file, sorted.
	fn accounts(&self) -> Vec<String> {
		// Missing directory: nothing stored yet. In-flight temporary files
		// (`<name>.<pid>.tmp`) do not decode.
		let mut accounts: Vec<String> = fs::read_dir(&self.0)
			.into_iter()
			.flatten()
			.filter_map(|entry| account_name(entry.ok()?.file_name().to_str()?))
			.collect();
		accounts.sort();
		accounts
	}

	/// The system store's answer, `None` when it failed and these files
	/// take over (said once per process on stderr).
	fn recover<T>(&self, result: Result<T, HostError>) -> Option<T> {
		static SAID: Once = Once::new();
		result
			.inspect_err(|e| {
				SAID.call_once(|| {
					eprintln!(
						"stencil-window: the system's secret store failed ({e}); keeping secrets in \
						 owner-only files under {}",
						self.0.display()
					);
				});
			})
			.ok()
	}
}

/// `account`'s file name in a [`Files`] directory: its bytes in lowercase
/// hex.
#[cfg(not(target_arch = "wasm32"))]
fn file_name(account: &str) -> String {
	let mut name = String::with_capacity(account.len() * 2);
	for byte in account.bytes() {
		let _ = write!(name, "{byte:02x}");
	}
	name
}

/// The account a [`Files`] directory's file `name` holds, `None` for other
/// files.
#[cfg(not(target_arch = "wasm32"))]
fn account_name(name: &str) -> Option<String> {
	if !name.len().is_multiple_of(2) {
		return None;
	}
	let bytes = (0..name.len())
		.step_by(2)
		.map(|i| u8::from_str_radix(name.get(i..i + 2)?, 16).ok())
		.collect::<Option<Vec<u8>>>()?;
	String::from_utf8(bytes).ok()
}

/// `e` on `path` as a store failure.
#[cfg(not(target_arch = "wasm32"))]
fn file_failure(path: &Path, e: &io::Error) -> HostError {
	HostError::Failed(format!("{}: {e}", path.display()))
}

/// The running driver's secure storage (see [`Secrets`]): the headless
/// session's on its thread, else the process's (a window's, the system's
/// on the web, an in-memory one otherwise).
pub fn secrets() -> Secrets {
	SESSION.with_borrow(Clone::clone).unwrap_or_else(|| {
		#[cfg(target_arch = "wasm32")]
		{
			Secrets::platform()
		}
		#[cfg(not(target_arch = "wasm32"))]
		{
			WINDOW.get().unwrap_or(&MEMORY).clone()
		}
	})
}

/// Window mode: the process's store becomes the system's backed by files
/// under the app's state directory, or, when the system would not recognize
/// this build after a rebuild
/// ([`stencil_platform::secrets::stable_identity`]), the development files
/// there alone. Without a home directory: the system's alone, or memory.
/// Called by the command line before the app boots.
#[cfg(not(target_arch = "wasm32"))]
pub fn use_window_store() {
	WINDOW.get_or_init(|| {
		let state =
			stencil_platform::user::Env::current().state_dir(&stencil_platform::app_identity().name);
		match (stencil_platform::secrets::stable_identity(), state) {
			(true, Some(dir)) => Secrets(Store::Fallback(Files(dir.join("secrets").into()))),
			(true, None) => Secrets::platform(),
			(false, Some(dir)) => Secrets(Store::Files(Files(dir.join("dev-secrets").into()))),
			(false, None) => MEMORY.clone(),
		}
	});
}

/// A headless boot: a fresh in-memory store for this thread's session,
/// returned for inspection.
#[cfg(not(target_arch = "wasm32"))]
pub fn headless() -> Secrets {
	let store = Secrets::memory();
	SESSION.set(Some(store.clone()));
	store
}
