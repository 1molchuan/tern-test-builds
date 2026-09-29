//! Screenshot (palette): the window framed on a white margin, copied and
//! saved.
//!
//! The window renders offscreen ([`stencil_ui::screenshot`]) with rounded
//! corners and a soft shadow; the PNG goes to the clipboard and the Desktop
//! (headless sessions only copy it).

use std::path::PathBuf;

use stencil_platform::{ClipboardData, Image};
use stencil_ui::{Framing, color::Rgba, gfx};

use super::Tern;

/// White margin, macOS-like window corners, a soft drop shadow.
const FRAMING: Framing = Framing {
	background: Rgba::WHITE,
	padding:    48.0,
	radius:     12.0,
	shadow:     Some(gfx::Shadow {
		offset: [0.0, 16.0],
		blur:   48.0,
		spread: 0.0,
		color:  Rgba::new(0.0, 0.0, 0.0, 0.28),
		inset:  false,
	}),
};

/// Takes the screenshot at the next paint, then copies and saves it.
pub fn take(app: &mut Tern) {
	app.ui.screenshot(FRAMING, taken);
}

/// Saves `image` (not headless), copies it to the clipboard and says where.
fn taken(app: &mut Tern, image: gfx::Image) {
	let saved = (!app.session.ephemeral()).then(|| {
		let path = folder().join(file_name());
		image.save_png(&path).map(|()| path)
	});
	let clip = Image {
		width:    image.width,
		height:   image.height,
		scale:    f64::from(app.ui.scale),
		pixels:   image.pixels.into(),
		template: false,
	};
	app.system
		.set_clipboard(ClipboardData { image: Some(clip), ..ClipboardData::default() });
	match saved {
		None => stencil_kit::toast(&mut app.ui, "Screenshot copied", ""),
		Some(Ok(path)) => {
			let name = path
				.file_name()
				.unwrap_or_default()
				.to_string_lossy()
				.into_owned();
			stencil_kit::toast(&mut app.ui, "Screenshot copied and saved", &name);
		},
		Some(Err(error)) => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Screenshot copied, but not saved",
			&error.to_string(),
		),
	}
}

/// The Desktop, else the home folder, else the temporary folder.
fn folder() -> PathBuf {
	let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
		.filter(|home| !home.is_empty())
		.map(PathBuf::from);
	let Some(home) = home else {
		return std::env::temp_dir();
	};
	let desktop = home.join("Desktop");
	if desktop.is_dir() { desktop } else { home }
}

/// `Tern 2026-09-29 at 08.15.02.png`, in local time like macOS
/// screenshots.
fn file_name() -> String {
	let now = jiff::Zoned::now();
	format!("Tern {}.png", now.strftime("%Y-%m-%d at %H.%M.%S"))
}
