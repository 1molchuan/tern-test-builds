//! What the clipboard and drags carry, whichever display server moves it:
//! the media types the host offers and reads, [`Payload`]s of this
//! process's own data, and the conversions between their bytes and
//! [`ClipboardData`] / [`DragData`] (URI lists, PNG images, text).

use std::{fmt::Write as _, path::PathBuf, sync::Arc};

use crate::{ClipboardData, DragData, Image};

/// Media types of plain text, preferred first (X11's `UTF8_STRING`,
/// `STRING` and `TEXT` targets among them).
pub const TEXT: [&str; 5] =
	["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
/// HTML.
pub const HTML: &str = "text/html";
/// Bitmaps.
pub const PNG: &str = "image/png";
/// Files and links.
pub const URI_LIST: &str = "text/uri-list";
/// Copied files for GNOME's and KDE's file managers.
pub const GNOME_FILES: &str = "x-special/gnome-copied-files";

/// Data this process offers, by media type.
#[derive(Debug, Default)]
pub struct Payload {
	/// Media types and their bytes.
	pub flavors: Vec<(&'static str, Arc<[u8]>)>,
	/// The clipboard contents it was built from.
	pub clip:    ClipboardData,
	/// The drag contents it was built from.
	pub drag:    DragData,
}

impl Payload {
	/// Offers `text` as every text type.
	fn add_text(&mut self, text: &str) {
		let bytes: Arc<[u8]> = Arc::from(text.as_bytes());
		for mime in TEXT {
			self.flavors.push((mime, Arc::clone(&bytes)));
		}
	}

	/// The clipboard flavors of `data`.
	pub fn clipboard(data: &ClipboardData) -> Self {
		let mut payload = Self { clip: data.clone(), ..Self::default() };
		if let Some(text) = &data.text {
			payload.add_text(text);
		}
		if let Some(html) = &data.html {
			payload.flavors.push((HTML, Arc::from(html.as_bytes())));
		}
		if let Some(png) = data.image.as_ref().and_then(encode_png) {
			payload.flavors.push((PNG, Arc::from(png)));
		}
		if !data.files.is_empty() {
			let uris: Vec<String> = data.files.iter().map(|path| file_uri(path)).collect();
			payload
				.flavors
				.push((URI_LIST, Arc::from(format!("{}\r\n", uris.join("\r\n")).as_bytes())));
			payload
				.flavors
				.push((GNOME_FILES, Arc::from(format!("copy\n{}", uris.join("\n")).as_bytes())));
		}
		payload
	}

	/// The flavors of a drag of `data`: files and URLs as a URI list, the
	/// text (else the URLs) as text.
	pub fn drag(data: &DragData) -> Self {
		let mut payload = Self { drag: data.clone(), ..Self::default() };
		let uris: Vec<String> = data
			.files
			.iter()
			.map(|path| file_uri(path))
			.chain(data.urls.iter().cloned())
			.collect();
		if !uris.is_empty() {
			payload
				.flavors
				.push((URI_LIST, Arc::from(format!("{}\r\n", uris.join("\r\n")).as_bytes())));
		}
		match &data.text {
			Some(text) => payload.add_text(text),
			None if !data.urls.is_empty() => payload.add_text(&data.urls.join("\n")),
			None => {},
		}
		payload
	}

	/// The bytes offered as `mime`.
	pub fn bytes(&self, mime: &str) -> Option<Arc<[u8]>> {
		self
			.flavors
			.iter()
			.find(|(m, _)| *m == mime)
			.map(|(_, bytes)| Arc::clone(bytes))
	}
}

/// The first of `wanted` among the media types `offered`.
pub fn first<'a>(
	offered: impl IntoIterator<Item = &'a str> + Clone,
	wanted: &[&'static str],
) -> Option<&'static str> {
	wanted
		.iter()
		.copied()
		.find(|want| offered.clone().into_iter().any(|m| m == *want))
}

/// Clipboard contents from its flavors: `fetch` reads the bytes of a media
/// type the owner offers, `offered` lists them.
pub fn clipboard_of<'a>(
	offered: impl IntoIterator<Item = &'a str> + Clone,
	mut fetch: impl FnMut(&'static str) -> Option<Vec<u8>>,
) -> ClipboardData {
	let mut read = |wanted: &[&'static str]| first(offered.clone(), wanted).and_then(&mut fetch);
	let text = read(&TEXT).map(|b| text_of(&b));
	let html = read(&[HTML]).map(|b| text_of(&b));
	let image = read(&[PNG]).and_then(|png| decode_png(&png));
	let files = read(&[URI_LIST])
		.map(|list| parse_uris(&text_of(&list)).0)
		.unwrap_or_default();
	ClipboardData { text, html, image, files }
}

/// What a drag carries from its flavors: files and URLs from its URI list,
/// text from its text (see [`clipboard_of`] for `offered` and `fetch`).
pub fn drag_of<'a>(
	offered: impl IntoIterator<Item = &'a str> + Clone,
	mut fetch: impl FnMut(&'static str) -> Option<Vec<u8>>,
) -> DragData {
	let mut read = |wanted: &[&'static str]| first(offered.clone(), wanted).and_then(&mut fetch);
	let (files, urls) = read(&[URI_LIST])
		.map(|list| parse_uris(&text_of(&list)))
		.unwrap_or_default();
	let text = read(&TEXT).map(|bytes| text_of(&bytes));
	DragData { files, blobs: Vec::new(), text, urls }
}

/// Text from offered bytes (lossy UTF-8, NUL-trimmed).
pub fn text_of(bytes: &[u8]) -> String {
	String::from_utf8_lossy(bytes)
		.trim_end_matches('\0')
		.to_owned()
}

/// The `file://` URI of `path`, percent-encoded.
fn file_uri(path: &std::path::Path) -> String {
	use std::os::unix::ffi::OsStrExt;
	let mut uri = String::from("file://");
	for &byte in path.as_os_str().as_bytes() {
		if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
			uri.push(char::from(byte));
		} else {
			let _ = write!(uri, "%{byte:02X}");
		}
	}
	uri
}

/// Files (local `file://` URIs, decoded) and other URLs of a
/// `text/uri-list`.
fn parse_uris(list: &str) -> (Vec<PathBuf>, Vec<String>) {
	use std::os::unix::ffi::OsStringExt;
	let (mut files, mut urls) = (Vec::new(), Vec::new());
	for line in list
		.lines()
		.map(str::trim)
		.filter(|l| !l.is_empty() && !l.starts_with('#'))
	{
		let local = line
			.strip_prefix("file://localhost")
			.or_else(|| line.strip_prefix("file://"))
			.filter(|path| path.starts_with('/'));
		match local {
			Some(path) => {
				files.push(PathBuf::from(std::ffi::OsString::from_vec(percent_decode(path))));
			},
			None => urls.push(line.to_owned()),
		}
	}
	(files, urls)
}

/// Decodes `%XX` escapes.
fn percent_decode(text: &str) -> Vec<u8> {
	let bytes = text.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		let hex = |at: usize| bytes.get(at).and_then(|&b| char::from(b).to_digit(16));
		match (bytes[i], hex(i + 1), hex(i + 2)) {
			(b'%', Some(high), Some(low)) => {
				out.push((high * 16 + low) as u8);
				i += 3;
			},
			(byte, ..) => {
				out.push(byte);
				i += 1;
			},
		}
	}
	out
}

/// `image` as an RGBA PNG.
fn encode_png(image: &Image) -> Option<Vec<u8>> {
	let len = image.width as usize * image.height as usize;
	let mut png = Vec::new();
	if let Err(err) =
		stencil_image::encode_png(image.width, image.height, image.pixels.get(..len)?, &mut png)
	{
		tracing::warn!(error = %err, "cannot encode the clipboard image");
		return None;
	}
	Some(png)
}

/// A PNG as an image at scale 1.
fn decode_png(bytes: &[u8]) -> Option<Image> {
	let decoded =
		stencil_image::decode(stencil_image::Format::Png, bytes, stencil_image::Limits::NONE);
	let image = match decoded {
		Ok(image) => image,
		Err(err) => {
			tracing::warn!(error = %err, "cannot decode the clipboard image");
			return None;
		},
	};
	Some(Image {
		width:    image.width,
		height:   image.height,
		scale:    1.0,
		pixels:   Arc::from(image.pixels),
		template: false,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn uri_lists_split_local_files_from_links_and_decode_them() {
		let (files, urls) = parse_uris(
			"# comment\r\nfile:///tmp/a%20b.txt\r\nfile://localhost/etc/hosts\r\nhttps://x.dev/?q=1\r\n",
		);
		assert_eq!(files, [PathBuf::from("/tmp/a b.txt"), PathBuf::from("/etc/hosts")]);
		assert_eq!(urls, ["https://x.dev/?q=1"]);
	}

	#[test]
	fn file_uris_round_trip_through_the_parser() {
		let path = PathBuf::from("/home/me/100% [draft].md");
		let (files, _) = parse_uris(&file_uri(&path));
		assert_eq!(files, [path]);
	}

	#[test]
	fn reading_prefers_the_first_wanted_type_the_owner_offers() {
		let offered = ["STRING", "text/uri-list", "UTF8_STRING"];
		let mut asked = Vec::new();
		let clip = clipboard_of(offered, |mime| {
			asked.push(mime);
			Some(mime.as_bytes().to_vec())
		});
		assert_eq!(clip.text.as_deref(), Some("UTF8_STRING"), "UTF-8 text before Latin-1");
		assert_eq!(asked, ["UTF8_STRING", "text/uri-list"], "only offered types are read");
	}
}
