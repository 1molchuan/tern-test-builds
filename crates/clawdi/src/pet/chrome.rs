//! The pet's text-bearing chrome as DOM elements (port of `PetView`'s
//! speech bubble, thinking dots with the provider badges, and edit-pop
//! pills), placed each frame from the cat's rect.
//! Styled by `styles/clawdi.css`; the painted layers live in
//! [`super::paint`].

use stencil_math::{DRect, DSize};
use stencil_ui::{
	NodeId, Tag, Ui,
	css::{Property as P, TransformFn},
};

use super::{Pet, paint::ease_out_back};
use crate::{
	agents::AgentProvider,
	assets::provider_logo,
	motion::layout::CatHitTester,
	state::{EditPop, PetPose, RenderState, SpeechKind},
};

/// Seconds per thinking-dot cycle.
const DOT_PERIOD: f64 = 1.05;
/// Phase delays of the three dots.
const DOT_PHASES: [f64; 3] = [0.0, 0.16, 0.32];

/// One provider badge: `<count><logo>`.
struct Segment {
	/// The count.
	count: NodeId,
	/// The logo.
	logo:  NodeId,
	/// The count shown.
	shown: Option<u32>,
}

/// One edit-pop pill.
struct PopNode {
	/// The spawn time (bits) of the pop it shows.
	spawned: u64,
	/// The label of the pop it shows.
	label:   String,
	/// The pill.
	el:      NodeId,
}

impl PopNode {
	/// Whether the pill shows `pop`.
	fn shows(&self, pop: &EditPop) -> bool {
		self.spawned == pop.spawned_at.to_bits() && self.label == pop.label
	}
}

/// The chrome elements and what they show.
pub struct Chrome {
	/// `#pet`: the full-window root receiving pointer input.
	pub root:         NodeId,
	/// The cat painter's element.
	pub cat_canvas:   NodeId,
	/// The reaction badge painter's element.
	pub badge_canvas: NodeId,
	/// Parent of the edit-pop pills.
	pops_layer:       NodeId,
	/// The speech bubble.
	bubble:           NodeId,
	/// The thinking dots box.
	thinking:         NodeId,
	/// Its three dots.
	dots:             [NodeId; 3],
	/// Provider badges in `AgentProvider::ALL` order.
	providers:        Vec<Segment>,
	/// The pills, in pop order.
	pops:             Vec<PopNode>,
	/// Whether existing pills need their localized text redrawn.
	pops_stale:       bool,
	/// The hit geometry last laid out with every chrome element stowed.
	quiet:            Option<(DRect, bool)>,
	/// Text shown by the bubble.
	shown:            String,
	/// One invisible `.hit` element per cat hit shape (an ellipse
	/// `.round`), stowed past the pose's shapes: the window's input region.
	pub hits:         [NodeId; 3],
}

impl Chrome {
	/// Mounts the chrome under `body`.
	pub fn mount(ui: &mut Ui<Pet>) -> Self {
		let body = ui.body();
		let root = div(ui, body, "pet");
		ui.set_attr(root, "id", "pet");
		let cat_canvas = div(ui, root, "canvas cat");
		let pops_layer = div(ui, root, "pops");
		let bubble = div(ui, root, "bubble stowed");
		let thinking = div(ui, root, "thinking stowed");
		let dots = [0, 1, 2].map(|_| div(ui, thinking, "tdot"));
		let providers = AgentProvider::ALL
			.into_iter()
			.map(|provider| {
				let segment = segment(ui, thinking, provider_logo(provider));
				if provider == AgentProvider::Anthropic {
					ui.add_class(segment.logo, "anthropic");
				}
				segment
			})
			.collect();
		let badge_canvas = div(ui, root, "canvas overlay");
		let hits = [0, 1, 2].map(|_| div(ui, root, "hit stowed"));
		Self {
			root,
			cat_canvas,
			badge_canvas,
			pops_layer,
			bubble,
			thinking,
			dots,
			providers,
			pops: Vec::new(),
			pops_stale: false,
			quiet: None,
			shown: String::new(),
			hits,
		}
	}

	/// Invalidates cached labels when the locale changes.
	pub(super) fn refresh_labels(&mut self) {
		for segment in &mut self.providers {
			segment.shown = None;
		}
		self.pops_stale = true;
	}

