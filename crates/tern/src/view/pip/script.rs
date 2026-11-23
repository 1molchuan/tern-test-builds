//! The `pip` world command ([`Script`]) for scenarios and automation.

use super::*;

/// A `pip` world command (scenarios and automation). A command that takes
/// an optional [`Nth`] acts on that `PiP`; without one, on the focused
/// `PiP`, else the newest.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Pops the focused split pane out into a `PiP`, at the corner when one
	/// is given.
	#[op("pip float [{corner}]")]
	Float(Option<Corner>),
	/// Opens a browser `PiP` over the focused block, at the corner and on
	/// the address when given.
	#[op("pip new [{corner}] {address...}")]
	New(Option<Corner>, String),
	/// Moves a `PiP` to a corner of its owner.
	#[op("pip corner [{nth}] {corner}")]
	Corner(Option<Nth>, Corner),
	/// Flings a `PiP` from rest at a velocity (px/s).
	///
	/// It lifts as a press on its center would, then lets go at once.
	#[op("pip fling [{nth}] {vx} {vy}")]
	Fling(Option<Nth>, i32, i32),
	/// Lifts a `PiP` and drags it by an offset (px), still held.
	///
	/// The pointer moves in `steps` even steps (8 by default) a frame apart,
	/// so `pip release` has samples to read a velocity off.
	#[op("pip drag [{nth}] {dx} {dy} [steps {steps}]")]
	Drag(Option<Nth>, i32, i32, Option<NonZero<u32>>),
	/// Lets the held `PiP` go at the velocity its drag's samples say.
	#[op("pip release")]
	Release,
	/// Lets the held `PiP` go at a velocity (px/s).
	#[op("pip release {vx} {vy}")]
	ReleaseAt(i32, i32),
	/// Focuses a `PiP`, as a double-click on it does.
	#[op("pip focus [{nth}]")]
	Focus(Option<Nth>),
	/// Docks the focused `PiP` (else the newest) into the split tree, beside
	/// its owner in the direction when one is given.
	///
	/// Without one it goes back where it came from, else on the side its
	/// corner faces.
	#[op("pip dock [{dir}]")]
	Dock(Option<Dir>),
	/// Stashes a `PiP` against a side of its frame.
	#[op("pip stash [{nth}] {side}")]
	Stash(Option<Nth>, Side),
	/// Brings a stashed `PiP` back to its corner.
	#[op("pip unstash [{nth}]")]
	Unstash(Option<Nth>),
	/// Stashes every `PiP` of the active tab against its side, or brings
	/// them all back.
	#[op("pip stash-all")]
	StashAll,
	/// Toggles the focused `PiP` filling its frame.
	#[op("pip expand")]
	Expand,
	/// Resizes a `PiP` (px).
	#[op("pip resize [{nth}] {w} {h}")]
	Resize(Option<Nth>, u32, u32),
	/// Fans out the deck a `PiP` is in, as a click on the deck does.
	#[op("pip fan [{nth}]")]
	Fan(Option<Nth>),
	/// Shows a `PiP` see-through, as holding ⌥ over it does.
	#[op("pip see [{nth}]")]
	See(Option<Nth>),
	/// Opens a `PiP`'s context menu.
	#[op("pip menu [{nth}]")]
	Menu(Option<Nth>),
}

/// A `PiP` named by its 1-based place in the active tab's list: `#1` is the
/// oldest. Scripts quote it (`pip resize "#1" 300 180`), since a bare `#`
/// starts a comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nth(pub NonZero<usize>);

impl FromStr for Nth {
	type Err = String;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		s.strip_prefix('#')
			.and_then(|n| n.parse().ok())
			.map(Self)
			.ok_or_else(|| String::from("a picture in picture is #1, #2, …"))
	}
}

impl std::fmt::Display for Nth {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "#{}", self.0)
	}
}

impl Arg for Nth {}

/// Settle time after a `pip` command (ms): the landing spring and a bit.
#[cfg(not(target_arch = "wasm32"))]
pub(super) const SCRIPT_MS: f64 = 650.0;

impl Script {
	/// The `PiP` a command names: `#n` in the active tab's list, else the
	/// focused `PiP`, else the newest.
	#[cfg(not(target_arch = "wasm32"))]
	fn pick(app: &Tern, nth: Option<Nth>) -> Option<u64> {
		let tab = app.session.tab()?;
		match nth {
			Some(Nth(n)) => tab.pips.get(n.get() - 1).map(|p| p.pane),
			None => tab
				.pip(tab.focus)
				.or_else(|| tab.pips.iter().max_by_key(|p| p.raised))
				.map(|p| p.pane),
		}
	}

