//! Carly's tools for canvas blocks: read a canvas's shapes, see an area of
//! it as a picture, edit shapes by id, and list, undo or redo its steps.
//!
//! Coordinates are page units, the canvas's own (one view px at 100%).
//! Shapes go by their ids (16 hex digits); a shape an edit adds, groups or
//! copies may take a `ref` name that later edits of the same call use. One
//! `canvas_edit` call is one undo step ([`Batch`]), and none of it lands
//! when one of its edits fails. Undo is the block's own: this window's edits
//! to it, the user's and Carly's alike.

use std::fmt::Write as _;

use glam::DVec2;
use rustc_hash::FxHashSet;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use stencil_canvas::{
	doc::{Doc, Entry, Write},
	editor::{Batch, Command, Editor, End, Inspect, Make, Style, StyleEdit},
	geom::{self, Rect},
	model::{Color, Dash, Form, Head, Id, Kind, Look, Paper, Pen, Route, Shape, Swatch},
	view::CanvasView,
};
use stencil_carly::{Answer, Image, Tool};
use stencil_encoding::base64::{Engine as _, STANDARD};

use super::tools::{Builtin, Outcome};
use crate::{
	files::hub::expand_home,
	view::{Tern, canvas},
};

/// Shapes `canvas_read` lists unless told otherwise.
const SHAPES: u64 = 200;
/// The most shapes it lists.
const MAX_SHAPES: u64 = 2000;
/// Steps `canvas_history` lists unless told otherwise.
const STEPS: u64 = 20;
/// The longest side of a shot, px: what a model sees without scaling.
const SHOT_SIDE: f64 = 1568.0;
/// The most px per page unit a shot takes (a small area stays sharp).
const SHOT_SCALE: f64 = 2.0;
/// Room around shapes a shot or `show` frames, page units.
const MARGIN: f64 = 24.0;
/// Shapes a history step names per verb before it counts the rest.
const NAMED: usize = 6;

/// What `order` takes.
const ORDERS: [(&str, Command); 4] = [
	("front", Command::BringToFront),
	("forward", Command::BringForward),
	("backward", Command::SendBackward),
	("back", Command::SendToBack),
];
/// What `align` takes.
const EDGES: [(&str, Command); 6] = [
	("left", Command::AlignLeft),
	("center", Command::AlignCenter),
	("right", Command::AlignRight),
	("top", Command::AlignTop),
	("middle", Command::AlignMiddle),
	("bottom", Command::AlignBottom),
];
/// What `distribute` takes.
const SPREADS: [(&str, Command); 2] =
	[("horizontal", Command::DistributeH), ("vertical", Command::DistributeV)];
/// What `flip` takes.
const FLIPS: [(&str, Command); 2] = [("horizontal", Command::FlipH), ("vertical", Command::FlipV)];

/// Carly's canvas tools, for [`super::tools::BUILTINS`].
pub fn builtins() -> [Builtin; 4] {
	let block = json!({
		"type": ["string", "integer"],
		"description": "A canvas block's id or title. Default: the focused canvas block, else the only one open."
	});
	let ids = json!({ "type": "array", "items": { "type": "string" }, "description": "Shape ids." });
	let area = json!({
		"type": "object",
		"description": "A page area: top-left x, y and size w, h.",
		"properties": {
			"x": { "type": "number" }, "y": { "type": "number" },
			"w": { "type": "number" }, "h": { "type": "number" }
		},
		"required": ["x", "y", "w", "h"]
	});
	[
		Builtin {
			run:  |app, call| reply(read(app, &call.args)),
			tool: Tool {
				name:        "canvas_read",
				label:       "Read canvas",
				description: String::from(
					"Read a canvas block (the whiteboard): every shape back to front with its id, \
					 type, page box (x, y, w, h), text, color, fill, outline width, dash, font size, \
					 opacity, group and lock, and arrow and line ends; the page area the user sees \
					 (`view`), the selection, the look, the paper, the style new shapes take and how \
					 many steps undo and redo can take. Coordinates are page units (a view px at \
					 100%). Filter with `ids` (with what is inside them) or `area`.",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"block": block,
						"ids": ids,
						"area": area,
						"max_shapes": { "type": "integer", "minimum": 1, "maximum": MAX_SHAPES, "description": "Default 200." }
					}
				}),
			},
		},
		Builtin {
			run:  |app, call| shot(app, &call.args).into(),
			tool: Tool {
				name:        "canvas_shot",
				label:       "Look at canvas",
				description: String::from(
					"See part of a canvas block as a picture: its shapes on the page color (no grid, \
					 no selection) in the window's theme. Default: what the user sees of it; else a \
					 page `area`, or the box around `ids`. The answer says how picture pixels map to \
					 page units.",
				),
				parameters:  json!({
					"type": "object",
					"properties": { "block": block, "area": area, "ids": ids }
				}),
			},
		},
		Builtin {
			run:  |app, call| reply(edit(app, &call.args)),
			tool: Tool {
				name:        "canvas_edit",
				label:       "Edit canvas",
				description: String::from(EDIT_GUIDE),
				parameters:  json!({
					"type": "object",
					"properties": {
						"block": block,
						"edits": { "type": "array", "items": edit_schema(&ids) }
					},
					"required": ["edits"]
				}),
			},
		},
		Builtin {
			run:  |app, call| history(app, &call.args).into(),
			tool: Tool {
				name:        "canvas_history",
				label:       "Canvas history",
				description: String::from(
					"List, undo or redo a canvas block's steps: this window's edits to it, the user's \
					 and yours (each canvas_edit call is one), newest first. `steps`: how many to undo \
					 or redo (default 1) or list (default 20).",
				),
				parameters:  json!({
					"type": "object",
					"properties": {
						"block": block,
						"operation": { "type": "string", "enum": ["list", "undo", "redo"], "default": "list" },
						"steps": { "type": "integer", "minimum": 1, "maximum": 256 }
					}
				}),
			},
		},
	]
}