	/// Places and fills every element for `s` with the resting cat square
	/// `cat` in a `view`-sized window.
	pub fn update(&mut self, ui: &mut Ui<Pet>, s: &RenderState, cat: DRect, view: DSize) {
		// Breathing, blinking, cursor tracking and most other rig samples
		// don't move a single DOM node.
		let quiet = (s.speech.is_none() && !s.thinking && s.edit_pops.is_empty())
			.then_some((cat, s.pose == PetPose::StretchEnd));
		if quiet.is_some() && self.quiet == quiet {
			return;
		}
		self.quiet = quiet;
		self.place_hits(ui, s, cat);
		let mid_x = cat.center().x;

		let speech = s.speech.as_deref().filter(|text| !text.is_empty());
		ui.toggle_class(self.bubble, "stowed", speech.is_none());
		if let Some(text) = speech {
			set_text(ui, self.bubble, &mut self.shown, text);
			ui.toggle_class(self.bubble, "alert", s.speech_kind == SpeechKind::Alert);
			place(ui, self.bubble, mid_x, cat.y + 14.0 - s.bubble_jump_y * cat.h);
		}

		let thinking = speech.is_none() && s.thinking && thinking_shows(s);
		ui.toggle_class(self.thinking, "stowed", !thinking);
		if thinking {
			place(ui, self.thinking, mid_x - cat.w * 0.39 - 19.0, cat.y);
			for (dot, phase) in self.dots.iter().zip(DOT_PHASES) {
				let p = (s.time - phase).rem_euclid(DOT_PERIOD) / DOT_PERIOD;
				// Opacity 0.25 → 1 → 0.45, up 2 points at the peak.
				let (opacity, bob) = if p < 0.5 {
					(0.25 + 0.75 * (p / 0.5), -2.0 * (p / 0.5))
				} else {
					(1.0 - 0.55 * ((p - 0.5) / 0.5), -2.0 * ((1.0 - p) / 0.5))
				};
				ui.style(*dot)
					.set(P::Opacity, opacity as f32)
					.set(P::Transform, TransformFn::translate_y(bob as f32));
			}
			for (segment, provider) in self.providers.iter_mut().zip(AgentProvider::ALL) {
				update_segment(ui, segment, s.provider_counts.get(provider));
			}
		}

		self.update_pops(ui, s, cat, view);
	}

	/// Fits the hit elements to the cat's hit shapes in `cat`.
	fn place_hits(&self, ui: &mut Ui<Pet>, s: &RenderState, cat: DRect) {
		let mut shapes = CatHitTester::hit_shapes(cat, s.pose == PetPose::StretchEnd);
		for &el in &self.hits {
			let shape = shapes.next();
			ui.toggle_class(el, "stowed", shape.is_none());
			let Some((r, ellipse)) = shape else {
				continue;
			};
			ui.toggle_class(el, "round", ellipse);
			ui.style(el)
				.set(P::Left, r.x as f32)
				.set(P::Top, r.y as f32)
				.set(P::Width, r.w as f32)
				.set(P::Height, r.h as f32);
		}
	}

	/// The edit-pop pills on their ballistic arcs: launched off the chin at
	/// their angle, peaking `rise` cat squares above it at mid-flight and
	/// landing back at launch height, then fading in place.
	fn update_pops(&mut self, ui: &mut Ui<Pet>, s: &RenderState, cat: DRect, view: DSize) {
		let same = !std::mem::take(&mut self.pops_stale)
			&& self.pops.len() == s.edit_pops.len()
			&& self
				.pops
				.iter()
				.zip(&s.edit_pops)
				.all(|(node, pop)| node.shows(pop));
		if !same {
			ui.clear_children(self.pops_layer);
			self.pops = s
				.edit_pops
				.iter()
				.map(|pop| PopNode {
					spawned: pop.spawned_at.to_bits(),
					label:   pop.label.clone(),
					el:      mount_pop(ui, self.pops_layer, pop),
				})
				.collect();
		}
		let scale = cat.w / 50.0;
		let mid_x = cat.center().x;
		// Pills already placed this frame (center, size): a later pill keeps
		// `POP_GAP` clear of them vertically where they overlap across.
		let mut placed: Vec<(f64, f64, DSize)> = Vec::with_capacity(self.pops.len());
		for (node, pop) in self.pops.iter().zip(&s.edit_pops) {
			let q = s.time - pop.spawned_at;
			let landed = (q - pop.flight_time).max(0.0);
			let alpha = if q > 0.0 && landed < EditPop::FADE_DURATION {
				(q / 0.08).min(1.0) * (1.0 - landed / EditPop::FADE_DURATION)
			} else {
				0.0
			};
			ui.toggle_class(node.el, "stowed", alpha <= 0.01);
			if alpha <= 0.01 {
				continue;
			}
			// Airborne progress freezes at 1 on landing.
			let f = (q / pop.flight_time).min(1.0);
			let pop_in = 0.7 + 0.3 * f64::from(ease_out_back((q / 0.1).min(1.0) as f32));
			let size = ui.box_size(node.el).as_dsize();
			let apex = pop.rise * cat.h;
			let full = 4.0 * apex * pop.angle.cos() / pop.angle.sin();
			let range = if full >= 0.0 {
				full.min(view.w - size.w / 2.0 - 2.0 - mid_x)
			} else {
				full.max(size.w / 2.0 + 2.0 - mid_x)
			};
			let x = mid_x + range * f;
			let spawn_y = cat.y + 20.0 * scale;
			let ceiling = size.h / 2.0 + 2.0;
			let mut y = ceiling.max(spawn_y - 4.0 * f * (1.0 - f) * apex);
			for &(px, py, ps) in &placed {
				if (x - px).abs() < f64::midpoint(size.w, ps.w) && (y - py).abs() < POP_GAP {
					y = if y <= py { py - POP_GAP } else { py + POP_GAP };
				}
			}
			placed.push((x, y, size));
			ui.style(node.el)
				.set(P::Left, x as f32)
				.set(P::Top, y as f32)
				.set(P::Opacity, alpha as f32)
				.set(P::Transform, TransformFn::scale(pop_in as f32));
		}
	}
}

