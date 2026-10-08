//! The bundled protobuf assets (`proto/assets.proto`) as editable JSON:
//!
//! - `cargo run -p stencil-clawdi --example assets -- unpack DIR` writes
//!   `DIR/poses.json` and `DIR/flower-poses.json` (`{"schemaVersion": 1,
//!   "components": {earLeftPathD, earRightPathD, tailPathD}, "poses": [{name,
//!   file, viewBox, root}]}`, every node `{tag, attrs, children}`),
//!   `DIR/cell-mappings.json` (`{"schemaVersion": 1, "mappings":
//!   {"<pose>:<element>": {cellsX, cellsY, origin, svgW, svgH, cells:
//!   {"col,row": [[dx, dy], …]}}}}`, aliases expanded), `DIR/presets/<id>.json`
//!   (one `PatternModel` each) and `DIR/presets/index.json` (`[{id, name}]` in
//!   menu order) from the bundled `.pb` files.
//! - `… -- pack DIR` rebuilds `assets/poses.pb`,
//!   `assets/skins/flower-claude/flower-poses.pb`, `assets/cell-mappings.pb`
//!   and `assets/presets.pb` from those files. A mapping identical to an
//!   earlier one of the same element (`sleep-curl` copies `cat-idle-follow-v2`)
//!   is stored as a `same_as` alias.

use std::{
	collections::BTreeMap,
	error::Error,
	fs,
	path::{Path, PathBuf},
};

use indexmap::IndexMap;
use prost::Message as _;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use stencil_clawdi::{
	assets::{self, pb},
	pattern::{PatternModel, PatternPart, presets::pattern_from_pb},
};

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

/// The unpacked JSON files' schema version.
const SCHEMA_VERSION: i64 = 1;

/// Each pose library's unpacked JSON name, `.pb` path under `assets/` and
/// bundled bytes.
const POSE_LIBRARIES: [(&str, &str, &[u8]); 2] = [
	("poses.json", "poses.pb", assets::CAT_POSES),
	("flower-poses.json", "skins/flower-claude/flower-poses.pb", assets::FLOWER_POSES),
];

/// A `poses.json`-shaped file.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonPoseLibrary {
	schema_version: i64,
	components:     JsonComponents,
	poses:          Vec<JsonPose>,
}

/// A pose library's procedural part paths.
#[derive(Serialize, Deserialize)]
struct JsonComponents {
	#[serde(rename = "earLeftPathD")]
	ear_left:  String,
	#[serde(rename = "earRightPathD")]
	ear_right: String,
	#[serde(rename = "tailPathD")]
	tail:      String,
}

/// One pose of a `poses.json`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonPose {
	name:     String,
	file:     String,
	view_box: String,
	root:     JsonNode,
}

/// One SVG element of a pose, its attributes in source order.
#[derive(Serialize, Deserialize)]
struct JsonNode {
	tag:      String,
	attrs:    IndexMap<String, String>,
	children: Vec<Self>,
}

/// One `presets/index.json` entry.
#[derive(Serialize, Deserialize)]
struct IndexEntry {
	id:   String,
	name: String,
}

/// One `cell-mappings.json` entry.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonMapping {
	cells_x: u32,
	cells_y: u32,
	origin:  [i32; 2],
	svg_w:   u32,
	svg_h:   u32,
	cells:   BTreeMap<String, Vec<[i32; 2]>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonMappings {
	schema_version: i64,
	mappings:       BTreeMap<String, JsonMapping>,
}

fn main() -> Result<()> {
	let args: Vec<String> = std::env::args().skip(1).collect();
	match args.as_slice() {
		[command, dir] if command == "unpack" => unpack(Path::new(dir)),
		[command, dir] if command == "pack" => pack(Path::new(dir)),
		_ => Err("usage: assets (unpack | pack) DIR".into()),
	}
}

fn assets_dir() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("assets")
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
	let mut text = serde_json::to_string_pretty(value)?;
	text.push('\n');
	fs::write(path, text)?;
	Ok(())
}

fn unpack(dir: &Path) -> Result<()> {
	let presets_dir = dir.join("presets");
	fs::create_dir_all(&presets_dir)?;

	for (json_name, _, bytes) in POSE_LIBRARIES {
		let library = library_to_json(pb::PoseLibrary::decode(bytes)?)?;
		write_json(&dir.join(json_name), &library)?;
	}

	let file = pb::CellMappings::decode(assets::CELL_MAPPINGS)?;
	let mut mappings = BTreeMap::new();
	for mapping in &file.mappings {
		let source = if mapping.same_as.is_empty() {
			mapping
		} else {
			file
				.mappings
				.iter()
				.find(|m| {
					m.same_as.is_empty() && m.pose == mapping.same_as && m.element == mapping.element
				})
				.ok_or_else(|| {
					format!("{}:{} aliases a missing mapping", mapping.pose, mapping.element)
				})?
		};
		let json = mapping_to_json(source)?;
		mappings.insert(format!("{}:{}", mapping.pose, mapping.element), json);
	}
	write_json(&dir.join("cell-mappings.json"), &JsonMappings {
		schema_version: SCHEMA_VERSION,
		mappings,
	})?;

	let presets = pb::Presets::decode(assets::PRESETS)?;
	let mut index = Vec::new();
	for preset in presets.presets {
		let has_outline = preset
			.pattern
			.as_ref()
			.is_some_and(|p| p.outline_color.is_some());
		let model = pattern_from_pb(preset.pattern)?.sanitized();
		let mut value = serde_json::to_value(&model)?;
		if !has_outline && let Value::Object(map) = &mut value {
			map.remove("outlineColor");
		}
		write_json(&presets_dir.join(format!("{}.json", preset.id)), &value)?;
		index.push(IndexEntry { id: preset.id, name: preset.name });
	}
	write_json(&presets_dir.join("index.json"), &index)?;
	println!(
		"unpacked {} pose libraries, {} mappings and {} presets into {}",
		POSE_LIBRARIES.len(),
		file.mappings.len(),
		index.len(),
		dir.display()
	);
	Ok(())
}