/// What `canvas_edit` tells the model.
const EDIT_GUIDE: &str =
	"Edit a canvas block by shape id: the edits in order, as one undo step (nothing lands when one \
	 fails). Each edit has an `op`:\n- add: `type` rect|ellipse|diamond|triangle (x, y, w, h; \
	 `text` inside), text (x, y, `text`; `w` wraps it), arrow (each end either attaches to a shape \
	 id or ref, `from_shape` / `to_shape`, or sits at a point [x, y], `from_point` / `to_point`; \
	 `text` on it), line (`from_point`, `to_point`), polygon|curve|ink|highlight (`points` [[x, \
	 y], …]; curve `closed`), image (`path` of a local file, x, y; `w`). New shapes take the \
	 canvas's current style; style fields override it. `ref` names the new shape for later edits \
	 of this call.\n- move (`ids`; by `dx`, `dy`, or to the top-left `x`, `y` of their box), \
	 resize (`ids`; the box's new `w`, `h`; top-left kept unless `x`, `y`), rotate (`ids`, \
	 `degrees` clockwise), text (`id`, `text`), style (`ids` and style fields), delete (`ids`), \
	 lock, unlock (`ids`).\n- group (`ids`; `ref` names the group), ungroup, duplicate (`ids`; \
	 copies 16 down and right; `ref` for a single copy), order (`ids`, `to` \
	 front|forward|backward|back), align (`ids`, `edge` left|center|right|top|middle|bottom), \
	 distribute (`ids`, `axis` horizontal|vertical), flip (`ids`, `axis`).\n- look (`look` \
	 clean|mono|sketch), paper (`paper` dots|grid|lines|none), show (`ids`, or x, y, w, h: moves \
	 the user's view there; place new shapes inside canvas_read's `view` or show them).\nStyle \
	 fields: `color` and `fill` take palette names that follow the light or dark theme (ink, red, \
	 orange, yellow, green, emerald, cyan, sky, blue, violet, pink, indigo, slate, light slate, \
	 pale slate, paper) or #rrggbb (fill \"none\" clears it); `width` (outline, 0.5-32), `dash` \
	 solid|dashed|dotted, `opacity` 0-1, `font_size`, `align` left|center|right, `valign` \
	 top|middle|bottom, `bold`, `italic`, `underline`, `size` (ink diameter), `start_head`, \
	 `end_head` none|open|filled|bar|dot|diamond, `route` straight|curve|elbow. Locked shapes \
	 refuse edits until unlocked. Answers with the refs, the shapes touched as canvas_read lists \
	 them, those removed, and notes on style fields no shape took.";

