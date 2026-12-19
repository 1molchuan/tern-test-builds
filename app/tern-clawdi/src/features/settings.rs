//! The user's settings (`settings.json`): every key, its default, its
//! clamp, and a lenient decode that never throws a whole file away over one
//! bad field.

use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use crate::render::skin::PetSkin;

/// A stored window origin.
///
/// In AppKit's global screen space (bottom-left origin of the primary
/// display, y up) and naming the window's bottom-left corner, as the Swift
/// app wrote it; the shell converts to and from Stencil's top-left space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredPoint {
	/// Horizontal position in points.
	pub x: f64,
	/// Vertical position in points (y up).
	pub y: f64,
}

/// Everything the user can set.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
	/// Minutes between stretches; 0 turns stretching off.
	pub stretch_interval_min: i64,
	/// Task-complete meow volume, 0...1.
	pub task_complete_sound_volume: f64,
	/// Pet size in points, 20...400.
	pub pet_size: i64,
	/// Where the window was left, rounded to whole points; `None` for the
	/// default spot.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub pet_position: Option<StoredPoint>,
	/// The character drawn.
	pub skin: PetSkin,
}

impl Default for Settings {
	fn default() -> Self {
		Self {
			stretch_interval_min: 30,
			task_complete_sound_volume: 0.1,
			pet_size: 100,
			pet_position: None,
			skin: PetSkin::FlowerClaude,
		}
	}
}

impl Settings {
	/// Every field clamped into range: negative stretch interval to off, a
	/// non-finite volume reset and others clamped to 0...1, size to
	/// 20...400, and position rounded.
	pub fn sanitized(&self) -> Self {
		let mut s = self.clone();
		s.stretch_interval_min = self.stretch_interval_min.max(0);
		s.task_complete_sound_volume = if self.task_complete_sound_volume.is_finite() {
			self.task_complete_sound_volume.clamp(0.0, 1.0)
		} else {
			0.1
		};
		s.pet_size = self.pet_size.clamp(20, 400);
		s.pet_position = self
			.pet_position
			.map(|p| StoredPoint { x: p.x.round(), y: p.y.round() });
		s
	}
}

impl<'de> Deserialize<'de> for Settings {
	/// Decodes every key on its own: a missing, `null` or malformed value
	/// (a hand edit, a future enum case) takes that field's default instead
	/// of failing the file, so a disabled stretch never silently turns back
	/// on because a sibling field is bad. The result is sanitized.
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		let map = Map::<String, Value>::deserialize(deserializer)?;
		let d = Self::default();
		Ok(Self {
			stretch_interval_min: lenient(&map, "stretchIntervalMin", d.stretch_interval_min),
			task_complete_sound_volume: lenient(
				&map,
				"taskCompleteSoundVolume",
				d.task_complete_sound_volume,
			),
			pet_size: lenient(&map, "petSize", d.pet_size),
			pet_position: lenient(&map, "petPosition", d.pet_position),
			skin: lenient(&map, "skin", d.skin),
		}
		.sanitized())
	}
}

/// `map[key]` decoded as `T`, `fallback` when absent, `null` or malformed.
fn lenient<T: DeserializeOwned>(map: &Map<String, Value>, key: &str, fallback: T) -> T {
	match map.get(key) {
		None | Some(Value::Null) => fallback,
		Some(value) => T::deserialize(value).unwrap_or_else(|err| {
			tracing::warn!(key, %err, "malformed setting, using its default");
			fallback
		}),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn decode(json: &str) -> Settings {
		serde_json::from_str(json).unwrap()
	}

	#[test]
	fn explicit_values_survive_a_round_trip() {
		let missing = decode(r#"{"petSize":100}"#);
		assert_eq!(missing.skin, PetSkin::FlowerClaude);
		assert_eq!(missing.stretch_interval_min, 30);

		let explicit = Settings {
			skin: PetSkin::Cat,
			stretch_interval_min: 0,
			pet_position: Some(StoredPoint { x: 10.0, y: -3.0 }),
			..Settings::default()
		};
		let round: Settings =
			serde_json::from_value(serde_json::to_value(&explicit).unwrap()).unwrap();
		assert_eq!(round, explicit, "explicit choices must not snap back to defaults");
	}

	#[test]
	fn malformed_field_does_not_discard_disabled_stretch() {
		let decoded = decode(
			r#"{"stretchIntervalMin":0,"taskCompleteSoundVolume":0.6,"skin":"bogus","petSize":"oops"}"#,
		);
		assert_eq!(decoded.stretch_interval_min, 0, "an explicit Off survives a malformed sibling");
		assert_eq!(
			decoded.task_complete_sound_volume, 0.6,
			"valid fields beside the bad one are kept"
		);
		assert_eq!(decoded.skin, PetSkin::FlowerClaude, "an unknown skin falls back alone");
		assert_eq!(decoded.pet_size, 100, "a malformed size degrades to the default");

		assert_eq!(decode(r#"{"petPosition":null}"#).pet_position, None);
	}

	#[test]
	fn sanitizes_clampable_fields() {
		let settings = Settings {
			stretch_interval_min: -10,
			task_complete_sound_volume: 1.7,
			pet_size: 401,
			pet_position: Some(StoredPoint { x: 10.4, y: -2.6 }),
			..Settings::default()
		}
		.sanitized();
		assert_eq!(settings.stretch_interval_min, 0);
		assert_eq!(settings.task_complete_sound_volume, 1.0);
		assert_eq!(settings.pet_size, 400);
		assert_eq!(settings.pet_position, Some(StoredPoint { x: 10.0, y: -3.0 }));
	}

	#[test]
	fn sanitizes_lower_volume_and_size() {
		let settings =
			Settings { task_complete_sound_volume: -0.5, pet_size: 19, ..Settings::default() }
				.sanitized();
		assert_eq!(settings.task_complete_sound_volume, 0.0);
		assert_eq!(settings.pet_size, 20);
		let nan =
			Settings { task_complete_sound_volume: f64::NAN, ..Settings::default() }.sanitized();
		assert_eq!(nan.task_complete_sound_volume, 0.1);
	}
}
