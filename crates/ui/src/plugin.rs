//! [`Plugin`]: a crate's process-wide registrations (CSS properties and
//! functions, paints, filter passes, capture settlers) and its setup per
//! app document, run in the order an app lists them in
//! `#[app(plugins = [..])]`.

use crate::{HasUi, Ui};

/// A crate that extends the toolkit for the whole process.
///
/// It is implemented on a unit struct (`stencil_effects::Effects`). Apps
/// list plugins in `#[app(plugins = [..])]`: the runtime registers them, in
/// that order, before the app boots (so before any sheet parses), and the app's
/// `App::new_ui` registers then installs them on its document. Both run at
/// startup only.
pub trait Plugin {
	/// Registers the plugin's process-wide parts; later calls do nothing
	/// (implementations guard with a `Once`). Tests that parse sheets
	/// without booting an app call it directly.
	fn register();

	/// Sets the plugin up for app type `A` once its [`Ui`] exists (after
	/// [`Plugin::register`]): what depends on the app type, such as a
	/// markdown embed per app. Nothing by default.
	fn install<A: HasUi>(_ui: &mut Ui<A>) {}
}