/// The schema of one `canvas_edit` edit.
fn edit_schema(ids: &Value) -> Value {
	let number = json!({ "type": "number" });
	let string = json!({ "type": "string" });
	let boolean = json!({ "type": "boolean" });
	let words = |words: &[&str]| json!({ "type": "string", "enum": words });
	let point =
		json!({ "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 });
	let heads = words(&["none", "open", "filled", "bar", "dot", "diamond"]);
	let properties: Map<String, Value> = [
		(
			"op",
			words(&[
				"add",
				"move",
				"resize",
				"rotate",
				"text",
				"style",
				"delete",
				"lock",
				"unlock",
				"group",
				"ungroup",
				"duplicate",
				"order",
				"align",
				"distribute",
				"flip",
				"look",
				"paper",
				"show",
			]),
		),
		(
			"type",
			words(&[
				"rect",
				"ellipse",
				"diamond",
				"triangle",
				"text",
				"arrow",
				"line",
				"polygon",
				"curve",
				"ink",
				"highlight",
				"image",
			]),
		),
		("ref", string.clone()),
		("id", string.clone()),
		("ids", ids.clone()),
		("x", number.clone()),
		("y", number.clone()),
		("w", number.clone()),
		("h", number.clone()),
		("dx", number.clone()),
		("dy", number.clone()),
		("degrees", number.clone()),
		("text", string.clone()),
		("path", string.clone()),
		("from_shape", string.clone()),
		("to_shape", string.clone()),
		("from_point", point.clone()),
		("to_point", point.clone()),
		("points", json!({ "type": "array", "items": point })),
		("closed", boolean.clone()),
		("edge", words(&["left", "center", "right", "top", "middle", "bottom"])),
		("axis", words(&["horizontal", "vertical"])),
		("look", words(&["clean", "mono", "sketch"])),
		("paper", words(&["dots", "grid", "lines", "none"])),
		("color", string.clone()),
		("fill", string),
		("width", number.clone()),
		("dash", words(&["solid", "dashed", "dotted"])),
		("opacity", number.clone()),
		("font_size", number.clone()),
		("align", words(&["left", "center", "right"])),
		("valign", words(&["top", "middle", "bottom"])),
		("bold", boolean.clone()),
		("italic", boolean.clone()),
		("underline", boolean),
		("size", number),
		("start_head", heads.clone()),
		("end_head", heads),
		("route", words(&["straight", "curve", "elbow"])),
	]
	.into_iter()
	.map(|(key, schema)| (key.to_owned(), schema))
	.collect();
	json!({ "type": "object", "required": ["op"], "properties": properties })
}

/// A JSON result as the answer.
fn reply(result: Result<Value, String>) -> Outcome {
	result
		.map_or_else(Answer::err, |value| Answer::ok(value.to_string()))
		.into()
}

/// The canvas block `args.block` names, else the focused one, else the
/// only one open.
fn block(app: &Tern, args: &Value) -> Result<u64, String> {
	let open: Vec<u64> = app.stage.canvas_views_ref().map(|v| v.id).collect();
	let spec = match args.get("block") {
		Some(Value::Number(n)) => n.to_string(),
		Some(Value::String(s)) => s.trim().to_owned(),
		_ => String::new(),
	};
	if !spec.is_empty() {
		let id = app
			.session
			.resolve(&spec)
			.ok_or_else(|| format!("No block is called `{spec}`."))?;
		return if open.contains(&id) {
			Ok(id)
		} else {
			Err(format!("Block {id} is no canvas block (canvas blocks: {open:?})."))
		};
	}
	if let Some(id) = canvas::focused(app) {
		return Ok(id);
	}
	match open.as_slice() {
		[only] => Ok(*only),
		[] => Err(String::from(
			"No canvas block is open; run_command new_canvas_block opens one beside the focused \
			 block.",
		)),
		many => Err(format!("Canvas blocks {many:?} are open; name one with `block`.")),
	}
}

/// `canvas_read`.
fn read(app: &Tern, args: &Value) -> Result<Value, String> {
	let id = block(app, args)?;
	let editor = canvas::editor(app, id)?;
	let doc = editor.doc();
	let max = args
		.get("max_shapes")
		.and_then(Value::as_u64)
		.map_or(SHAPES, |n| n.clamp(1, MAX_SHAPES));
	let area = args.get("area").map(rect).transpose()?;
	let picked: Vec<Id> = match args.get("ids") {
		Some(ids) => {
			let roots = shape_ids(ids, &[])?;
			if let Some(&gone) = roots.iter().find(|&&id| doc.shape(id).is_none()) {
				return Err(format!("no shape {gone}"));
			}
			tree(doc, &roots)
		},
		None => tree(doc, doc.children(None)),
	};
	let met = |id: &Id| {
		area.is_none_or(|a| {
			editor
				.frame(*id)
				.unwrap_or_else(|| doc.bounds(*id))
				.intersects(&a)
		})
	};
	let total = picked.iter().filter(|id| met(id)).count();
	let shapes: Vec<Value> = picked
		.iter()
		.filter(|id| met(id))
		.take(max as usize)
		.filter_map(|&id| doc.shape(id))
		.map(|shape| shape_json(&editor, shape))
		.collect();
	let view = editor.visible();
	let meta = doc.meta();
	Ok(json!({
		"block": id,
		"look": name(meta.look),
		"paper": name(meta.paper),
		"view": {
			"x": round(view.x), "y": round(view.y), "w": round(view.w), "h": round(view.h),
			"zoom": (editor.camera().zoom * 100.0).round() / 100.0,
		},
		"selection": editor.selection().iter().map(Id::to_string).collect::<Vec<_>>(),
		"new_shapes": style_json(editor.style()),
		"undo": editor.history().undoable().count(),
		"redo": editor.history().redoable().count(),
		"total": total,
		"more": total - shapes.len(),
		"shapes": shapes,
	}))
}

/// `roots` and everything inside them, each before its children, siblings
/// back to front.
fn tree(doc: &Doc, roots: &[Id]) -> Vec<Id> {
	let mut out = Vec::new();
	let mut stack: Vec<Id> = roots.iter().rev().copied().collect();
	while let Some(id) = stack.pop() {
		out.push(id);
		stack.extend(doc.children(Some(id)).iter().rev());
	}
	out
}

/// `shape` as Carly reads it: id, type, page box, text, style, ends, group
/// and lock (defaults left out).
fn shape_json(editor: &Editor, shape: &Shape) -> Value {
	let doc = editor.doc();
	let mut out = Map::new();
	let mut put = |key: &str, value: Value| {
		out.insert(key.to_owned(), value);
	};
	put("id", json!(shape.id.to_string()));
	put("type", json!(type_name(shape)));
	if let Some(f) = editor.frame(shape.id) {
		put("x", json!(round(f.x)));
		put("y", json!(round(f.y)));
		put("w", json!(round(f.w)));
		put("h", json!(round(f.h)));
	}
	let m = doc.transform(shape.id);
	let degrees = m.matrix2.x_axis.y.atan2(m.matrix2.x_axis.x).to_degrees();
	if degrees.abs() >= 0.05 {
		put("rotation", json!(round(degrees)));
	}
	if let Some(text) = shape.kind.text().filter(|t| !t.is_empty()) {
		put("text", json!(text));
	}
	let style = Inspect::of(shape);
	if let Some(color) = style.color {
		put("color", json!(color_name(color)));
	}
	if style.has.fill {
		put(
			"fill",
			json!(
				style
					.fill
					.flatten()
					.map_or_else(|| String::from("none"), color_name)
			),
		);
	}
	if style.has.stroke {
		put("width", json!(style.width));
		if let Some(dash) = style.dash.filter(|&d| d != Dash::Solid) {
			put("dash", json!(name(dash)));
		}
	}
	if style.has.text {
		put("font_size", json!(style.size));
	}
	if style.has.ink {
		put("size", json!(style.ink));
	}
	if let Some(heads) = style.heads {
		for (key, head) in [("start_head", heads.start), ("end_head", heads.end)] {
			if head != Head::None {
				put(key, json!(name(head)));
			}
		}
	}
	if let Some(route) = style.route.filter(|&r| r != Route::Straight) {
		put("route", json!(name(route)));
	}
	if shape.opacity < 1.0 {
		put("opacity", json!(shape.opacity));
	}
	let page = |p: DVec2| {
		let p = m.transform_point2(p);
		json!([round(p.x), round(p.y)])
	};
	match &shape.kind {
		Kind::Arrow(a) => {
			for (end, shape_key, point_key) in
				[(&a.start, "from_shape", "from_point"), (&a.end, "to_shape", "to_point")]
			{
				match &end.bind {
					Some(b) => put(shape_key, json!(b.target.to_string())),
					None => put(point_key, page(end.point)),
				}
			}
		},
		Kind::Line(l) => {
			put("from_point", page(l.start));
			put("to_point", page(l.end));
		},
		Kind::Polygon(p) => put("points", json!(p.points.len())),
		Kind::Curve(c) => {
			put("points", json!(c.points.len()));
			if c.closed {
				put("closed", json!(true));
			}
		},
		Kind::Ink(i) => put("points", json!(i.points.len())),
		Kind::Group => put("children", json!(doc.children(Some(shape.id)).len())),
		Kind::Geo(_) | Kind::Text(_) | Kind::Image(_) => {},
	}
	if let Some(group) = doc.parent(shape.id) {
		put("group", json!(group.to_string()));
	}
	if shape.locked {
		put("locked", json!(true));
	}
	Value::Object(out)
}

/// The style new shapes take.
fn style_json(style: &Style) -> Value {
	json!({
		"color": color_name(style.color),
		"fill": style.fill.map_or_else(|| String::from("none"), color_name),
		"width": style.width,
		"dash": name(style.dash),
		"opacity": style.opacity,
		"font_size": style.text.size,
		"size": style.ink,
	})
}

/// What `canvas_read` calls `shape`'s kind (`canvas_edit` adds the same).
const fn type_name(shape: &Shape) -> &'static str {
	match &shape.kind {
		Kind::Geo(g) => match g.form {
			Form::Rect => "rect",
			Form::Ellipse => "ellipse",
			Form::Diamond => "diamond",
			Form::Triangle => "triangle",
		},
		Kind::Line(_) => "line",
		Kind::Arrow(_) => "arrow",
		Kind::Polygon(_) => "polygon",
		Kind::Curve(_) => "curve",
		Kind::Ink(i) => match i.pen {
			Pen::Ink => "ink",
			Pen::Highlighter => "highlight",
		},
		Kind::Text(_) => "text",
		Kind::Image(_) => "image",
		Kind::Group => "group",
	}
}

/// `color` by its palette name (lowercase), else as `#rrggbb[aa]`.
fn color_name(color: Color) -> String {
	match color {
		Color::Swatch(s) => s.name().to_lowercase(),
		Color::Rgba(_) => color.to_string(),
	}
}

/// A model enum's JSON name (`dashed`, `sketch`, …).
fn name(value: impl Serialize) -> String {
	match serde_json::to_value(value) {
		Ok(Value::String(name)) => name,
		_ => String::new(),
	}
}

/// A page coordinate to a tenth.
fn round(v: f64) -> f64 {
	(v * 10.0).round() / 10.0
}

/// `canvas_shot`.
fn shot(app: &mut Tern, args: &Value) -> Answer {
	match picture(app, args) {
		Ok(answer) => answer,
		Err(why) => Answer::err(why),
	}
}

/// The shot's answer: the mapping in words, the picture after it.
fn picture(app: &mut Tern, args: &Value) -> Result<Answer, String> {
	let id = block(app, args)?;
	let (area, met) = {
		let editor = canvas::editor(app, id)?;
		let area = match (args.get("area"), args.get("ids")) {
			(Some(area), _) => rect(area)?,
			(None, Some(ids)) => frame_of(&editor, &shape_ids(ids, &[])?)?.inflate(MARGIN),
			(None, None) => editor.visible(),
		};
		let mut met = Vec::new();
		editor.doc().query(area, &mut met);
		met.sort_unstable();
		met.dedup();
		(area, met.len())
	};
	if !(area.w > 0.0 && area.h > 0.0) {
		return Err(String::from("the area needs a positive w and h"));
	}
	let scale = (SHOT_SIDE / area.w.max(area.h)).min(SHOT_SCALE);
	let png = canvas::shot(app, id, area, scale as f32)?;
	let (width, height) = stencil_image::info(&png).map_or((0, 0), |i| (i.width, i.height));
	let (x, y, s) = (round(area.x), round(area.y), (scale * 1000.0).round() / 1000.0);
	let text = format!(
		"Canvas block {id}, page area x {x}, y {y}, w {}, h {}, with {met} shape(s) in it. The \
		 picture is {width}×{height} px at {s} px per page unit: picture pixel (px, py) is page \
		 point ({x} + px / {s}, {y} + py / {s}).",
		round(area.w),
		round(area.h),
	);
	let image = Image { mime: String::from("image/png"), data: STANDARD.encode(&png) };
	Ok(Answer::ok(text).with_image(image))
}

/// `canvas_edit`.
fn edit(app: &mut Tern, args: &Value) -> Result<Value, String> {
	let id = block(app, args)?;
	drop(canvas::editor(app, id)?);
	let edits = args
		.get("edits")
		.and_then(Value::as_array)
		.filter(|edits| !edits.is_empty())
		.ok_or("`edits` must be a list of edits")?;
	CanvasView::edit(app, id, |editor, measure| {
		let mut script = Script::default();
		let mut batch = editor.batch(measure);
		for (at, edit) in edits.iter().enumerate() {
			let applied = edit
				.as_object()
				.ok_or_else(|| String::from("an edit is an object"))
				.and_then(|edit| script.apply(&mut batch, edit));
			if let Err(why) = applied {
				batch.abandon();
				let op = edit.get("op").and_then(Value::as_str).unwrap_or("?");
				return Err(format!("Nothing changed: edit {} ({op}): {why}", at + 1));
			}
		}
		drop(batch);
		if let Some(area) = script.show {
			editor.show(area);
		}
		Ok(script.report(editor))
	})
	.ok_or_else(|| format!("canvas block {id} is gone"))?
}

/// One `canvas_edit` call under way.
#[derive(Default)]
struct Script {
	/// The `ref` names given so far, with their shapes.
	refs:    Vec<(String, Id)>,
	/// The shapes added, changed or removed, in order.
	touched: Vec<Id>,
	/// Style fields no shape took.
	notes:   Vec<String>,
	/// Where the user's view goes once the edits are in.
	show:    Option<Rect>,
}

impl Script {
	/// Applies `edit` to `batch`.
	fn apply(&mut self, batch: &mut Batch<'_>, edit: &Map<String, Value>) -> Result<(), String> {
		let op = edit.get("op").and_then(Value::as_str).unwrap_or_default();
		let ids = || {
			shape_ids(
				edit
					.get("ids")
					.or_else(|| edit.get("id"))
					.unwrap_or(&Value::Null),
				&self.refs,
			)
		};
		let arrange = |table: &[(&str, Command)], key: &str| {
			let word = edit.get(key).and_then(Value::as_str).unwrap_or_default();
			table
				.iter()
				.find(|(name, _)| name.eq_ignore_ascii_case(word))
				.map(|&(_, command)| command)
				.ok_or_else(|| {
					let names: Vec<&str> = table.iter().map(|(name, _)| *name).collect();
					format!("`{key}` takes {}", names.join(", "))
				})
		};
		match op {
			"add" => {
				let make = self.make(edit)?;
				let id = batch
					.add(
						make,
						&style_edits(edit)?
							.into_iter()
							.map(|(_, e)| e)
							.collect::<Vec<_>>(),
					)
					.map_err(|e| e.to_string())?;
				self.name(edit, &[id])?;
				self.touched.push(id);
			},
			"move" => {
				let ids = ids()?;
				let at = frame_of(batch.editor(), &ids)?;
				let (dx, dy) = (number(edit, "dx")?, number(edit, "dy")?);
				let (x, y) = (number(edit, "x")?, number(edit, "y")?);
				if [dx, dy, x, y].iter().all(Option::is_none) {
					return Err(String::from("move takes dx, dy or x, y"));
				}
				let by = DVec2::new(
					dx.or_else(|| x.map(|x| x - at.x)).unwrap_or(0.0),
					dy.or_else(|| y.map(|y| y - at.y)).unwrap_or(0.0),
				);
				batch.translate(&ids, by).map_err(|e| e.to_string())?;
				self.touched.extend(ids);
			},
			"resize" => {
				let ids = ids()?;
				let at = frame_of(batch.editor(), &ids)?;
				let (w, h) = (number(edit, "w")?, number(edit, "h")?);
				if w.is_none() && h.is_none() {
					return Err(String::from("resize takes w or h"));
				}
				let (w, h) = (w.unwrap_or(at.w), h.unwrap_or(at.h));
				if w <= 0.0 || h <= 0.0 {
					return Err(String::from("w and h must be positive"));
				}
				let x = number(edit, "x")?.unwrap_or(at.x);
				let y = number(edit, "y")?.unwrap_or(at.y);
				batch
					.reframe(&ids, Rect::new(x, y, w, h))
					.map_err(|e| e.to_string())?;
				self.touched.extend(ids);
			},
			"rotate" => {
				let ids = ids()?;
				let degrees = need(edit, "degrees")?;
				batch
					.rotate(&ids, degrees.to_radians())
					.map_err(|e| e.to_string())?;
				self.touched.extend(ids);
			},
			"text" => {
				let ids = ids()?;
				let &[id] = ids.as_slice() else {
					return Err(String::from("text takes one `id`"));
				};
				let text = edit
					.get("text")
					.and_then(Value::as_str)
					.ok_or("text takes `text`")?;
				batch.retext(id, text).map_err(|e| e.to_string())?;
				self.touched.push(id);
			},
			"style" => {
				let ids = ids()?;
				let edits = style_edits(edit)?;
				if edits.is_empty() {
					return Err(String::from("style takes style fields"));
				}
				for (key, style) in edits {
					if batch.restyle(&ids, style).map_err(|e| e.to_string())? == 0 {
						self
							.notes
							.push(format!("`{key}`: none of these shapes has it, or it already matched"));
					}
				}
				self.touched.extend(ids);
			},
			"delete" => {
				let ids = ids()?;
				batch.delete(&ids).map_err(|e| e.to_string())?;
				self.touched.extend(ids);
			},
			"lock" | "unlock" => {
				let ids = ids()?;
				batch.lock(&ids, op == "lock").map_err(|e| e.to_string())?;
				self.touched.extend(ids);
			},
			"group" | "ungroup" | "duplicate" | "order" | "align" | "distribute" | "flip" => {
				let command = match op {
					"group" => Command::Group,
					"ungroup" => Command::Ungroup,
					"duplicate" => Command::Duplicate,
					"order" => arrange(&ORDERS, "to")?,
					"align" => arrange(&EDGES, "edge")?,
					"distribute" => arrange(&SPREADS, "axis")?,
					_ => arrange(&FLIPS, "axis")?,
				};
				let ids = ids()?;
				let made = batch.run(&ids, command).map_err(|e| e.to_string())?;
				if matches!(command, Command::Group | Command::Duplicate) {
					self.name(edit, &made)?;
				}
				self.touched.extend(ids);
				self.touched.extend(made);
			},
			"look" => {
				let look: Look = field(edit, "look")?.ok_or("look takes `look`")?;
				batch
					.run(&[], Command::Look(look))
					.map_err(|e| e.to_string())?;
			},
			"paper" => {
				let paper: Paper = field(edit, "paper")?.ok_or("paper takes `paper`")?;
				batch
					.run(&[], Command::Paper(paper))
					.map_err(|e| e.to_string())?;
			},
			"show" => {
				self.show = Some(if edit.contains_key("ids") || edit.contains_key("id") {
					frame_of(batch.editor(), &ids()?)?.inflate(MARGIN)
				} else {
					area(edit)?
				});
			},
			_ => return Err(format!("unknown op `{op}`")),
		}
		Ok(())
	}

	/// What an `add` edit makes.
	fn make(&self, edit: &Map<String, Value>) -> Result<Make, String> {
		let kind = edit
			.get("type")
			.and_then(Value::as_str)
			.ok_or("add takes a `type`")?;
		let text = edit
			.get("text")
			.and_then(Value::as_str)
			.unwrap_or_default()
			.to_owned();
		let at = || Ok::<_, String>(DVec2::new(need(edit, "x")?, need(edit, "y")?));
		let points = || {
			edit
				.get("points")
				.and_then(Value::as_array)
				.ok_or_else(|| format!("{kind} takes `points`"))?
				.iter()
				.map(|p| point(p).ok_or_else(|| String::from("a point is [x, y]")))
				.collect::<Result<Vec<_>, _>>()
		};
		let place = |key: &str| {
			edit
				.get(key)
				.and_then(point)
				.ok_or_else(|| format!("a line takes `{key}` [x, y]; arrows attach to shapes"))
		};
		Ok(match kind {
			"rect" | "ellipse" | "diamond" | "triangle" => {
				let form: Form = serde_json::from_value(json!(kind)).map_err(|e| e.to_string())?;
				let corner = at()?;
				let rect = Rect::new(corner.x, corner.y, need(edit, "w")?, need(edit, "h")?);
				Make::Geo { form, rect, label: text }
			},
			"text" => Make::Text { at: at()?, text, width: number(edit, "w")? },
			"arrow" => Make::Arrow {
				from:  self.end(edit, "from_shape", "from_point")?,
				to:    self.end(edit, "to_shape", "to_point")?,
				label: text,
			},
			"line" => Make::Line { from: place("from_point")?, to: place("to_point")? },
			"polygon" => Make::Polygon { points: points()?, label: text },
			"curve" => {
				Make::Curve { points: points()?, closed: field(edit, "closed")?.unwrap_or(false) }
			},
			"ink" => Make::Ink { points: points()?, pen: Pen::Ink },
			"highlight" => Make::Ink { points: points()?, pen: Pen::Highlighter },
			"image" => {
				let path = edit
					.get("path")
					.and_then(Value::as_str)
					.ok_or("image takes a `path`")?;
				let bytes =
					std::fs::read(expand_home(path)).map_err(|e| format!("can't read {path}: {e}"))?;
				Make::Image { bytes, at: at()?, width: number(edit, "w")? }
			},
			_ => return Err(format!("unknown type `{kind}`")),
		})
	}

	/// An arrow end: field `shape_key` (a shape id or ref it attaches to) or
	/// `point_key` (a page point), exactly one of them.
	fn end(
		&self,
		edit: &Map<String, Value>,
		shape_key: &str,
		point_key: &str,
	) -> Result<End, String> {
		let given = |key| edit.get(key).filter(|v| !v.is_null());
		match (given(shape_key), given(point_key)) {
			(Some(shape @ Value::String(_)), None) => Ok(End::Shape(shape_ids(shape, &self.refs)?[0])),
			(Some(_), None) => Err(format!("`{shape_key}` is a shape id or ref")),
			(None, Some(value)) => point(value)
				.map(End::Point)
				.ok_or_else(|| format!("`{point_key}` is a point [x, y]")),
			(Some(_), Some(_)) => {
				Err(format!("an arrow end takes `{shape_key}` or `{point_key}`, not both"))
			},
			(None, None) => Err(format!("an arrow takes `{shape_key}` or `{point_key}`")),
		}
	}

	/// Gives the edit's `ref` to the one shape it made.
	fn name(&mut self, edit: &Map<String, Value>, made: &[Id]) -> Result<(), String> {
		let Some(name) = edit.get("ref").and_then(Value::as_str) else {
			return Ok(());
		};
		let [id] = made else {
			return Err(format!("`ref` names one shape; this made {}", made.len()));
		};
		self.refs.retain(|(n, _)| n != name);
		self.refs.push((name.to_owned(), *id));
		Ok(())
	}

	/// The answer: the refs, the touched shapes as they are now, those gone,
	/// the notes.
	fn report(self, editor: &Editor) -> Value {
		let doc = editor.doc();
		let mut seen = FxHashSet::default();
		let touched: Vec<Id> = self
			.touched
			.into_iter()
			.filter(|&id| seen.insert(id))
			.collect();
		let shapes: Vec<Value> = touched
			.iter()
			.filter_map(|&id| doc.shape(id))
			.map(|shape| shape_json(editor, shape))
			.collect();
		let removed: Vec<String> = touched
			.iter()
			.filter(|&&id| doc.shape(id).is_none())
			.map(Id::to_string)
			.collect();
		let refs: Map<String, Value> = self
			.refs
			.into_iter()
			.map(|(name, id)| (name, json!(id.to_string())))
			.collect();
		let mut out = json!({ "refs": refs, "shapes": shapes });
		if !removed.is_empty() {
			out["removed"] = json!(removed);
		}
		if !self.notes.is_empty() {
			out["notes"] = json!(self.notes);
		}
		out
	}
}

/// The style fields of `edit` as style edits, each with its field.
fn style_edits(edit: &Map<String, Value>) -> Result<Vec<(&'static str, StyleEdit)>, String> {
	let fill = match edit.get("fill") {
		None => None,
		Some(Value::Null) => Some(None),
		Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("none") => Some(None),
		Some(value) => Some(Some(color("fill", value)?)),
	};
	let size = |key| Ok::<_, String>(number(edit, key)?.map(|n| n as f32));
	let mut out = Vec::new();
	let mut add = |key: &'static str, made: Option<StyleEdit>| out.extend(made.map(|e| (key, e)));
	let color_field = edit.get("color").map(|v| color("color", v)).transpose()?;
	add("color", color_field.map(StyleEdit::Color));
	add("fill", fill.map(StyleEdit::Fill));
	add("width", size("width")?.map(StyleEdit::Width));
	add("dash", field(edit, "dash")?.map(StyleEdit::Dash));
	add("opacity", size("opacity")?.map(StyleEdit::Opacity));
	add("font_size", size("font_size")?.map(StyleEdit::FontSize));
	add("align", field(edit, "align")?.map(StyleEdit::Align));
	add("valign", field(edit, "valign")?.map(StyleEdit::VAlign));
	add("bold", field(edit, "bold")?.map(StyleEdit::Bold));
	add("italic", field(edit, "italic")?.map(StyleEdit::Italic));
	add("underline", field(edit, "underline")?.map(StyleEdit::Underline));
	add("size", size("size")?.map(StyleEdit::InkSize));
	add("start_head", field(edit, "start_head")?.map(StyleEdit::StartHead));
	add("end_head", field(edit, "end_head")?.map(StyleEdit::EndHead));
	add("route", field(edit, "route")?.map(StyleEdit::Route));
	Ok(out)
}

/// A color by its palette name (any case) or as `#rrggbb[aa]`.
fn color(key: &str, value: &Value) -> Result<Color, String> {
	let word = value.as_str().map_or("", str::trim);
	if let Some(&swatch) = Swatch::ALL
		.iter()
		.find(|s| s.name().eq_ignore_ascii_case(word))
	{
		return Ok(Color::Swatch(swatch));
	}
	if word.starts_with('#') {
		return word.parse();
	}
	let names: Vec<String> = Swatch::ALL
		.iter()
		.map(|s| s.name().to_lowercase())
		.collect();
	Err(format!("`{key}` takes {} or #rrggbb", names.join(", ")))
}

/// Field `key` of `edit` as a `T` by its JSON name, when present.
fn field<T: DeserializeOwned>(edit: &Map<String, Value>, key: &str) -> Result<Option<T>, String> {
	match edit.get(key) {
		None | Some(Value::Null) => Ok(None),
		Some(value) => serde_json::from_value(value.clone())
			.map(Some)
			.map_err(|e| format!("`{key}`: {e}")),
	}
}

/// Number field `key` of `edit`, when present.
fn number(edit: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
	match edit.get(key) {
		None | Some(Value::Null) => Ok(None),
		Some(value) => value
			.as_f64()
			.filter(|n| n.is_finite())
			.map(Some)
			.ok_or_else(|| format!("`{key}` is a number")),
	}
}

/// Number field `key` of `edit`.
fn need(edit: &Map<String, Value>, key: &str) -> Result<f64, String> {
	number(edit, key)?.ok_or_else(|| format!("`{key}` is missing"))
}

/// `[x, y]` or `{"x", "y"}`.
fn point(value: &Value) -> Option<DVec2> {
	let (x, y) = match value {
		Value::Array(xy) if xy.len() == 2 => (xy[0].as_f64()?, xy[1].as_f64()?),
		Value::Object(o) => (o.get("x")?.as_f64()?, o.get("y")?.as_f64()?),
		_ => return None,
	};
	(x.is_finite() && y.is_finite()).then_some(DVec2::new(x, y))
}

/// `{"x", "y", "w", "h"}` as a page rectangle.
fn rect(value: &Value) -> Result<Rect, String> {
	area(value.as_object().ok_or("an area is {x, y, w, h}")?)
}

/// The `x`, `y`, `w` and `h` of `fields` as a page rectangle.
fn area(fields: &Map<String, Value>) -> Result<Rect, String> {
	let side = |key| need(fields, key);
	Ok(Rect::new(side("x")?, side("y")?, side("w")?, side("h")?))
}

/// Shape ids (or `refs` names): a list, or one string.
fn shape_ids(value: &Value, refs: &[(String, Id)]) -> Result<Vec<Id>, String> {
	let words: Vec<&str> = match value {
		Value::String(word) => vec![word.as_str()],
		Value::Array(words) => words
			.iter()
			.map(|w| w.as_str().ok_or("shape ids are strings"))
			.collect::<Result<_, _>>()?,
		_ => return Err(String::from("this edit takes `ids`")),
	};
	if words.is_empty() {
		return Err(String::from("`ids` is empty"));
	}
	words
		.into_iter()
		.map(|word| {
			let word = word.trim();
			refs
				.iter()
				.find(|(name, _)| name == word)
				.map(|&(_, id)| id)
				.map_or_else(|| word.parse::<Id>(), Ok)
				.map_err(|_| {
					format!(
						"`{word}` is no shape id (16 hex digits) nor a ref given earlier in this call"
					)
				})
		})
		.collect()
}

/// The page box of the frames of `ids`.
fn frame_of(editor: &Editor, ids: &[Id]) -> Result<Rect, String> {
	ids.iter()
		.map(|&id| editor.frame(id).ok_or_else(|| format!("no shape {id}")))
		.reduce(|a, b| Ok(a?.union(&b?)))
		.unwrap_or_else(|| Err(String::from("no shapes")))
}

/// `canvas_history`.
fn history(app: &mut Tern, args: &Value) -> Answer {
	let id = match block(app, args) {
		Ok(id) => id,
		Err(why) => return Answer::err(why),
	};
	let operation = args
		.get("operation")
		.and_then(Value::as_str)
		.unwrap_or("list");
	let steps = args.get("steps").and_then(Value::as_u64);
	let (undo, steps) = match operation {
		"list" => {
			return canvas::editor(app, id).map_or_else(Answer::err, |editor| {
				Answer::ok(listing(id, &editor, steps.map_or(STEPS, |n| n.clamp(1, 256)) as usize))
			});
		},
		"undo" => (true, steps.map_or(1, |n| n.clamp(1, 256)) as usize),
		"redo" => (false, steps.map_or(1, |n| n.clamp(1, 256)) as usize),
		other => return Answer::err(format!("Unknown operation `{other}` (list, undo or redo).")),
	};
	let said: Vec<String> = match canvas::editor(app, id) {
		Ok(editor) => {
			let history = editor.history();
			if undo {
				history.undoable().take(steps).map(step).collect()
			} else {
				history.redoable().take(steps).map(step).collect()
			}
		},
		Err(why) => return Answer::err(why),
	};
	let command = if undo { Command::Undo } else { Command::Redo };
	let done = said
		.iter()
		.take_while(|_| CanvasView::run(app, id, command))
		.count();
	let mut out = match (done, undo) {
		(0, true) => String::from("Nothing to undo."),
		(0, false) => String::from("Nothing to redo."),
		(n, true) => format!("Undid {n} step(s):\n"),
		(n, false) => format!("Redid {n} step(s):\n"),
	};
	for (at, line) in said.iter().take(done).enumerate() {
		let _ = writeln!(out, "{}. {line}", at + 1);
	}
	if let Ok(editor) = canvas::editor(app, id) {
		let history = editor.history();
		let _ = write!(
			out,
			"Now {} step(s) to undo, {} to redo.",
			history.undoable().count(),
			history.redoable().count()
		);
	}
	Answer::ok(out)
}

/// The block's steps in words, at most `limit` each way.
fn listing(id: u64, editor: &Editor, limit: usize) -> String {
	let history = editor.history();
	let (undo, redo) = (history.undoable().count(), history.redoable().count());
	let mut out = format!(
		"Canvas block {id}: {undo} step(s) to undo, {redo} to redo (this window's edits, the user's \
		 and yours, newest first).\n"
	);
	for (title, entries, total) in [
		("Undo", history.undoable().take(limit).collect::<Vec<_>>(), undo),
		("Redo", history.redoable().take(limit).collect(), redo),
	] {
		if entries.is_empty() {
			continue;
		}
		let _ = writeln!(out, "{title}:");
		for (at, entry) in entries.into_iter().enumerate() {
			let _ = writeln!(out, "{}. {}", at + 1, step(entry));
		}
		if total > limit {
			let _ = writeln!(out, "… {} more", total - limit);
		}
	}
	out.trim_end().to_owned()
}

/// One step in words: what it added, removed and changed, shapes named by
/// kind, id and text.
fn step(entry: Entry<'_>) -> String {
	let mut verbs: Vec<(String, Vec<String>)> = Vec::new();
	let mut add = |verb: String, what: String| match verbs.iter_mut().find(|(v, _)| *v == verb) {
		Some((_, shapes)) => shapes.push(what),
		None => verbs.push((verb, vec![what])),
	};
	let mut settings = Vec::new();
	for write in entry.writes() {
		match write {
			Write::Shape(None, Some(after)) => add(String::from("added"), label(after)),
			Write::Shape(Some(before), None) => add(String::from("removed"), label(before)),
			Write::Shape(Some(before), Some(after)) => add(changes(before, after), label(after)),
			Write::Meta(before, after) => {
				if before.look != after.look {
					settings.push(format!("look {} → {}", name(before.look), name(after.look)));
				}
				if before.paper != after.paper {
					settings.push(format!("paper {} → {}", name(before.paper), name(after.paper)));
				}
			},
			Write::Shape(None, None) | Write::Asset(..) => {},
		}
	}
	let mut parts: Vec<String> = verbs
		.into_iter()
		.map(|(verb, shapes)| {
			let named = shapes
				.iter()
				.take(NAMED)
				.cloned()
				.collect::<Vec<_>>()
				.join(", ");
			match shapes.len().saturating_sub(NAMED) {
				0 => format!("{verb} {named}"),
				more => format!("{verb} {named} and {more} more"),
			}
		})
		.collect();
	parts.extend(settings);
	if parts.is_empty() {
		String::from("changed image data")
	} else {
		parts.join("; ")
	}
}

/// `shape` as a step names it: kind, id and the start of its text.
fn label(shape: &Shape) -> String {
	let mut out = format!("{} {}", type_name(shape), shape.id);
	if let Some(text) = shape.kind.text().map(str::trim).filter(|t| !t.is_empty()) {
		let short: String = text.chars().take(24).collect();
		let more = if short.len() < text.len() { "…" } else { "" };
		let _ = write!(out, " {:?}", format!("{short}{more}"));
	}
	out
}

/// What changed between two states of a shape, as a verb (`moved`,
/// `resized/restyled`).
fn changes(before: &Shape, after: &Shape) -> String {
	let box_kind = matches!(after.kind, Kind::Geo(_) | Kind::Text(_) | Kind::Image(_) | Kind::Group);
	let (a, b) = (geom::frame(before), geom::frame(after));
	let aspects = [
		((before.x, before.y) != (after.x, after.y), "moved"),
		(before.rotation != after.rotation, "rotated"),
		((a.w, a.h) != (b.w, b.h) && box_kind, "resized"),
		(a != b && !box_kind, "reshaped"),
		(Inspect::of(before) != Inspect::of(after), "restyled"),
		(before.kind.text() != after.kind.text(), "retexted"),
		(before.index != after.index, "reordered"),
		(before.parent != after.parent, "regrouped"),
		(!before.locked && after.locked, "locked"),
		(before.locked && !after.locked, "unlocked"),
	];
	let words: Vec<&str> = aspects
		.iter()
		.filter(|(on, _)| *on)
		.map(|&(_, w)| w)
		.collect();
	if words.is_empty() {
		String::from("changed")
	} else {
		words.join("/")
	}
}

#[cfg(test)]
mod tests {
	use std::time::{Duration, Instant};

	use stencil_carly::{Call, Origin};

	use super::*;
	use crate::{session::Session, settings::Settings};

	/// A window on an ephemeral session with a canvas block open (its
	/// canvas in a hub of this process).
	fn app() -> Tern {
		let settings = Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.session.set_wake(std::sync::Arc::new(|| {}));
		app.canvases.set_wake(std::sync::Arc::new(|| {}));
		app.render();
		canvas::open(&mut app);
		let start = Instant::now();
		while canvas::focused(&app).is_none_or(|id| canvas::editor(&app, id).is_err()) {
			assert!(start.elapsed() < Duration::from_secs(10), "the canvas opens");
			app.poll();
			app.render();
			std::thread::sleep(Duration::from_millis(5));
		}
		app
	}

	fn call(app: &mut Tern, name: &str, args: Value) -> Answer {
		let call = Call { id: String::from("t"), name: name.to_owned(), args, origin: Origin::User };
		match super::super::tools::run(app, &call) {
			Outcome::Now(answer) => answer,
			Outcome::Wait(_) => panic!("{name} answers at once"),
		}
	}

	fn read(app: &mut Tern) -> Value {
		let answer = call(app, "canvas_read", json!({}));
		assert!(!answer.error, "{}", answer.text);
		serde_json::from_str(&answer.text).unwrap()
	}

	#[test]
	fn edits_by_ref_land_as_one_step_that_undo_takes_back() {
		let mut app = app();
		let answer = call(
			&mut app,
			"canvas_edit",
			json!({"edits": [
				{"op": "add", "type": "rect", "x": 0, "y": 0, "w": 160, "h": 80, "text": "Client", "ref": "a"},
				{"op": "add", "type": "ellipse", "x": 320, "y": 0, "w": 160, "h": 80, "ref": "b", "color": "Blue"},
				{"op": "add", "type": "arrow", "from_shape": "a", "to_shape": "b", "text": "HTTP"},
				{"op": "style", "ids": ["a"], "fill": "pale slate", "width": 4},
			]}),
		);
		assert!(!answer.error, "{}", answer.text);
		let refs = serde_json::from_str::<Value>(&answer.text).unwrap()["refs"].clone();
		let canvas = read(&mut app);
		let shapes = canvas["shapes"].as_array().unwrap();
		assert_eq!(shapes.len(), 3, "{canvas}");
		let by = |id: &Value| shapes.iter().find(|s| s["id"] == *id).unwrap();
		let client = by(&refs["a"]);
		assert_eq!(client["fill"], "pale slate");
		assert_eq!(client["width"], 4.0);
		assert_eq!(client["text"], "Client");
		assert_eq!(by(&refs["b"])["color"], "blue");
		let arrow = shapes.iter().find(|s| s["type"] == "arrow").unwrap();
		assert_eq!(
			(&arrow["from_shape"], &arrow["to_shape"]),
			(&refs["a"], &refs["b"]),
			"attached by ref"
		);
		assert_eq!(canvas["undo"], 1, "one call is one step");
		let undone = call(&mut app, "canvas_history", json!({"operation": "undo"}));
		assert!(undone.text.contains("added rect"), "{}", undone.text);
		let canvas = read(&mut app);
		assert_eq!((canvas["total"].as_u64(), canvas["redo"].as_u64()), (Some(0), Some(1)));
	}

	#[test]
	fn an_end_attaches_to_a_shape_or_sits_at_a_point_never_both() {
		let mut app = app();
		let answer = call(
			&mut app,
			"canvas_edit",
			json!({"edits": [
				{"op": "add", "type": "rect", "x": 0, "y": 0, "w": 100, "h": 50, "ref": "a"},
				{"op": "add", "type": "arrow", "from_shape": "a", "to_point": [300, 25]},
				{"op": "add", "type": "line", "from_point": [0, 100], "to_point": [300, 100]},
			]}),
		);
		assert!(!answer.error, "{}", answer.text);
		let canvas = read(&mut app);
		let shapes = canvas["shapes"].as_array().unwrap();
		let of = |kind: &str| shapes.iter().find(|s| s["type"] == kind).unwrap();
		let arrow = of("arrow");
		assert!(arrow["from_shape"].is_string() && arrow.get("from_point").is_none(), "{arrow}");
		assert_eq!(arrow["to_point"], json!([300.0, 25.0]), "{arrow}");
		assert_eq!(of("line")["from_point"], json!([0.0, 100.0]));
		let both = json!({"op": "add", "type": "arrow", "from_shape": "a", "from_point": [0, 0], "to_point": [9, 9]});
		let answer = call(&mut app, "canvas_edit", json!({"edits": [both]}));
		assert!(answer.error && answer.text.contains("not both"), "{}", answer.text);
	}

	#[test]
	fn a_failing_edit_lands_nothing_and_says_which() {
		let mut app = app();
		let answer = call(
			&mut app,
			"canvas_edit",
			json!({"edits": [
				{"op": "add", "type": "rect", "x": 0, "y": 0, "w": 10, "h": 10},
				{"op": "move", "ids": ["00000000000000ff"], "dx": 5},
			]}),
		);
		assert!(answer.error);
		assert!(answer.text.starts_with("Nothing changed: edit 2 (move)"), "{}", answer.text);
		let canvas = read(&mut app);
		assert_eq!((canvas["total"].as_u64(), canvas["undo"].as_u64()), (Some(0), Some(0)));
	}

	#[test]
	fn a_shot_maps_its_picture_to_the_page() {
		let mut app = app();
		let rect = json!({"op": "add", "type": "rect", "x": 0, "y": 0, "w": 100, "h": 50});
		assert!(!call(&mut app, "canvas_edit", json!({"edits": [rect]})).error);
		let area = json!({"area": {"x": -50, "y": -50, "w": 400, "h": 200}});
		let shot = call(&mut app, "canvas_shot", area);
		assert!(!shot.error, "{}", shot.text);
		let [image] = shot.images.as_slice() else {
			panic!("one picture: {}", shot.text)
		};
		let png = STANDARD.decode(&image.data).unwrap();
		let info = stencil_image::info(&png).unwrap();
		assert_eq!((info.width, info.height), (800, 400), "a small area at 2 px per unit");
		assert!(shot.text.contains("with 1 shape(s) in it"), "{}", shot.text);
	}
}