/// Minimum vertical distance between the centers of two live edit pills
/// that overlap horizontally, so none hides behind another.
const POP_GAP: f64 = 22.0;

/// The dots hide while the cat types, scrolls or stretches.
const fn thinking_shows(s: &RenderState) -> bool {
	!matches!(
		s.pose,
		PetPose::PressLeft
			| PetPose::PressRight
			| PetPose::Scroll
			| PetPose::StretchStart
			| PetPose::StretchEnd
			| PetPose::StretchDefault
	) && !s.mochi_stretch_active
}

/// A `div` with the space-separated `classes` appended to `parent`.
fn div(ui: &mut Ui<Pet>, parent: NodeId, classes: &str) -> NodeId {
	let el = ui.create(Tag::Div);
	for class in classes.split_whitespace() {
		ui.add_class(el, class);
	}
	ui.append(parent, el);
	el
}

/// A provider badge with the `svg` logo.
fn segment(ui: &mut Ui<Pet>, parent: NodeId, svg: &str) -> Segment {
	let count = div(ui, parent, "count stowed");
	let logo = div(ui, parent, "mark stowed");
	let url = format!("url('data:image/svg+xml,{}')", escape_svg(svg));
	ui.style(logo).text(P::BackgroundImage, &url);
	Segment { count, logo, shown: Some(0) }
}

/// Shows `count` (99+ past 99) with the logo; hidden at 0.
fn update_segment(ui: &mut Ui<Pet>, segment: &mut Segment, count: u32) {
	if segment.shown == Some(count) {
		return;
	}
	segment.shown = Some(count);
	ui.toggle_class(segment.count, "stowed", count == 0);
	ui.toggle_class(segment.logo, "stowed", count == 0);
	if count == 0 {
		return;
	}
	let text = if count > 99 {
		stencil_i18n::tr!("chrome.count_ceiling", count = 99)
	} else {
		stencil_i18n::format_uint(&stencil_i18n::active_locale(), u64::from(count))
	};
	ui.set_text(segment.count, &text);
}

/// Percent-encodes the characters a single-quoted CSS `url()` of an SVG
/// data URL cannot hold.
fn escape_svg(svg: &str) -> String {
	let mut out = String::with_capacity(svg.len() + 32);
	for ch in svg.trim().chars() {
		match ch {
			'%' => out.push_str("%25"),
			'#' => out.push_str("%23"),
			'\'' => out.push_str("%27"),
			'\n' | '\r' | '\t' => out.push(' '),
			_ => out.push(ch),
		}
	}
	out
}

/// Sets `el`'s text when it differs from `shown`.
fn set_text(ui: &mut Ui<Pet>, el: NodeId, shown: &mut String, text: &str) {
	if shown != text {
		text.clone_into(shown);
		ui.set_text(el, text);
	}
}

/// Positions `el`'s anchor (its CSS `translate` picks which point) at
/// `x`, `y`.
fn place(ui: &mut Ui<Pet>, el: NodeId, x: f64, y: f64) {
	ui.style(el).set(P::Left, x as f32).set(P::Top, y as f32);
}

/// A `project>file +a -r` pill.
fn mount_pop(ui: &mut Ui<Pet>, parent: NodeId, pop: &EditPop) -> NodeId {
	let el = div(ui, parent, "kit-chip pill stowed");
	// `project>file`: the project dims behind a thin chevron.
	if let Some((project, file)) = pop.label.split_once('>') {
		for (text, class) in [(project, "proj"), ("\u{203a}", "sep"), (file, "file")] {
			let span = ui.create(Tag::Span);
			ui.add_class(span, class);
			ui.append(el, span);
			ui.set_text(span, text);
		}
	} else {
		let label = ui.create(Tag::Span);
		ui.append(el, label);
		ui.set_text(label, &pop.label);
	}
	for (count, class, key) in [
		(pop.added, "add", "chrome.lines_added"),
		(pop.removed, "rem", "chrome.lines_removed"),
	] {
		if count > 0 {
			let run = ui.create(Tag::Span);
			ui.add_class(run, class);
			ui.append(el, run);
			ui.set_text(run, &stencil_i18n::tr!(key, count = count));
		}
	}
	el
}
