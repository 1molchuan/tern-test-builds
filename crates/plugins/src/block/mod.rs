//! Plugin blocks: Lua programs (`tern.block.define`) and native [`canvas`]
//! panes.
//!
//! A block speaks the Tern Surface Protocol like any program
//! (`docs/src/protocol/`): at start it sends the hello query (listing the
//! features its type opts into, `edit` and `undo` for native editing),
//! `p` with role `plugin.<plugin>.<block>`; every handler is followed by a
//! frame of the view's changes ([`tern_sdk::reconcile`]) and an OSC 2 title
//! when it changed; it ends with `x` and an exit status. Its input arrives
//! through [`input::LuaLink`] as keys and events. Native canvases use
//! [`canvas::CanvasLink`] and persist validated pane-input updates without a
//! worker.

pub mod canvas;
pub mod input;

use serde_json::json;
use stencil_encoding::base64::{Engine as _, STANDARD};

/// The block's surface id.
pub(crate) const SURFACE: &str = "p";

/// Hello features a block type may opt into (`def.features`): native editing
/// sends its editors `edit` events, and ⌃Z/⌘Z as `undo`.
pub(crate) const FEATURES: [&str; 2] = ["edit", "undo"];

/// Faces a block type's surface may open in (`def.font`, the `o` `font`):
/// `sans` sets people's text in the UI face, machine strings stay mono.
pub(crate) const FONTS: [&str; 2] = ["mono", "sans"];

/// Largest message body before chunking (the protocol's default `apc`).
const APC_LIMIT: usize = 65_536;

/// Appends `ESC _ tsp;<verb><params>[;c=<id>[;m=1]];<body> ESC \`, split into
/// chunks of the same verb past [`APC_LIMIT`] where the terminal reads each
/// back whole ([`stencil_term::tsp_chunks`]; `params` is `;k=v…` or empty).
fn message(out: &mut Vec<u8>, verb: &str, params: &str, chunk_id: &str, body: &[u8]) {
	let mut push = |chunk: Option<bool>, body: &[u8]| {
		out.extend_from_slice(b"\x1b_tsp;");
		out.extend_from_slice(verb.as_bytes());
		out.extend_from_slice(params.as_bytes());
		if let Some(more) = chunk {
			out.extend_from_slice(b";c=");
			out.extend_from_slice(chunk_id.as_bytes());
			if more {
				out.extend_from_slice(b";m=1");
			}
		}
		out.push(b';');
		out.extend_from_slice(body);
		out.extend_from_slice(b"\x1b\\");
	};
	if body.len() <= APC_LIMIT {
		push(None, body);
		return;
	}
	let parts: Vec<&[u8]> = stencil_term::tsp_chunks(body, APC_LIMIT).collect();
	for (i, part) in parts.iter().enumerate() {
		push(Some(i + 1 < parts.len()), part);
	}
}

/// What a block sends when it starts: the hello query naming `plugin` and
/// open of its screen surface (in `font`, of [`FONTS`]; mono when `None`).
pub(crate) fn start(
	plugin: &str,
	block: &str,
	title: &str,
	features: &[&str],
	font: Option<&str>,
) -> Vec<u8> {
	let mut out = Vec::new();
	let hello = json!({"q": "hello", "v": [1], "app": plugin, "features": features});
	message(&mut out, "q", "", "", hello.to_string().as_bytes());
	out.extend_from_slice(b"\x1b[>9u");
	let mut open = json!({
		"id": SURFACE,
		"mode": "screen",
		"title": title,
		"role": format!("plugin.{plugin}.{block}"),
	});
	if let Some(font) = font {
		open["font"] = font.into();
	}
	message(&mut out, "o", "", "", open.to_string().as_bytes());
	out
}

/// Frame `seq` applying typed reconciler ops or a plugin's raw wire ops.
pub(crate) fn frame(out: &mut Vec<u8>, seq: u64, ops: Vec<impl serde::Serialize>) {
	let body = json!({"sf": SURFACE, "s": seq, "ops": ops});
	message(out, "f", "", &format!("f{seq}"), body.to_string().as_bytes());
}

/// Blob `data` of type `mime`; its `id` ([`blob_id`], which Tern computes
/// itself) only names the chunks.
pub(crate) fn blob(out: &mut Vec<u8>, id: &str, mime: &str, data: &[u8]) {
	let b64 = STANDARD.encode(data);
	let params = format!(";mime={}", mime.replace(';', ""));
	message(out, "b", &params, &format!("b{}", &id[..id.len().min(8)]), b64.as_bytes());
}

