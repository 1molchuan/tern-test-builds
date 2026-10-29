//! What a paste or a drop puts on a canvas, read from the host's pasteboard
//! in one order for every host:
//!
//! 1. the canvas's own clip ([`CLIP_TYPE`], or the HTML flavor carrying it
//!    where pasteboards hold no custom types: the web),
//! 2. a Freeform copy (only when it carries Freeform's own types: every app's
//!    image copy has the PNG/TIFF renders the importer also reads),
//! 3. image files (a Finder copy also carries the file's icon as a picture,
//!    which must not win),
//! 4. an image flavor as encoded (keeping its density and compression), else
//!    the host's decoded bitmap,
//! 5. text: SVG markup as a picture, anything else (HTML without plain text
//!    stripped to it) as a text box.

use std::{path::PathBuf, sync::Arc};

use stencil_color::Rgba8;

use crate::{
	editor::{CLIP_TYPE, Clip, Paste, Picture},
	freeform,
	model::Ids,
};

/// Image flavors read as encoded, preferred first: Apple UTIs, MIME
/// types (Linux, the web) and Windows' registered formats.
const IMAGE_TYPES: &[&str] = &[
	"public.png",
	"image/png",
	"PNG",
	"public.jpeg",
	"image/jpeg",
	"JFIF",
	"com.compuserve.gif",
	"image/gif",
	"GIF",
	"org.webmproject.webp",
	"image/webp",
	"public.svg-image",
	"image/svg+xml",
	"public.tiff",
	"image/tiff",
];

/// The standard flavors of a pasteboard ([`Pasteboard::standard`]).
#[derive(Clone, Debug, Default)]
pub struct Standard {
	/// Plain text.
	pub text:   Option<String>,
	/// HTML markup.
	pub html:   Option<String>,
	/// File paths.
	pub files:  Vec<PathBuf>,
	/// A decoded bitmap: width, height, pixels per point and straight-alpha
	/// pixels, row-major from the top-left.
	pub bitmap: Option<(u32, u32, f64, Arc<[Rgba8]>)>,
}

/// A pasteboard as a canvas reads it; hosts implement it over their
/// clipboard (`stencil_window::Clipboard`).
pub trait Pasteboard {
	/// The type names present, in pasteboard order.
	fn types(&self) -> Vec<String>;
	/// The raw bytes of each of `types` present (the first of each).
	fn flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)>;
	/// The standard flavors; read at most once per paste (decoding the
	/// bitmap can be slow).
	fn standard(&self) -> Standard;
}

/// What pasting `board` puts on a canvas (see the module docs); `None`
/// when it holds nothing a canvas shows.
pub fn read(board: &dyn Pasteboard) -> Option<Paste> {
	let types = board.types();
	let has = |kind: &str| types.iter().any(|t| t == kind);
	if has(CLIP_TYPE)
		&& let Some((_, bytes)) = board.flavors(&[CLIP_TYPE]).into_iter().next()
	{
		return Some(Paste::Clip(bytes));
	}
	if types.iter().any(|t| freeform::native(t)) {
		let wanted: Vec<&str> = types
			.iter()
			.map(String::as_str)
			.filter(|t| freeform::wanted(t))
			.collect();
		// The importer's ids only need to be distinct: a paste mints its own.
		if let Some(import) = freeform::import(board.flavors(&wanted), &mut Ids::new(1)) {
			return Some(Paste::Shapes(import));
		}
	}
	let standard = board.standard();
	if let Some(bytes) = standard.html.as_deref().and_then(Clip::from_html) {
		return Some(Paste::Clip(bytes));
	}
	let pictures = files(&standard.files);
	if !pictures.is_empty() {
		return Some(Paste::Pictures(pictures));
	}
	let raw: Vec<&str> = IMAGE_TYPES.iter().copied().filter(|t| has(t)).collect();
	let mut flavored = if raw.is_empty() {
		Vec::new()
	} else {
		board.flavors(&raw)
	};
	flavored.sort_by_key(|(kind, _)| raw.iter().position(|t| t == kind));
	let picture = flavored
		.into_iter()
		.find_map(|(_, bytes)| Picture::decode(bytes))
		.or_else(|| {
			let (width, height, scale, pixels) = standard.bitmap.as_ref()?;
			Picture::bitmap(*width, *height, *scale, pixels)
		});
	if let Some(picture) = picture {
		return Some(Paste::Pictures(vec![picture]));
	}
	let text = standard
		.text
		.filter(|t| !t.trim().is_empty())
		.or_else(|| standard.html.as_deref().map(strip_html))
		.filter(|t| !t.trim().is_empty())?;
	Some(text_or_svg(text))
}

