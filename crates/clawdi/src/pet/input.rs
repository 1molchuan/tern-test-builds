//! Pointer input on the pet (port of `PetView`'s mouse handling): a drag
//! moves the window, pulling upward also stretches the cat, a secondary
//! press opens the context menu. Global key and scroll input arrives as
//! [`stencil_window::SystemEvent::GlobalInput`] (see [`Pet::key_down`],
//! [`Pet::scroll`]).

use stencil_platform::{Point, Rect};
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
	start_mouse: Point,
	/// The window frame at the press.
	start_frame: Rect,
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
		let at = Point { x: f64::from(ev.x), y: f64::from(ev.y) };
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

	/// Pointer motion: headless, the pointer is the cursor and drags follow
	/// it (windows read the system cursor in
	/// [`Doc::sync`](stencil_window::Doc::sync)).
	fn pointer_move(&mut self, ev: &mut Event) {
		if self.windowed {
			return;
		}
		let at = self.to_screen(Point { x: f64::from(ev.x), y: f64::from(ev.y) });
		self.mouse = at;
		self.drag_to(at);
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
	fn drag_to(&mut self, mouse: Point) {
		let Some(mut drag) = self.drag else {
			return;
		};
		let dx = mouse.x - drag.start_mouse.x;
		let dy = mouse.y - drag.start_mouse.y;
		let up = -dy;
		let threshold = StretchChain::DRAG_START_THRESHOLD;
		if !drag.dragged && dx.abs() <= threshold && dy.abs() <= threshold {
			return;
		}
		drag.dragged = true;
		self.request_frame(Rect {
			x: drag.start_frame.x + dx,
			y: drag.start_frame.y + dy,
			..drag.start_frame
		});
		if !drag.stretching && up > threshold && up > dx.abs() * STRETCH_SLOPE {
			drag.stretching = true;
		}
		self.drag = Some(drag);
		if drag.stretching {
			self.stretch_drag(up, dx, false);
		}
	}

	/// Whether a press on the cat is in progress.
	pub const fn dragging(&self) -> bool {
		self.drag.is_some()
	}
}