	/// Runs it.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(
		&self,
		app: &mut Tern,
	) -> Result<stencil_harness::Settle<Tern>, stencil_harness::CommandError> {
		use stencil_harness::{CommandError, Settle};
		let missing = || CommandError::Failed(String::from("no picture in picture to act on"));
		app.render();
		match self {
			Self::Float(corner) => {
				let id = app.session.focus_id().ok_or_else(missing)?;
				if !app.session.float(id, None, *corner) {
					return Err(CommandError::Failed(String::from(
						"the focused block cannot float (it needs a second block)",
					)));
				}
				app.render();
			},
			Self::New(corner, url) => {
				let url = crate::view::browser::POLICY.target(url).unwrap_or_default();
				let id = app.session.new_browser_pip(&url).ok_or_else(missing)?;
				if let Some(c) = corner
					&& let Some(owner) = app.session.pip(id).map(|p| p.owner)
				{
					app.session.place_pip(id, owner, *c);
					app.session.focus(id);
				}
				app.render();
			},
			Self::Corner(nth, corner) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				let owner = app.session.pip(id).map(|p| p.owner).ok_or_else(missing)?;
				app.session.place_pip(id, owner, *corner);
				app.render();
			},
			Self::Fling(nth, vx, vy) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				grab(app, id)?;
				let (vx, vy) = (f64::from(*vx), f64::from(*vy));
				let d = app.pip.drag.take().ok_or_else(missing)?;
				let at = d.base;
				let local = (at.x + at.w / 2.0, at.y + at.h / 2.0);
				let target = decide(app, &d, at, (vx, vy), local);
				app.ui.remove_class(d.root, "pip-dragging");
				app.ui.toggle_class(app.pip.guides, "on", false);
				commit(app, id, target, at, (vx, vy));
			},
			Self::Drag(nth, dx, dy, steps) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				grab(app, id)?;
				let (sx, sy) = app.pip.drag.as_ref().map(|d| d.start).ok_or_else(missing)?;
				let step_ms = 1000.0 / HZ;
				let steps = steps.map_or(8, NonZero::get);
				for i in 1..=steps {
					#[expect(clippy::cast_precision_loss, reason = "few steps")]
					let f = i as f32 / steps as f32;
					#[expect(clippy::cast_precision_loss, reason = "px")]
					let (x, y) = (sx + *dx as f32 * f, sy + *dy as f32 * f);
					let t = app.ui.now + f64::from(i) * step_ms;
					if let Some(d) = app.pip.drag.as_mut() {
						d.tracker.add(t, f64::from(x), f64::from(y));
					}
					follow(app, x, y, false);
				}
				return Ok(Settle::After(50.0));
			},
			Self::Release | Self::ReleaseAt(..) => {
				let d = app.pip.drag.take().ok_or_else(|| {
					CommandError::Failed(String::from("no picture in picture is held"))
				})?;
				let id = d.pane;
				let v = match *self {
					Self::ReleaseAt(x, y) => (f64::from(x), f64::from(y)),
					_ => d.tracker.velocity(app.ui.now),
				};
				#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
				let at = gfx::Rect::new(
					d.base.x + d.offset.0 as f32,
					d.base.y + d.offset.1 as f32,
					d.base.w,
					d.base.h,
				);
				let local = (at.x + at.w / 2.0, at.y + at.h / 2.0);
				let target = decide(app, &d, at, v, local);
				app.ui.remove_class(d.root, "pip-dragging");
				app.ui.remove_class(d.root, "pip-armed");
				app.ui.toggle_class(app.pip.guides, "on", false);
				crate::view::panedrag::show_zone(app, None);
				commit(app, id, target, at, v);
			},
			Self::Focus(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				app.session.focus(id);
				app.render();
			},
			Self::Dock(dir) => {
				if !focused(app) {
					let id = Self::pick(app, None).ok_or_else(missing)?;
					app.session.focus(id);
				}
				dock_focused(app, *dir);
			},
			Self::Stash(nth, side) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				app.session.stash_pip(id, Some(*side));
				app.render();
			},
			Self::Unstash(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				unstash(app, id);
			},
			Self::StashAll => stash_all(app),
			Self::Expand => toggle_expand(app),
			Self::Resize(nth, w, h) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				let focused = mode_of(app, id) != Mode::Glance;
				#[expect(clippy::cast_precision_loss, reason = "px")]
				app.session.resize_pip(id, (*w as f32, *h as f32), focused);
				app.render();
			},
			Self::Fan(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				let p = app.session.pip(id).cloned().ok_or_else(missing)?;
				// As a click on the deck: the pointer is over it, so it stays
				// fanned.
				hover(app, Some(id));
				fan(app, p.owner, p.corner);
			},
			Self::See(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				app.pip.hover = Some(id);
				option(app, true);
			},
			Self::Menu(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				let r = app
					.stage
					.pane_root(id)
					.map(|n| app.ui.rect(n))
					.ok_or_else(missing)?;
				pip_menu(app, id, None, r.x + r.w / 2.0, r.y + 12.0);
			},
		}
		Ok(Settle::After(SCRIPT_MS))
	}
}

/// Lifts `PiP` `id` as a press on its center would (scripts).
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn grab(app: &mut Tern, id: u64) -> Result<(), stencil_harness::CommandError> {
	let fail = || {
		stencil_harness::CommandError::Failed(String::from("that picture in picture is not shown"))
	};
	let root = app.stage.pane_root(id).ok_or_else(fail)?;
	let base = app
		.pip
		.laid
		.iter()
		.find(|p| p.pane == id)
		.map(|p| p.bx)
		.ok_or_else(fail)?;
	let caught = catch(app, id);
	let grabbed = caught.map_or_default(|(x, _)| (x[0], x[1]));
	let o = app.ui.rect(app.stage.root());
	let start = (o.x + base.x + base.w / 2.0, o.y + base.y + base.h / 2.0);
	let mut tracker = VelocityTracker::default();
	tracker.add(app.ui.now, f64::from(start.0), f64::from(start.1));
	app.pip.drag = Some(Drag {
		pane: id,
		root,
		start,
		origin: (o.x, o.y),
		base,
		grabbed,
		offset: grabbed,
		lifted: true,
		tracker,
		under: None,
		band: None,
		armed: None,
		mode: mode_of(app, id),
		tilt: (0.0, 0.0),
		transform: Vec::new(),
	});
	app.ui.add_class(root, "pip-lift");
	lifted(app, root);
	Ok(())
}