/// The id of blob `data`: its SHA-256, hex.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn blob_id(data: &[u8]) -> String {
	use sha2::Digest as _;
	stencil_encoding::hex::encode(&sha2::Sha256::digest(data))
}

/// OSC 2 setting the pane title (control characters dropped).
pub(crate) fn title(out: &mut Vec<u8>, title: &str) {
	out.extend_from_slice(b"\x1b]2;");
	out.extend(
		title
			.chars()
			.filter(|c| !c.is_control())
			.collect::<String>()
			.bytes(),
	);
	out.extend_from_slice(b"\x1b\\");
}

/// The block's end: `error` (if any) as plain output, then the close of its
/// surface.
pub(crate) fn close(out: &mut Vec<u8>, error: Option<&str>) {
	if let Some(error) = error {
		out.extend_from_slice(b"\r\n");
		for line in error.lines() {
			out.extend(
				line
					.chars()
					.filter(|c| !c.is_control() || *c == '\t')
					.collect::<String>()
					.bytes(),
			);
			out.extend_from_slice(b"\r\n");
		}
	}
	message(out, "x", "", "", json!({"id": SURFACE, "keep": false}).to_string().as_bytes());
}

/// What `clear` sends: home, erase the screen and the scrollback.
pub(crate) const CLEAR: &[u8] = b"\x1b[H\x1b[2J\x1b[3J";

#[cfg(test)]
mod tests {
	use tern_sdk::wire::Op;

	use super::*;

	#[test]
	fn messages_and_chunks() {
		let start = String::from_utf8(start("hello", "counter", "Counter", &[], None)).unwrap();
		assert!(start.starts_with("\x1b_tsp;q;{"), "{start}");
		assert!(start.contains("\"q\":\"hello\"") && start.contains("\"app\":\"hello\""), "{start}");
		assert!(start.contains("\x1b[>9u\x1b_tsp;o;"), "{start}");
		assert!(start.contains("\"role\":\"plugin.hello.counter\""), "{start}");
		assert!(start.contains("\"mode\":\"screen\""), "{start}");

		let mut out = Vec::new();
		let big = "x".repeat(APC_LIMIT + 10);
		frame(&mut out, 3, vec![Op::Text {
			id:   "main".into(),
			mode: tern_sdk::wire::TextMode::Replace,
			text: big,
		}]);
		let text = String::from_utf8(out).unwrap();
		let parts: Vec<&str> = text.split("\x1b_tsp;").skip(1).collect();
		assert_eq!(parts.len(), 2);
		assert!(parts[0].starts_with("f;c=f3;m=1;{"), "{}", &parts[0][..40]);
		assert!(parts[1].starts_with("f;c=f3;"));

		let mut out = Vec::new();
		blob(&mut out, &blob_id(b"ABC"), "image/png", b"ABC");
		let text = String::from_utf8(out).unwrap();
		assert_eq!(text, "\x1b_tsp;b;mime=image/png;QUJD\x1b\\");

		let mut out = Vec::new();
		close(&mut out, Some("boom\nat line 2"));
		assert_eq!(
			String::from_utf8(out).unwrap(),
			"\r\nboom\r\nat line 2\r\n\x1b_tsp;x;{\"id\":\"p\",\"keep\":false}\x1b\\"
		);
	}

	#[test]
	fn a_frame_cut_before_a_parameter_shaped_segment_reaches_the_document_whole() {
		use stencil_term::{Config, Screen};
		let marker = "abc=def;ghi";
		let add = |text: String| {
			vec![Op::Add {
				parent: SURFACE.into(),
				before: None,
				node:   tern_sdk::wire::WireNode {
					id: "t".into(),
					k:  "text".into(),
					p:  serde_json::Map::from_iter([("text".into(), text.into())]),
					c:  Vec::new(),
				},
			}]
		};
		// Pad the text so a fixed-size cut lands right on the marker.
		let mut out = Vec::new();
		frame(&mut out, 1, add(marker.to_owned()));
		let body = &out[b"\x1b_tsp;f;".len()..];
		let at = body
			.windows(marker.len())
			.position(|w| w == marker.as_bytes())
			.expect("the marker");
		let text = format!("{}{marker}", ".".repeat(APC_LIMIT - at));
		let mut out = start("hello", "counter", "Counter", &[], None);
		frame(&mut out, 1, add(text.clone()));
		let mut screen = Screen::with_config(80, 24, Config { surfaces: true, ..Config::default() });
		screen.feed(&out);
		let surface = screen
			.surfaces()
			.iter()
			.find(|s| s.is_open())
			.expect("open surface");
		assert_eq!(surface.doc().node_text("t"), Some(text.as_str()));
	}
}