fn library_to_json(library: pb::PoseLibrary) -> Result<JsonPoseLibrary> {
	let poses = library
		.poses
		.into_iter()
		.map(|pose| {
			let root = pose
				.root
				.ok_or_else(|| format!("pose {} has no root node", pose.name))?;
			Ok(JsonPose {
				name:     pose.name,
				file:     pose.file,
				view_box: pose.view_box,
				root:     node_to_json(root),
			})
		})
		.collect::<Result<_>>()?;
	Ok(JsonPoseLibrary {
		schema_version: SCHEMA_VERSION,
		components: JsonComponents {
			ear_left:  library.ear_left_path_d,
			ear_right: library.ear_right_path_d,
			tail:      library.tail_path_d,
		},
		poses,
	})
}

fn node_to_json(node: pb::Node) -> JsonNode {
	JsonNode {
		tag:      node.tag,
		attrs:    node
			.attrs
			.into_iter()
			.map(|attr| (attr.name, attr.value))
			.collect(),
		children: node.children.into_iter().map(node_to_json).collect(),
	}
}

fn mapping_to_json(mapping: &pb::CellMapping) -> Result<JsonMapping> {
	let mut cells = BTreeMap::new();
	let mut offsets = mapping.offsets.as_chunks::<2>().0.iter();
	let columns = mapping.cells_x.max(1);
	for (index, &count) in mapping.counts.iter().enumerate() {
		let index = u32::try_from(index)?;
		let (column, row) = (index % columns, index / columns);
		let pixels = (0..count)
			.map(|_| {
				offsets
					.next()
					.map(|&[dx, dy]| [dx + column.cast_signed(), dy + row.cast_signed()])
					.ok_or("offsets shorter than the counts")
			})
			.collect::<Result<Vec<_>, _>>()?;
		cells.insert(format!("{column},{row}"), pixels);
	}
	Ok(JsonMapping {
		cells_x: mapping.cells_x,
		cells_y: mapping.cells_y,
		origin: [mapping.origin_x, mapping.origin_y],
		svg_w: mapping.svg_w,
		svg_h: mapping.svg_h,
		cells,
	})
}

fn pack(dir: &Path) -> Result<()> {
	let mut libraries = Map::new();
	for (json_name, pb_path, _) in POSE_LIBRARIES {
		let library: JsonPoseLibrary = serde_json::from_slice(&fs::read(dir.join(json_name))?)?;
		let bytes = library_to_pb(library).encode_to_vec();
		fs::write(assets_dir().join(pb_path), &bytes)?;
		libraries.insert(pb_path.to_owned(), bytes.len().into());
	}

	let json: JsonMappings = serde_json::from_slice(&fs::read(dir.join("cell-mappings.json"))?)?;
	let mut file = pb::CellMappings::default();
	let mut aliases = 0;
	for (key, mapping) in &json.mappings {
		let (pose, element) = key
			.split_once(':')
			.ok_or_else(|| format!("mapping key {key:?} is not <pose>:<element>"))?;
		let mut encoded = mapping_to_pb(key, mapping)?;
		let same = file.mappings.iter().find(|stored| {
			stored.same_as.is_empty()
				&& stored.element == element
				&& pb::CellMapping {
					pose: stored.pose.clone(),
					element: stored.element.clone(),
					..encoded.clone()
				} == **stored
		});
		if let Some(source) = same {
			encoded = pb::CellMapping { same_as: source.pose.clone(), ..Default::default() };
			aliases += 1;
		}
		pose.clone_into(&mut encoded.pose);
		element.clone_into(&mut encoded.element);
		file.mappings.push(encoded);
	}
	let mappings_bytes = file.encode_to_vec();
	fs::write(assets_dir().join("cell-mappings.pb"), &mappings_bytes)?;

	let presets_dir = dir.join("presets");
	let index: Vec<IndexEntry> = serde_json::from_slice(&fs::read(presets_dir.join("index.json"))?)?;
	let mut presets = pb::Presets::default();
	for entry in index {
		let bytes = fs::read(presets_dir.join(format!("{}.json", entry.id)))?;
		let raw: Map<String, Value> = serde_json::from_slice(&bytes)?;
		let model: PatternModel = serde_json::from_value(Value::Object(raw.clone()))?;
		let outline = raw
			.contains_key("outlineColor")
			.then(|| rgb(&model.outline_color))
			.transpose()?;
		presets.presets.push(pb::Preset {
			id:      entry.id,
			name:    entry.name,
			pattern: Some(pattern_to_pb(&model, outline)?),
		});
	}
	let presets_bytes = presets.encode_to_vec();
	fs::write(assets_dir().join("presets.pb"), &presets_bytes)?;
	println!(
		"{}",
		json!({
			"poses": libraries,
			"mappings": file.mappings.len(),
			"aliases": aliases,
			"cell-mappings.pb": mappings_bytes.len(),
			"presets": presets.presets.len(),
			"presets.pb": presets_bytes.len(),
		})
	);
	Ok(())
}

