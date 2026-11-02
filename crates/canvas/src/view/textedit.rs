//! In-place text editing: a real `<textarea>` laid over
//! [`Editor::editing`](crate::editor::Editor::editing), set in the face,
//! size, weight, alignment and color the renderer draws the text in, with
//! no padding or border, so it wraps exactly where the committed text will.
//! IME, spelling and the text-field keys come with the textarea. Every
//! change goes into the document as it is typed, so the shape's box, bound
//! arrows and other windows follow live; Esc, ⌘⏎, a press outside or
//! losing focus end the edit keeping the text (as tldraw and Freeform do;
//! the edit is closed before the blur its own focus change causes), and
//! undo takes the edit back as one step.

use std::fmt::Write as _;

use glam::DVec2;
use stencil_text::FontSystem;
use stencil_ui::{EventKind, Key, NodeId, Ui};

use super::{CanvasHost, Inner, Measurer, inner_of, settle};
use crate::{
	editor::{Editing, Side},
	model::{Align, Color, Look, VAlign},
	text,
	theme::Theme,
};

/// Wires the textarea's handlers.
pub(super) fn wire<A: CanvasHost>(ui: &mut Ui<A>, area: NodeId, key: u64) {
	ui.on(area, EventKind::Input, move |app: &mut A, _| {
		let Some(inner) = inner_of(app, key) else {
			return;
		};
		retype(app.ui(), &inner);
		settle(app, &inner, false);
	});
	ui.on(area, EventKind::KeyDown, move |app: &mut A, ev| {
		let Some(inner) = inner_of(app, key) else {
			return;
		};
		let commit_key = if cfg!(any(target_os = "macos", target_os = "ios")) {
			ev.mods.primary
		} else {
			ev.mods.secondary
		};
		// A note's keys go on to its neighbours, as in tldraw.
		let side = match ev.key {
			Some(Key::Tab) if !commit_key && !ev.mods.alt => Some(if ev.mods.shift {
				Side::Left
			} else {
				Side::Right
			}),
			Some(Key::Enter) if commit_key => Some(if ev.mods.shift {
				Side::Top
			} else {
				Side::Bottom
			}),
			_ => None,
		};
		if let Some(side) = side
			&& inner.state.borrow().editor.editing_note()
		{
			ev.stop();
			ev.prevent();
			beside(app.ui(), &inner, side);
			settle(app, &inner, true);
			return;
		}
		let ends = match ev.key {
			Some(Key::Escape) => true,
			Some(Key::Enter) => commit_key,
			_ => false,
		};
		ev.stop();
		// Other keys are the field's, never the canvas's.
		if ends {
			ev.prevent();
			commit(app.ui(), &inner);
			settle(app, &inner, true);
		}
	});
	ui.on(area, EventKind::Blur, move |app: &mut A, _| {
		let Some(inner) = inner_of(app, key) else {
			return;
		};
		if inner.state.borrow().edit.is_some() {
			commit(app.ui(), &inner);
			settle(app, &inner, true);
		}
	});
}

/// Ends an open edit with the textarea's text.
pub(super) fn commit<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	let text = ui.input_value(inner.text).to_owned();
	{
		let mut st = inner.state.borrow_mut();
		if st.edit.take().is_none() {
			return;
		}
		st.editor.commit_edit(&text, &mut Measurer(&mut ui.fonts));
	}
	close(ui, inner);
}

/// Ends a note's edit with the textarea's text and edits the note on
/// `side` of it ([`crate::editor::Editor::edit_beside`]); [`sync`] then
/// moves the textarea there.
fn beside<A: 'static>(ui: &mut Ui<A>, inner: &Inner, side: Side) {
	let text = ui.input_value(inner.text).to_owned();
	let mut st = inner.state.borrow_mut();
	if st.edit.is_some() {
		st.editor
			.edit_beside(&text, side, &mut Measurer(&mut ui.fonts));
	}
}

/// Shows the textarea's text in the edited shape as typed.
fn retype<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	let text = ui.input_value(inner.text).to_owned();
	let mut st = inner.state.borrow_mut();
	if st.edit.is_some() {
		st.editor.edit_text(&text, &mut Measurer(&mut ui.fonts));
	}
}

/// Hides the textarea, handing the keys back to the surface when it had
/// them.
fn close<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	if ui.focused() == Some(inner.text) {
		ui.focus(inner.surface);
	}
	ui.set_attr(inner.text, "hidden", true);
	ui.set_input_value(inner.text, "");
}

