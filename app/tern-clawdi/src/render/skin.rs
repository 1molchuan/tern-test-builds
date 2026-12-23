//! Selectable pet characters.

use serde::{Deserialize, Serialize};

/// A selectable pet character. Every skin is drawn by the same compositor; a
/// skin swaps the pose-geometry library it draws from. Serialized as the
/// Swift raw values `cat` / `flower-claude`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PetSkin {
	/// The pixel cat with a paintable coat.
	#[serde(rename = "cat")]
	Cat,
	/// Claude as a flower, colors baked in.
	#[default]
	#[serde(rename = "flower-claude")]
	FlowerClaude,
}

impl PetSkin {
	/// Every skin, in menu order.
	pub const ALL: [Self; 2] = [Self::Cat, Self::FlowerClaude];

	/// The menu label.
	pub fn display_name(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Cat => stencil_i18n::tr!("character.cat"),
			Self::FlowerClaude => stencil_i18n::tr!("character.flower_claude"),
		}
	}

	/// The bundled pose library's basename.
	pub const fn pose_resource(self) -> &'static str {
		match self {
			Self::Cat => "poses",
			Self::FlowerClaude => "flower-poses",
		}
	}

	/// The cat morphs into the procedural mochi noodle on stretch and wears
	/// the user's coat; sprite-free skins keep stretch inside the resting
	/// square and skip user patterns.
	pub const fn uses_procedural_rig(self) -> bool {
		matches!(self, Self::Cat)
	}
}
