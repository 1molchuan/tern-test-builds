//! Kick off to cloud's preferences (Settings › Hosts › Cloud): the machine
//! size cloud.stencil.so is asked for, whether the GitHub sign-in travels,
//! and which git-ignored files go along with the checkout.

use serde::{Deserialize, Serialize};

/// The ignored files that travel unless the user says otherwise: `.env`
/// files anywhere in the checkout.
pub const DEFAULT_INCLUDE: [&str; 2] = ["**/.env", "**/.env.*"];

/// A cloud machine's size (boat.dev's sandbox types).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MachineSize {
	/// 2 vCPU, 4 GB.
	Small,
	/// 4 vCPU, 8 GB.
	#[default]
	Default,
	/// 8 vCPU, 16 GB.
	Large,
}

impl MachineSize {
	/// Every size, smallest first.
	pub const ALL: [Self; 3] = [Self::Small, Self::Default, Self::Large];

	/// Its name on the wire (cloud.stencil.so's `size`) and in
	/// `settings.json`.
	pub const fn wire(self) -> &'static str {
		match self {
			Self::Small => "small",
			Self::Default => "default",
			Self::Large => "large",
		}
	}

	/// What the machine has, as the Hosts page shows it.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Small => "2 vCPU · 4 GB",
			Self::Default => "4 vCPU · 8 GB",
			Self::Large => "8 vCPU · 16 GB",
		}
	}
}

impl<'de> Deserialize<'de> for MachineSize {
	/// The size's name; an unknown one loads the default rather than
	/// failing the whole settings file.
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		let name = String::deserialize(d)?;
		Ok(Self::ALL
			.into_iter()
			.find(|s| s.wire() == name)
			.unwrap_or_default())
	}
}

/// Kick off to cloud's preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSettings {
	/// The machine size a kick off asks for.
	pub size:    MachineSize,
	/// Whether the GitHub sign-in (the `gh` token, else git's credential
	/// helper's) goes to the machine so clone, push and `gh` work there.
	pub github:  bool,
	/// Globs of git-ignored files that travel with the checkout.
	pub include: Vec<String>,
}

impl Default for CloudSettings {
	fn default() -> Self {
		Self {
			size:    MachineSize::default(),
			github:  true,
			include: DEFAULT_INCLUDE.iter().map(|g| String::from(*g)).collect(),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn unknown_size_loads_the_default() {
		let settings: CloudSettings = serde_json::from_str(r#"{"size":"huge"}"#).unwrap();
		assert_eq!(settings.size, MachineSize::Default);
		let settings: CloudSettings = serde_json::from_str(r#"{"size":"large"}"#).unwrap();
		assert_eq!(settings.size, MachineSize::Large);
	}

	#[test]
	fn size_round_trips_by_wire_name() {
		for size in MachineSize::ALL {
			let json = serde_json::to_string(&size).unwrap();
			assert_eq!(json, format!("\"{}\"", size.wire()));
			assert_eq!(serde_json::from_str::<MachineSize>(&json).unwrap(), size);
		}
	}
}