/// What a system drag drops: its image files and blobs laid out together,
/// else its text, else its links (one per line).
pub fn dropped(data: stencil_ui::DragData) -> Option<Paste> {
	let mut pictures = files(&data.files);
	pictures.extend(
		data
			.blobs
			.into_iter()
			.filter_map(|blob| Picture::decode(blob.bytes.to_vec())),
	);
	if !pictures.is_empty() {
		return Some(Paste::Pictures(pictures));
	}
	if let Some(text) = data.text.filter(|t| !t.trim().is_empty()) {
		return Some(text_or_svg(text));
	}
	(!data.urls.is_empty()).then(|| Paste::Text(data.urls.join("\n")))
}

/// The image files among `paths`, read from disk.
fn files(paths: &[PathBuf]) -> Vec<Picture> {
	paths
		.iter()
		.filter_map(|path| {
			std::fs::read(path)
				.inspect_err(|e| tracing::debug!(path = %path.display(), %e, "file unread"))
				.ok()
		})
		.filter_map(Picture::decode)
		.collect()
}

/// SVG markup as a picture, other text as a text box.
fn text_or_svg(text: String) -> Paste {
	match Picture::svg(&text) {
		Some(picture) => Paste::Pictures(vec![picture]),
		None => Paste::Text(text),
	}
}

