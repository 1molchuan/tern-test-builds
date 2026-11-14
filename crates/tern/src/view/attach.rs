//! Attaching a picture to a chat's prompt: the phone composer's Attach image
//! ([`stencil_surface::Output::Attach`]).
//!
//! The picture comes from the photo library on iOS and Android (the system's
//! photo picker, [`OpenDialog::photos`]), from a file picker elsewhere, and
//! goes to the pane's program as a pasted image ([`Tern::paste_into`] with
//! the picture alone as a flavor): a program that reads pastes itself (mode
//! 5522, as omp does) attaches it to the prompt, wherever it runs, as it
//! would a screenshot pasted on its own machine. The composer offers it only
//! to such a program ([`super::surface::attaches`]).

use stencil_kit::ToastLevel;
use stencil_system::{DialogResult, FileFilter, OpenDialog};

use super::{Tern, touch::Haptic};

/// The pictures a program reading pastes takes, by the type it reads them
/// as: omp reads PNG, JPEG, GIF and WebP.
const TYPES: [(stencil_image::Format, &str, &[&str]); 4] = [
	(stencil_image::Format::Png, "image/png", &["png"]),
	(stencil_image::Format::Jpeg, "image/jpeg", &["jpg", "jpeg"]),
	(stencil_image::Format::Gif, "image/gif", &["gif"]),
	(stencil_image::Format::Webp, "image/webp", &["webp"]),
];

/// Asks for a picture to attach to pane `pane`'s prompt: the photo library
/// where the device has one, else a file picker for the types programs
/// read ([`TYPES`]).
pub fn attach(app: &mut Tern, pane: u64) {
	let dialog = OpenDialog {
		title: Some(String::from("Attach image")),
		button: Some(String::from("Attach")),
		photos: true,
		filters: vec![FileFilter {
			name:       String::from("Images"),
			extensions: TYPES
				.iter()
				.flat_map(|(_, _, exts)| exts.iter().map(|&e| String::from(e)))
				.collect(),
		}],
		..OpenDialog::default()
	};
	app.system
		.open_dialog_then(dialog, move |app: &mut Tern, result| picked(app, pane, &result));
}

/// The picker's answer: the first picture chosen goes to pane `pane` as a
/// pasted image; one of a type programs don't read says so instead.
fn picked(app: &mut Tern, pane: u64, result: &DialogResult) {
	let DialogResult::Open { files, blobs } = result else {
		return;
	};
	// The picture's name and bytes, or its name and why it couldn't be read.
	let chosen: Result<(String, Vec<u8>), (String, String)> = match (blobs.first(), files.first()) {
		(Some(blob), _) => Ok((blob.name.clone(), blob.bytes.to_vec())),
		#[cfg(not(target_arch = "wasm32"))]
		(None, Some(path)) => {
			let name = path
				.file_name()
				.map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
			std::fs::read(path)
				.map(|bytes| (name.clone(), bytes))
				.map_err(|error| (name, error.to_string()))
		},
		// Canceled.
		_ => return,
	};
	let failed = |app: &mut Tern, name: &str, why: &str| {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&format!("Couldn't attach {name}"),
			why,
		);
		super::touch::haptic(app, Haptic::Error);
	};
	let (name, bytes) = match chosen {
		Ok(chosen) => chosen,
		Err((name, why)) => return failed(app, &name, &why),
	};
	let Some(mime) = mime_of(&bytes) else {
		return failed(app, &name, "Only PNG, JPEG, GIF and WebP pictures can be attached");
	};
	tracing::debug!(pane, mime, bytes = bytes.len(), "picture attached");
	app.paste_into(pane, "", vec![(String::from(mime), bytes)]);
	super::touch::haptic(app, Haptic::Success);
}

/// The type a program reads `bytes` as ([`TYPES`]), by its contents; `None`
/// for any other picture or file.
fn mime_of(bytes: &[u8]) -> Option<&'static str> {
	let format = stencil_image::Format::sniff(bytes)?;
	TYPES
		.iter()
		.find(|(f, ..)| *f == format)
		.map(|&(_, mime, _)| mime)
}

#[cfg(test)]
mod tests {
	use super::mime_of;

	#[test]
	fn pictures_go_by_their_contents_and_others_are_refused() {
		let mut png = Vec::new();
		stencil_image::encode_png(1, 1, &[stencil_color::Rgba8::new(1, 2, 3, 255)], &mut png)
			.expect("a PNG");
		assert_eq!(mime_of(&png), Some("image/png"));
		assert_eq!(mime_of(&[0xff, 0xd8, 0xff, 0xe0, 0, 0x10]), Some("image/jpeg"));
		assert_eq!(mime_of(b"GIF89a\x01\x00\x01\x00"), Some("image/gif"));
		assert_eq!(mime_of(b"BM\x3a\0\0\0\0\0\0\0\x36\0\0\0"), None, "a BMP isn't read");
		assert_eq!(mime_of(b"not a picture"), None);
	}
}