/// Opens, moves or closes the textarea to match the editor.
pub(super) fn sync<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	let (editing, open) = {
		let st = inner.state.borrow();
		(st.editor.editing().map(|e| (e.id, e.text.clone())), st.edit)
	};
	match (editing, open) {
		(Some((id, text)), open) if open != Some(id) => {
			inner.state.borrow_mut().edit = Some(id);
			ui.set_input_value(inner.text, &text);
			ui.set_attr(inner.text, "hidden", false);
			place(ui, inner);
			ui.focus(inner.text);
			ui.select_input(inner.text);
		},
		(Some(_), _) => place(ui, inner),
		(None, Some(_)) => {
			inner.state.borrow_mut().edit = None;
			close(ui, inner);
		},
		(None, None) => {},
	}
}

/// Lays the textarea over the edited text for its current content.
fn place<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	let value = ui.input_value(inner.text).to_owned();
	let css = {
		let st = inner.state.borrow();
		let Some(editing) = st.editor.editing() else {
			return;
		};
		let camera = st.editor.camera();
		let zoom = f64::from(ui.current_zoom(inner.root)).max(1e-6);
		let laid = laid_out(&mut ui.fonts, editing, &value);
		let size = DVec2::new(laid.width, laid.height);
		style(editing, camera.to_view(editing.corners[0]), camera.zoom, zoom, size, laid.size)
	};
	ui.set_style(inner.text, css);
}

/// `value` laid out as the canvas draws the edited text: a shape label
/// fitted to its box (possibly at a smaller size), else at the style size.
fn laid_out(fonts: &mut FontSystem, editing: &Editing, value: &str) -> text::TextLayout {
	if editing.fit {
		let [c0, c1, _, c3] = editing.corners;
		let (w, h) = ((c1 - c0).length(), (c3 - c0).length());
		text::fit(fonts, value, &editing.style, editing.look, w, h)
	} else {
		text::layout(fonts, value, &editing.style, editing.look, editing.width)
	}
}

/// The textarea's inline style: the text box's top-left at `origin` (view
/// px), turned with the box, scaled by the camera `zoom` over the CSS
/// `css_zoom` of the canvas, `text` the laid-out size of the current text
/// set at font `size`.
fn style(
	editing: &Editing,
	origin: DVec2,
	zoom: f64,
	css_zoom: f64,
	text: DVec2,
	size: f32,
) -> String {
	let [c0, c1, _, c3] = editing.corners;
	let across = c1 - c0;
	let angle = across.y.atan2(across.x);
	let (box_w, box_h) = (across.length(), (c3 - c0).length());
	let s = &editing.style;
	// A wrapped box is its width; an autosized one hugs its text (a pixel
	// of slack so the field never wraps a line the layout keeps whole).
	let width = editing.width.unwrap_or_else(|| text.x.ceil() + 1.0);
	let dx = match (editing.width, s.align) {
		(Some(_), _) | (None, Align::Start) => 0.0,
		(None, Align::Center) => (box_w - width) / 2.0,
		(None, Align::End) => box_w - width,
	};
	let dy = match s.valign {
		VAlign::Top => 0.0,
		VAlign::Middle => (box_h - text.y) / 2.0,
		VAlign::Bottom => box_h - text.y,
	};
	let mut css = String::with_capacity(512);
	let _ = write!(
		css,
		"transform:translate({x}px,{y}px) rotate({angle}rad) scale({scale}) \
		 translate({dx}px,{dy}px);width:{width}px;height:{height}px;font-family:{family};font-size:\
		 {size}px;font-weight:{weight};font-style:{italic};text-decoration:{underline};text-align:\
		 {align};color:{color}",
		x = origin.x / css_zoom,
		y = origin.y / css_zoom,
		scale = zoom / css_zoom,
		height = text.y.ceil(),
		family = family(editing.look),
		size = size,
		weight = if s.bold { 700 } else { 400 },
		italic = if s.italic { "italic" } else { "normal" },
		underline = if s.underline { "underline" } else { "none" },
		align = match s.align {
			Align::Start => "left",
			Align::Center => "center",
			Align::End => "right",
		},
		color = light_dark(s.color),
	);
	css
}

/// The CSS font stack of `look`: its face, then the generic family the
/// renderer falls back to.
fn family(look: Look) -> String {
	let generic = match look {
		Look::Clean => "system-ui",
		Look::Mono => "monospace",
		Look::Sketch => "cursive",
	};
	format!("\"{}\",{generic}", text::family(look))
}

