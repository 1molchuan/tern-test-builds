//! Tern's web client as a WebAssembly module: the terminal on a `<canvas>`,
//! rendered with the browser's WebGPU, attached to the session daemon that
//! `tern web serve` fronts (see `stencil_tern::web`).
//!
//! ```js
//! import init, { mount } from "./pkg/stencil_tern_web.js";
//!
//! await init();
//! const tern = await mount(document.querySelector("canvas"), "ws://127.0.0.1:8377/wire?token=…");
//! // …later
//! tern.unmount();
//! ```
//!
//! CSS sizes the canvas; Tern follows its size and the device pixel ratio.
//! `just tern-web` builds the module and its page (`index.html`) into
//! `target/tern-web`, which `tern web serve` serves. Empty on native targets.
#![cfg(target_arch = "wasm32")]

use std::rc::Rc;

use stencil_chrome::Chrome;
use stencil_ui::gfx::Gpu;
use stencil_window::{DocWindow, Extensions};
use wasm_bindgen::prelude::*;

/// A mounted Tern.
#[wasm_bindgen]
pub struct Tern {
	/// The host's hold on the canvas.
	mount: stencil_platform::Mount,
}

#[wasm_bindgen]
impl Tern {
	/// Stops Tern and detaches it from the canvas (the JS object is
	/// consumed); the daemon keeps every program running.
	pub fn unmount(self) {
		self.mount.unmount();
	}
}

/// Opens WebGPU, attaches to the daemon at `url` (`ws[s]://…/wire?token=…`)
/// and mounts Tern on `canvas` over the sessions it keeps.
///
/// # Errors
/// The browser offers no WebGPU adapter or device, or the daemon cannot be
/// reached or refuses the tab (the message says which).
#[wasm_bindgen]
#[expect(clippy::future_not_send, reason = "WebGPU handles are JS objects of the page's thread")]
pub async fn mount(canvas: web_sys::HtmlCanvasElement, url: String) -> Result<Tern, JsError> {
	console_error_panic_hook::set_once();
	stencil_trace::init(stencil_tern::trace(stencil_trace::Config::new("Tern", "tern-web")));
	// The web build has no `App` (`#[app]` is native-only): it sets the
	// app's identity itself, as the native command line does.
	stencil_platform::set_app_identity(stencil_platform::AppIdentity {
		id:     String::from("so.stencil.tern"),
		name:   String::from("Tern"),
		icon:   None,
		bundle: stencil_platform::BundleConfig::DEFAULT,
	});
	let gpu = Gpu::open()
		.await
		.map_err(|err| JsError::new(&err.to_string()))?;
	let app = stencil_tern::web::boot(&url)
		.await
		.map_err(|err| JsError::new(&err))?;
	let options = stencil_tern::view::window::options();
	// The web build has no `App` (`#[app]` is native-only): it registers the
	// app's extensions itself.
	let extensions = Extensions::default()
		.with(Chrome::default())
		.with(stencil_system::Integration::default())
		.with(stencil_spelling::Spelling::default())
		.with(stencil_secrets::Accounts::default());
	let window = DocWindow::new(Rc::new(gpu), app, extensions, &options);
	Ok(Tern { mount: stencil_platform::run(canvas, options, window) })
}