fn library_to_pb(library: JsonPoseLibrary) -> pb::PoseLibrary {
	pb::PoseLibrary {
		ear_left_path_d:  library.components.ear_left,
		ear_right_path_d: library.components.ear_right,
		tail_path_d:      library.components.tail,
		poses:            library
			.poses
			.into_iter()
			.map(|pose| pb::Pose {
				name:     pose.name,
				file:     pose.file,
				view_box: pose.view_box,
				root:     Some(node_to_pb(pose.root)),
			})
			.collect(),
	}
}

fn node_to_pb(node: JsonNode) -> pb::Node {
	pb::Node {
		tag:      node.tag,
		attrs:    node
			.attrs
			.into_iter()
			.map(|(name, value)| pb::Attr { name, value })
			.collect(),
		children: node.children.into_iter().map(node_to_pb).collect(),
	}
}

fn mapping_to_pb(key: &str, mapping: &JsonMapping) -> Result<pb::CellMapping> {
	let mut grid: BTreeMap<(u32, u32), &[[i32; 2]]> = BTreeMap::new();
	for (cell, pixels) in &mapping.cells {
		let (column, row) = cell
			.split_once(',')
			.ok_or_else(|| format!("{key}: cell {cell:?} is not col,row"))?;
		let (column, row): (u32, u32) = (column.parse()?, row.parse()?);
		if column >= mapping.cells_x || row >= mapping.cells_y {
			return Err(format!("{key}: cell {cell} lies outside its grid").into());
		}
		grid.insert((row, column), pixels);
	}
	let mut counts = Vec::new();
	let mut offsets = Vec::new();
	for row in 0..mapping.cells_y {
		for column in 0..mapping.cells_x {
			let pixels = grid.get(&(row, column)).copied().unwrap_or_default();
			counts.push(u32::try_from(pixels.len())?);
			for &[dx, dy] in pixels {
				offsets.extend([dx - column.cast_signed(), dy - row.cast_signed()]);
			}
		}
	}
	Ok(pb::CellMapping {
		cells_x: mapping.cells_x,
		cells_y: mapping.cells_y,
		origin_x: mapping.origin[0],
		origin_y: mapping.origin[1],
		svg_w: mapping.svg_w,
		svg_h: mapping.svg_h,
		counts,
		offsets,
		..Default::default()
	})
}

/// `0xRRGGBB` for a sanitized `#RRGGBB`.
fn rgb(hex: &str) -> Result<u32> {
	let digits = hex
		.strip_prefix('#')
		.ok_or_else(|| format!("color {hex:?} is not #RRGGBB"))?;
	Ok(u32::from_str_radix(digits, 16)?)
}

fn pattern_to_pb(model: &PatternModel, outline_color: Option<u32>) -> Result<pb::Pattern> {
	let mut palette: Vec<u32> = Vec::new();
	let mut parts = Vec::with_capacity(PatternPart::ALL.len());
	for part in PatternPart::ALL {
		let mut cells = Vec::new();
		for spot in model.spots(part) {
			let color = rgb(&spot.color)?;
			let index = palette.iter().position(|&c| c == color).unwrap_or_else(|| {
				palette.push(color);
				palette.len() - 1
			});
			cells.extend([spot.x.cast_unsigned(), spot.y.cast_unsigned(), u32::try_from(index)?]);
		}
		parts.push(Some(pb::Spots { cells }));
	}
	let [head, body, tail, leg_fl, leg_fr, leg_rl, leg_rr, ear_l, ear_r] =
		<[_; 9]>::try_from(parts).map_err(|_| "nine parts")?;
	Ok(pb::Pattern {
		base_color: rgb(&model.base_color)?,
		eye_color: rgb(&model.eye_color)?,
		eye_bg_color: rgb(&model.eye_bg_color)?,
		outline_color,
		odd_eye: model.odd_eye,
		eye_color_left: rgb(&model.eye_color_left)?,
		eye_color_right: rgb(&model.eye_color_right)?,
		palette,
		head,
		body,
		tail,
		leg_fl,
		leg_fr,
		leg_rl,
		leg_rr,
		ear_l,
		ear_r,
	})
}
