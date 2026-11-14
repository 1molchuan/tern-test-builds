//! `tern.sha256(data)`: the SHA-256 of binary data as lowercase hex, to check
//! downloads and match content hashes that other software records.

use mlua::{Lua, LuaString, Table};
use sha2::{Digest as _, Sha256};

/// Installs `tern.sha256`.
pub(super) fn install(lua: &Lua, tern: &Table) -> mlua::Result<()> {
	tern.set(
		"sha256",
		lua.create_function(|_, data: LuaString| {
			Ok(stencil_encoding::hex::encode(&Sha256::digest(&*data.as_bytes())))
		})?,
	)
}

#[cfg(test)]
mod tests {
	use mlua::Lua;

	#[test]
	fn hashes_binary_strings_as_lowercase_hex() {
		let lua = Lua::new();
		let tern = lua.create_table().unwrap();
		super::install(&lua, &tern).unwrap();
		lua.globals().set("tern", tern).unwrap();
		let hashes: Vec<String> = lua
			.load(r#"return {tern.sha256(""), tern.sha256("abc"), tern.sha256("\0\255")}"#)
			.eval()
			.unwrap();
		assert_eq!(hashes, [
			"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
			"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
			"06eb7d6a69ee19e5fbdf749018d3d2abfa04bcbd1365db312eb86dc7169389b8",
		]);
	}
}
