//! [`Secrets`]: the app's secure storage (Electron's `safeStorage` plus
//! keychain secrets), the same handle on every driver.
//!
//! [`secrets`] hands out the store of the running driver: in a window, the
//! system's ([`stencil_platform::secrets`], the app id as the service: the
//! login keychain, Credential Manager; unsupported on the web); in a headless
//! session (`shot`, `serve`, tests), a fresh in-memory store per boot that
//! never touches the system and whose account names (never values) the
//! `system` control command lists under `secrets`.
//!
//! Take the handle on the UI thread (in `boot` or a handler) and clone it
//! into workers: a headless session's store belongs to the session's thread,
//! and [`secrets`] called elsewhere gets the process's store (the system's
//! in a window, else an in-memory one).

use std::{
	cell::RefCell,
	collections::BTreeMap,
	sync::{
		Arc, LazyLock,
		atomic::{AtomicBool, Ordering},
	},
};

use parking_lot::Mutex;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::{Value, json};
use stencil_platform::HostError;

/// Marks what an in-memory store's [`Secrets::encrypt`] produced.
const MEMORY_MAGIC: &[u8] = b"stencil-headless:";
/// What an in-memory store's [`Secrets::encrypt`] XORs bytes with (keeps
/// plain text out of snapshots; not encryption).
const MEMORY_MASK: u8 = 0xa5;

/// Whether the process's store is the system's (window mode; always on the
/// web, which has no headless driver).
static PLATFORM: AtomicBool = AtomicBool::new(cfg!(target_arch = "wasm32"));

/// The process's in-memory store, when it is not the system's.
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
/// system's (the app id as the service); in a headless session, a fresh
/// in-memory store per boot that never touches the system, whose account
/// names the `system` control command lists. Take it on the UI thread (in
/// `boot` or a handler) and clone it into workers.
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
	/// unlock it), or the platform has none (the web).
	pub fn get(&self, account: &str) -> Result<Option<Vec<u8>>, HostError> {
		match &self.0 {
			Store::Platform => stencil_platform::secrets::get(Self::service(), account),
			Store::Memory(map) => Ok(map.lock().get(account).cloned()),
		}
	}

	/// Stores `secret` for `account`, replacing any.
	///
	/// # Errors
	/// As [`Secrets::get`], or the secret is too large for the system store
	/// (Windows: 2560 bytes).
	pub fn set(&self, account: &str, secret: &[u8]) -> Result<(), HostError> {
		match &self.0 {
			Store::Platform => stencil_platform::secrets::set(Self::service(), account, secret),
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
			Store::Memory(map) => Ok(map.lock().remove(account).is_some()),
		}
	}

	/// Encrypts `plain` with the app's per-user key (Electron's
	/// `safeStorage.encryptString`). Headless stores only mask the bytes.
	///
	/// # Errors
	/// As [`Secrets::get`].
	pub fn encrypt(&self, plain: &[u8]) -> Result<Vec<u8>, HostError> {
		match &self.0 {
			Store::Platform => stencil_platform::secrets::encrypt(Self::service(), plain),
			Store::Memory(_) => {
				let mut cipher = MEMORY_MAGIC.to_vec();
				cipher.extend(plain.iter().map(|b| b ^ MEMORY_MASK));
				Ok(cipher)
			},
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
			Store::Memory(_) => cipher
				.strip_prefix(MEMORY_MAGIC)
				.map(|masked| masked.iter().map(|b| b ^ MEMORY_MASK).collect())
				.ok_or_else(|| HostError::Failed("not encrypted by the headless store".to_owned())),
		}
	}

	/// The accounts with a secret, sorted, for an in-memory store; `None`
	/// for the system's (never listed).
	pub fn accounts(&self) -> Option<Vec<String>> {
		match &self.0 {
			Store::Platform => None,
			Store::Memory(map) => Some(map.lock().keys().cloned().collect()),
		}
	}

	/// The `system` control command's `secrets`: the account names of an
	/// in-memory store, `null` for the system's.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn json(&self) -> Value {
		json!(self.accounts())
	}
}

/// The running driver's secure storage (see [`Secrets`]): the headless
/// session's on its thread, else the process's (the system's in a window
/// and on the web, an in-memory one otherwise).
pub fn secrets() -> Secrets {
	SESSION
		.with_borrow(Clone::clone)
		.unwrap_or_else(|| {
			if PLATFORM.load(Ordering::Relaxed) {
				Secrets::platform()
			} else {
				MEMORY.clone()
			}
		})
}

/// Window mode: the process's store becomes the system's. Called by the
/// command line before the app boots.
#[cfg(not(target_arch = "wasm32"))]
pub fn use_platform() {
	PLATFORM.store(true, Ordering::Relaxed);
}

/// A headless boot: a fresh in-memory store for this thread's session,
/// returned for inspection.
#[cfg(not(target_arch = "wasm32"))]
pub fn headless() -> Secrets {
	let store = Secrets::memory();
	SESSION.set(Some(store.clone()));
	store
}
