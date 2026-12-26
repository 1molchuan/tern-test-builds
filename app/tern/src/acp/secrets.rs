//! Where the secrets a user names in an agent's chat are kept beyond it: one
//! entry of the store the windows keep theirs in (the system's keychain),
//! holding every secret by its name. A chat reads it when a paste or a
//! prompt asks for one, never as it starts.

use std::collections::BTreeMap;

use stencil_secrets::Secrets;
use tern_acpchat::secrets::Vault;

/// The store's account for them.
const ACCOUNT: &str = "agent.secrets";

/// The windows' secret store, as the chats' vault.
pub(super) struct Keychain(Secrets);

impl Keychain {
	/// The store this user's windows use, which the chat's process shares.
	pub(super) fn open() -> Self {
		stencil_secrets::use_window_store();
		Self(stencil_secrets::secrets())
	}
}

impl Vault for Keychain {
	fn load(&self) -> Result<BTreeMap<String, String>, String> {
		match self.0.get(ACCOUNT) {
			Ok(Some(bytes)) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
			Ok(None) => Ok(BTreeMap::new()),
			Err(error) => Err(error.to_string()),
		}
	}

	fn save(&self, all: &BTreeMap<String, String>) -> Result<(), String> {
		let bytes = serde_json::to_vec(all).map_err(|error| error.to_string())?;
		self
			.0
			.set(ACCOUNT, &bytes)
			.map_err(|error| error.to_string())
	}
}