/// The text HTML markup shows: tags dropped (block ends and `<br>` as line
/// breaks), the common entities decoded, `<script>`/`<style>` bodies and
/// comments skipped.
fn strip_html(html: &str) -> String {
	let mut out = String::with_capacity(html.len());
	let mut rest = html;
	while let Some(open) = rest.find('<') {
		out.push_str(&rest[..open]);
		rest = &rest[open..];
		if let Some(after) = rest.strip_prefix("<!--") {
			rest = after.find("-->").map_or_default(|end| &after[end + 3..]);
			continue;
		}
		let Some(close) = rest.find('>') else {
			rest = "";
			break;
		};
		let tag = rest[1..close].trim_start_matches('/').to_ascii_lowercase();
		let name = tag
			.split(|c: char| c.is_whitespace() || c == '/')
			.next()
			.unwrap_or("");
		rest = &rest[close + 1..];
		if matches!(name, "script" | "style") && !rest.is_empty() {
			let end = format!("</{name}");
			rest = rest
				.to_ascii_lowercase()
				.find(&end)
				.map_or_default(|at| &rest[at..]);
			continue;
		}
		if matches!(name, "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
			&& !out.ends_with('\n')
			&& !out.is_empty()
		{
			out.push('\n');
		}
	}
	out.push_str(rest);
	out.replace("&nbsp;", " ")
		.replace("&lt;", "<")
		.replace("&gt;", ">")
		.replace("&quot;", "\"")
		.replace("&#39;", "'")
		.replace("&amp;", "&")
		.trim()
		.to_owned()
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A pasteboard of raw flavors and standard ones.
	#[derive(Default)]
	struct Board {
		custom:   Vec<(String, Vec<u8>)>,
		standard: Standard,
	}

	impl Pasteboard for Board {
		fn types(&self) -> Vec<String> {
			self.custom.iter().map(|(t, _)| t.clone()).collect()
		}

		fn flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)> {
			self
				.custom
				.iter()
				.filter(|(t, _)| types.contains(&t.as_str()))
				.cloned()
				.collect()
		}

		fn standard(&self) -> Standard {
			self.standard.clone()
		}
	}

	fn png(width: u32, height: u32) -> Vec<u8> {
		let mut bytes = Vec::new();
		let pixels = vec![Rgba8::new(10, 20, 30, 255); (width * height) as usize];
		stencil_image::encode_png(width, height, &pixels, &mut bytes).expect("encodes");
		bytes
	}

	fn pictures(paste: Option<Paste>) -> Vec<Picture> {
		match paste {
			Some(Paste::Pictures(p)) => p,
			other => panic!("not pictures: {other:?}"),
		}
	}

	#[test]
	fn the_canvas_clip_wins_over_its_picture_and_text() {
		let board = Board {
			custom:   vec![
				("public.png".into(), png(2, 2)),
				(CLIP_TYPE.into(), b"{\"shapes\":[]}".to_vec()),
			],
			standard: Standard { text: Some("hi".into()), ..Standard::default() },
		};
		assert!(matches!(read(&board), Some(Paste::Clip(b)) if b.starts_with(b"{")));
	}

	#[test]
	fn a_clip_in_html_pastes_as_shapes_where_custom_flavors_are_lost() {
		let clip = Clip {
			data:   b"{\"shapes\":[]}".to_vec(),
			text:   Some("a < b & c\nnext".into()),
			bounds: crate::geom::Rect::new(0.0, 0.0, 1.0, 1.0),
			ids:    Vec::new(),
		};
		// Browsers wrap what they put on the pasteboard.
		let html = format!("<meta charset='utf-8'><html><body>{}</body></html>", clip.html());
		let board = Board {
			standard: Standard {
				text: Some("a < b & c".into()),
				html: Some(html.clone()),
				bitmap: Some((1, 1, 1.0, Arc::from([Rgba8::new(0, 0, 0, 255)]))),
				..Standard::default()
			},
			..Board::default()
		};
		assert!(matches!(read(&board), Some(Paste::Clip(b)) if b == clip.data));
		assert_eq!(strip_html(&html), "a < b & c\nnext", "other apps get the text");
	}

	#[test]
	fn image_files_win_over_the_icon_a_finder_copy_carries() {
		let dir = std::env::temp_dir().join(format!("canvas-paste-{}", std::process::id()));
		std::fs::create_dir_all(&dir).expect("temp dir");
		let (a, b, notes) = (dir.join("a.png"), dir.join("b.png"), dir.join("notes.txt"));
		std::fs::write(&a, png(30, 20)).expect("write");
		std::fs::write(&b, png(10, 10)).expect("write");
		std::fs::write(&notes, "not a picture").expect("write");
		let board = Board {
			custom:   vec![("public.tiff".into(), png(64, 64))],
			standard: Standard {
				text: Some("a.png".into()),
				files: vec![a, notes, b],
				..Standard::default()
			},
		};
		let got = pictures(read(&board));
		std::fs::remove_dir_all(&dir).ok();
		let sizes: Vec<(u32, u32)> = got.iter().map(|p| (p.width, p.height)).collect();
		assert_eq!(sizes, [(30, 20), (10, 10)], "the files, not the icon nor the text file");
	}

	#[test]
	fn an_image_flavor_keeps_its_bytes_before_the_decoded_bitmap() {
		let bytes = png(8, 4);
		let board = Board {
			custom:   vec![("public.png".into(), bytes.clone())],
			standard: Standard {
				bitmap: Some((1, 1, 1.0, Arc::from([Rgba8::new(0, 0, 0, 255)]))),
				..Standard::default()
			},
		};
		assert_eq!(pictures(read(&board))[0].bytes, bytes, "a PNG-only copy is a picture");
		// The web hands a decoded bitmap at its own density.
		let board = Board {
			standard: Standard {
				bitmap: Some((4, 2, 2.0, Arc::from(vec![Rgba8::new(0, 0, 0, 255); 8]))),
				..Standard::default()
			},
			..Board::default()
		};
		let got = pictures(read(&board));
		assert_eq!(got[0].size, glam::DVec2::new(2.0, 1.0));
	}

	#[test]
	fn text_pastes_as_text_svg_markup_as_a_picture_and_bare_html_as_its_text() {
		let text = |t: &str| Board {
			standard: Standard { text: Some(t.into()), ..Standard::default() },
			..Board::default()
		};
		assert!(
			matches!(read(&text("https://tldraw.dev")), Some(Paste::Text(t)) if t == "https://tldraw.dev")
		);
		let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="10"><rect width="30" height="10"/></svg>"#;
		let got = pictures(read(&text(svg)));
		assert_eq!((got[0].size, got[0].mime.as_str()), (glam::DVec2::new(30.0, 10.0), "image/png"));
		let html = Board {
			standard: Standard {
				html: Some("<p>One</p><p>Two &amp; <b>three</b></p><script>x()</script>".into()),
				..Standard::default()
			},
			..Board::default()
		};
		assert!(matches!(read(&html), Some(Paste::Text(t)) if t == "One\nTwo & three"));
		assert!(read(&text("  \n")).is_none());
	}

	#[test]
	fn a_drop_lays_out_its_pictures_else_its_text_else_its_links() {
		let blob = |name: &str, bytes: Vec<u8>| stencil_ui::input::Blob {
			name:  name.into(),
			mime:  String::new(),
			bytes: bytes.into(),
		};
		let data = stencil_ui::DragData {
			blobs: vec![
				blob("a.png", png(3, 3)),
				blob("b.txt", b"text".to_vec()),
				blob("c.png", png(5, 5)),
			],
			text: Some("caption".into()),
			..stencil_ui::DragData::default()
		};
		assert_eq!(pictures(dropped(data)).len(), 2);
		let links = stencil_ui::DragData {
			urls: vec!["https://a.example".into(), "https://b.example".into()],
			..stencil_ui::DragData::default()
		};
		assert!(
			matches!(dropped(links), Some(Paste::Text(t)) if t == "https://a.example\nhttps://b.example")
		);
	}
}
