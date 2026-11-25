//! Pointer input on the pet (port of `PetView`'s mouse handling): a drag
//! moves the window, pulling upward also stretches the cat, a secondary
//! press opens the context menu. Global key and scroll input arrives as
//! [`stencil_system::SystemEvent::GlobalInput`] (see [`Pet::key_down`],
//! [`Pet::scroll`]).

use stencil_math::{DRect, DVec2, Vec2};
use stencil_ui::{Event, EventKind, PointerButton, Ui};

use super::{Pet, place};
use crate::{
	motion::{StretchChain, layout::CatHitTester},
	state::PetPose,
};

/// A secondary press this soon after a drag ended opens no menu, seconds.
const MENU_AFTER_DRAG: f64 = 0.5;
/// An upward drag stretches once it rises this much more than it moves
/// sideways.
const STRETCH_SLOPE: f64 = 1.25;

/// A primary press on the cat and what it turned into.
#[derive(Clone, Copy, Debug)]
pub struct Drag {
	/// The cursor at the press (screen points).
	start_mouse: DVec2,
	/// The window frame at the press.
	start_frame: DRect,
	/// The cursor moved past the drag threshold: the window follows it.
	dragged:     bool,
	/// The drag pulls the cat up: the mochi lift follows it.
	stretching:  bool,
}

impl Pet {
	/// Subscribes the pet's pointer handlers on `body`.
	pub(super) fn install_input(ui: &mut Ui<Self>) {
		let body = ui.body();
		ui.on(body, EventKind::PointerDown, Self::pointer_down);
		ui.on(body, EventKind::PointerMove, Self::pointer_move);
		ui.on(body, EventKind::PointerUp, Self::pointer_up);
		ui.on(body, EventKind::PointerCancel, Self::pointer_up);
	}

	/// A press: the context menu (secondary), or a drag of the cat.
	fn pointer_down(&mut self, ev: &mut Event) {
		self.stamp_now();
		let at = Vec2::new(ev.x, ev.y).as_dvec2();
		match ev.button {
			PointerButton::Secondary => {
				ev.prevent();
				if self.now - self.last_drag_ended_at >= MENU_AFTER_DRAG {
					self.open_context_menu(ev.x, ev.y);
				}
			},
			PointerButton::Primary => {
				let stretched = self.state.pose == PetPose::StretchEnd;
				if !CatHitTester::is_cat_hit(at, self.cat_rect(), stretched) {
					return;
				}
				ev.prevent();
				self.drag = Some(Drag {
					start_mouse: self.to_screen(at),
					start_frame: self.frame,
					dragged:     false,
					stretching:  false,
				});
			},
			_ => {},
		}
	}

	/// An arriving pointer wakes tracking on this frame, without waiting
	/// for a timer to sample the system cursor. During a window drag use
	/// the screen cursor instead (the window under the pointer is moving).
	fn pointer_move(&mut self, ev: &mut Event) {
		if self.windowed && self.drag.is_some() {
			return;
		}
		let at = self.to_screen(Vec2::new(ev.x, ev.y).as_dvec2());
		self.mouse = at;
		if !self.windowed {
			self.drag_to(at);
		}
	}

	/// The press ends: the lift springs back and a moved window's position
	/// is saved.
	fn pointer_up(&mut self, _ev: &mut Event) {
		self.stamp_now();
		let Some(drag) = self.drag.take() else {
			return;
		};
		if drag.stretching {
			self.stretch_drag(0.0, 0.0, true);
		}
		if drag.dragged {
			self.last_drag_ended_at = self.now;
			if self.windowed {
				let frame = self.pending_frame.unwrap_or(self.frame);
				let stored = place::stored_from_frame(frame, self.primary_height);
				self.edit_settings(|s| s.pet_position = Some(stored));
			}
		}
	}

	/// Follows a window drag to the system cursor.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	pub(super) fn sync_drag(&mut self) {
		if self.drag.is_some() {
			self.drag_to(self.mouse);
		}
	}

	/// The cursor is at `mouse` (screen points) during a press: past the
	/// threshold the window follows it in every direction, and pulling
	/// upward more than sideways also drives the stretch chain.
	fn drag_to(&mut self, mouse: DVec2) {
		let Some(mut drag) = self.drag else {
			return;
		};
		let d = mouse - drag.start_mouse;
		let up = -d.y;
		let threshold = StretchChain::DRAG_START_THRESHOLD;
		if !drag.dragged && d.x.abs() <= threshold && d.y.abs() <= threshold {
			return;
		}
		drag.dragged = true;
		self.request_frame(drag.start_frame + d);
		if !drag.stretching && up > threshold && up > d.x.abs() * STRETCH_SLOPE {
			drag.stretching = true;
		}
		self.drag = Some(drag);
		if drag.stretching {
			self.stretch_drag(up, d.x, false);
		}
	}

	/// Whether a press on the cat is in progress.
	pub const fn dragging(&self) -> bool {
		self.drag.is_some()
	}
}
