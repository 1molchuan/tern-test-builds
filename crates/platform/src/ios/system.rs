//! System state: the app icon's badge, the accent (tint) color and the
//! display.

use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{CGFloat, CGRect};

use super::{app::StencilViewController, uikit, view::StencilView};
use crate::{Display, Rect64};

/// Shows `text` as the icon badge: its number, 1 for other text, none for
/// `None` or empty text.
pub fn set_badge(text: Option<&str>) {
	let count: isize = match text.map(str::trim) {
		None | Some("") => 0,
		Some(text) => text.parse().unwrap_or(1),
	};
	// SAFETY: `setApplicationIconBadgeNumber:` takes an `NSInteger`.
	let _: () = unsafe { msg_send![&*uikit::application(), setApplicationIconBadgeNumber: count] };
}

/// `view`'s tint color in sRGB.
pub fn accent_color(view: &StencilView) -> Option<stencil_color::Rgba> {
	let (mut r, mut g, mut b, mut a): (CGFloat, CGFloat, CGFloat, CGFloat) = (0.0, 0.0, 0.0, 0.0);
	// SAFETY: `tintColor` returns the view's (inherited) tint;
	// `getRed:green:blue:alpha:` writes four components through valid
	// pointers and returns whether the color converts to RGB.
	let converted: bool = unsafe {
		let tint: Option<Retained<AnyObject>> = msg_send![view, tintColor];
		let Some(tint) = tint else {
			return None;
		};
		msg_send![&*tint, getRed: &mut r, green: &mut g, blue: &mut b, alpha: &mut a]
	};
	converted.then(|| {
		let clamp = |v: CGFloat| v.clamp(0.0, 1.0) as f32;
		stencil_color::Rgba::new(clamp(r), clamp(g), clamp(b), clamp(a))
	})
}

/// The screen the window is on: its bounds, the root view's safe area as
/// the work area, and its scale.
pub fn displays(controller: &StencilViewController) -> Vec<Display> {
	let screen = uikit::main_screen();
	// SAFETY: `bounds` returns a `CGRect`, `scale` a `CGFloat`,
	// `safeAreaInsets` the root view's `UIEdgeInsets`.
	let (bounds, scale, insets): (CGRect, CGFloat, uikit::UIEdgeInsets) = unsafe {
		(msg_send![&*screen, bounds], msg_send![&*screen, scale], msg_send![
			&*controller.root(),
			safeAreaInsets
		])
	};
	let frame =
		Rect64 { x: 0.0, y: 0.0, width: bounds.size.width, height: bounds.size.height };
	let work_area = Rect64 {
		x:      insets.left,
		y:      insets.top,
		width:  (frame.width - insets.left - insets.right).max(0.0),
		height: (frame.height - insets.top - insets.bottom).max(0.0),
	};
	vec![Display { frame: frame.into(), work_area: work_area.into(), scale, primary: true }]
}