/// `color` as strokes and text paint it, in both themes.
pub(super) fn light_dark(color: Color) -> String {
	let hex = |dark: bool| {
		let [r, g, b, a] = Theme::new(dark).ink(color).to_rgba8().0;
		if a == 255 {
			format!("#{r:02x}{g:02x}{b:02x}")
		} else {
			format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
		}
	};
	format!("light-dark({},{})", hex(false), hex(true))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::{Id, Swatch, TextStyle};

	fn editing(corners: [DVec2; 4], width: Option<f64>, style: TextStyle) -> Editing {
		Editing {
			id: Id(1),
			text: String::new(),
			style,
			look: Look::Clean,
			corners,
			width,
			fit: false,
			fresh: true,
		}
	}

	#[test]
	fn a_label_edits_at_the_size_it_was_fitted_to() {
		let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../text/tests/fixtures");
		let mut fonts = FontSystem::new();
		fonts
			.add_face("Geist", &dir.join("GeistVariable.ttf"), (100.0, 900.0), false)
			.expect("font parses");
		let big = TextStyle { size: 40.0, ..TextStyle::default() };
		let words = "a label far too long for its little box";
		let e = Editing {
			text: words.into(),
			fit: true,
			..editing(rect(0.0, 0.0, 120.0, 60.0), Some(120.0), big)
		};
		let laid = laid_out(&mut fonts, &e, words);
		let drawn = text::fit(&mut fonts, words, &big, Look::Clean, 120.0, 60.0);
		assert!(laid.size < 40.0, "the label shrank");
		assert_eq!((laid.size, laid.height), (drawn.size, drawn.height), "as the canvas draws it");
		let css = style(&e, DVec2::ZERO, 1.0, 1.0, DVec2::new(laid.width, laid.height), laid.size);
		assert!(css.contains(&format!("font-size:{}px", laid.size)), "{css}");
	}

	fn rect(x: f64, y: f64, w: f64, h: f64) -> [DVec2; 4] {
		[DVec2::new(x, y), DVec2::new(x + w, y), DVec2::new(x + w, y + h), DVec2::new(x, y + h)]
	}

	#[test]
	fn a_wrapped_label_takes_its_box_width_and_centers_vertically() {
		let style = TextStyle { size: 20.0, ..TextStyle::default() };
		let e = editing(rect(0.0, 0.0, 200.0, 100.0), Some(200.0), style);
		let css = style_of(&e, DVec2::new(50.0, 60.0), 2.0, 1.0, DVec2::new(150.0, 24.0));
		assert!(css.contains("translate(50px,60px) rotate(0rad) scale(2) translate(0px,38px)"));
		assert!(css.contains("width:200px;height:24px"), "{css}");
		assert!(css.contains("font-size:20px") && css.contains("text-align:center"));
	}

	#[test]
	fn an_autosized_box_hugs_its_text_and_keeps_its_alignment_edge() {
		let style = TextStyle { align: Align::End, valign: VAlign::Top, ..TextStyle::default() };
		let e = editing(rect(0.0, 0.0, 100.0, 22.0), None, style);
		let css = style_of(&e, DVec2::ZERO, 1.0, 1.0, DVec2::new(59.2, 21.6));
		// 59.2 wide rounds up to 60 plus a pixel of slack; the right edge stays.
		assert!(css.contains("translate(39px,0px);width:61px"), "{css}");
	}

	#[test]
	fn rotation_and_css_zoom_carry_over() {
		let turned =
			[DVec2::ZERO, DVec2::new(0.0, 10.0), DVec2::new(-10.0, 10.0), DVec2::new(-10.0, 0.0)];
		let e =
			editing(turned, Some(10.0), TextStyle { valign: VAlign::Top, ..TextStyle::default() });
		let css = style_of(&e, DVec2::new(100.0, 40.0), 1.0, 2.0, DVec2::new(10.0, 10.0));
		let quarter = std::f64::consts::FRAC_PI_2;
		assert!(
			css.contains(&format!("translate(50px,20px) rotate({quarter}rad) scale(0.5)")),
			"{css}"
		);
	}

	#[test]
	fn text_color_follows_both_themes() {
		let ink = light_dark(Color::Swatch(Swatch::INK));
		assert_eq!(ink, "light-dark(#0f172a,#e8e8ea)");
	}

	fn style_of(e: &Editing, origin: DVec2, zoom: f64, css_zoom: f64, text: DVec2) -> String {
		style(e, origin, zoom, css_zoom, text, e.style.size)
	}
}
