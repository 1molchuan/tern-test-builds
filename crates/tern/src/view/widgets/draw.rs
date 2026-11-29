//! Drawing one widget ([`Face`]) into its `.wg` element, in place: a widget
//! whose face changed updates the parts it has (a count rolls, the last
//! command morphs), and remounts them only when it turns into another kind
//! of face or style.
//!
//! DOM: `.wg[data-widget][data-style]` holding, by face:
//! - a meter: `span.wg-ico` (its icon), the style's gauge (`.wg-bar >
//!   .wg-fill`, `svg.wg-ring`, `svg.wg-graph`) and `span.wg-v` (its text);
//!   `data-level` (`warn`, `bad`) as it fills, `data-tone` and `data-plugin`
//!   for a plugin's;
//! - the directory: `span.wg-v`;
//! - the branch: `span.tn-git` ([`super::super::place::GitPart`]);
//! - the last command: `span.wg-run > [.sdot, span.wg-say]`;
//! - plugin segments: `span.wg-seg[data-plugin][data-tone]`, `.on` and
//!   `role=button` where a click runs a command;
//! - a skin's own drawing ([`Tree`], `super::skins`): its elements, updated in
//!   place ([`super::tree`]);
//! - a blank (nothing to show yet, or a widget this build doesn't know):
//!   `span.wg-v` with what the editor calls it.

use stencil_i18n::tr;
use stencil_kit::{DotState, StatusDot};
use stencil_math::{DSize, DVec2};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, EventKind, NodeId, Ui,
	css::{Length, Property, Value as CssValue},
	ui,
};

use super::{super::place::GitPart, pane::Run, tree::El};
use crate::{gitinfo::Summary, plugins::Segment, widgets::Style};

/// Samples a graph spans: its newest on the right edge.
pub const SPAN: usize = 40;
/// A graph's box (px): what its viewBox spans.
const GRAPH: DSize = DSize::new(36.0, 12.0);

/// An icon a widget draws: Tern's own, or one named by a plugin or a
/// provider (`stencil_surface::icons::named`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Glyph {
	/// Tern's icon.
	Icon(Icon),
	/// An icon by name (`provider:anthropic`, `timer`).
	Named(String),
}

impl Glyph {
	/// The icon it names, if any.
	fn icon(&self) -> Option<Icon> {
		match self {
			Self::Icon(icon) => Some(*icon),
			Self::Named(name) => stencil_surface::icons::named(name),
		}
	}
}

/// What a click on a meter (or a button of its card) does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
	/// Runs an action by name (a plugin widget's `command`).
	Command(String),
	/// Focuses agent pane `.0` (the Agents widget).
	Focus(u64),
	/// Fetches provider usage afresh (the usage cards' refresh button).
	Refresh,
}

/// A value with its text: what the meters, the clock and plugins' widgets
/// show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meter {
	/// Its icon.
	pub icon:   Option<Glyph>,
	/// How full (0–1), for a bar or a ring.
	pub value:  Option<f32>,
	/// Its recent values (0–1, oldest first, at most [`SPAN`]), for a graph.
	pub series: Vec<f32>,
	/// Its text.
	pub text:   String,
	/// Its tooltip.
	pub title:  String,
	/// `data-tone` (`accent`, `muted`, `ok`, `warn`, `bad`/`error`).
	pub tone:   Option<String>,
	/// `data-level`: `warn` or `bad` as the value fills (the gauge's color).
	pub level:  Option<&'static str>,
	/// What a click on it does.
	pub click:  Option<Act>,
	/// The plugin it comes from (`data-plugin`).
	pub plugin: Option<String>,
}

/// What a widget shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Face {
	/// Nothing yet, or a widget this build doesn't know: hidden outside
	/// the editor, which shows `.0` (its name) to remove it by.
	Blank(String),
	/// A flexible gap.
	Spacer,
	/// The directory: text and tooltip.
	Cwd(super::pane::Line),
	/// The branch.
	Git(Option<Summary>),
	/// The last command.
	Run(Run),
	/// Plugins' status segments.
	Segments(Vec<Segment>),
	/// A value, drawn in a style.
	Meter(Meter, Style),
	/// A skin's own drawing.
	Tree(Tree),
}

/// What a widget's skin draws (`super::skins`): its elements, and what the
/// widget element itself carries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tree {
	/// Its elements ([`super::tree`]).
	pub els:   Vec<El>,
	/// Its tooltip.
	pub title: String,
	/// `data-level`: `warn` or `bad` as what it measures fills.
	pub level: Option<&'static str>,
	/// `data-tone` (`accent`, `muted`, `ok`, `warn`, `bad`).
	pub tone:  Option<String>,
	/// What a click on it does (else a click shows its card).
	pub click: Option<Act>,
}

impl Face {
	/// Whether it draws nothing outside the editor.
	pub const fn blank(&self) -> bool {
		matches!(self, Self::Blank(_))
	}

	/// What a click on it does, if anything of its own.
	pub const fn click(&self) -> Option<&Act> {
		match self {
			Self::Meter(m, _) => m.click.as_ref(),
			Self::Tree(t) => t.click.as_ref(),
			_ => None,
		}
	}

	/// Whether it has nothing to show now (no command run yet, no
	/// checkout, a plugin's empty text): the editor names it instead, so it
	/// can still be moved or removed.
	pub const fn empty(&self) -> bool {
		match self {
			Self::Cwd(line) => line.text.is_empty(),
			Self::Git(summary) => summary.is_none(),
			Self::Run(run) => run.line.text.is_empty() && !run.live,
			Self::Meter(m, _) => {
				m.text.is_empty() && m.value.is_none() && m.series.is_empty() && m.icon.is_none()
			},
			Self::Tree(t) => t.els.is_empty(),
			Self::Blank(_) | Self::Spacer | Self::Segments(_) => false,
		}
	}
}

/// The parts of a mounted face that change in place.
#[derive(Clone, Copy)]
pub enum Parts {
	/// A blank's or the directory's text.
	Text(NodeId),
	/// The spacer: nothing.
	Spacer,
	/// The branch.
	Git(GitPart),
	/// The last command: its live dot and words.
	Run {
		/// `.wg-run`.
		run: NodeId,
		/// The live dot.
		dot: NodeId,
		/// `.wg-say`.
		say: NodeId,
	},
	/// Plugins' segments (rebuilt on change).
	Segments,
	/// A meter.
	Meter(MeterParts),
	/// A skin's elements (the widget element's children).
	Tree,
}

/// A mounted meter's parts.
#[derive(Clone, Copy)]
pub struct MeterParts {
	/// The icon's slot (`span.wg-ico`, its svg remounted when the icon
	/// changes).
	ico:   NodeId,
	/// The gauge: a bar's fill, a ring's arc, a graph's `[area, line]`.
	gauge: Gauge,
	/// `span.wg-v`.
	text:  NodeId,
}

/// A meter's gauge.
#[derive(Clone, Copy)]
enum Gauge {
	/// Text alone.
	None,
	/// `.wg-fill`.
	Bar(NodeId),
	/// The ring's arc.
	Ring(NodeId),
	/// The graph's area and line.
	Graph(NodeId, NodeId),
}

/// Whether `parts` (mounted for `was`) can show `face` in place.
fn fits(was: &Face, face: &Face) -> bool {
	match (was, face) {
		(Face::Meter(_, sa), Face::Meter(_, sb)) => sa == sb,
		_ => std::mem::discriminant(was) == std::mem::discriminant(face),
	}
}

/// Draws `face` into widget element `root`, whose `parts` showed `was`
/// (`None`: nothing mounted yet). Returns its parts now.
pub fn draw(
	ui: &mut Ui<super::Tern>,
	root: NodeId,
	parts: Option<Parts>,
	was: Option<&Face>,
	face: &Face,
) -> Parts {
	let parts = match (parts, was) {
		(Some(parts), Some(was)) if fits(was, face) => parts,
		_ => {
			ui.clear_children(root);
			mount(ui, root, face)
		},
	};
	fill(ui, root, parts, was.filter(|w| fits(w, face)), face);
	parts
}

/// Mounts the parts `face` needs into `root`.
fn mount(ui: &mut Ui<super::Tern>, root: NodeId, face: &Face) -> Parts {
	match face {
		Face::Blank(_) | Face::Cwd(_) => Parts::Text(ui!(ui, root => <span class="wg-v"/>).root),
		Face::Spacer => Parts::Spacer,
		Face::Git(_) => {
			let host = ui!(ui, root => <span class="tn-git" style="display:none"/>).root;
			Parts::Git(GitPart::mount(ui, host))
		},
		Face::Run(_) => {
			let r = ui!(ui, root => <span class="wg-run idle"><span ref=say class="wg-say"/></span>);
			let dot = StatusDot::new(DotState::Idle)
				.title("Running")
				.mount(ui, r.root)
				.root;
			ui.insert_before(r.root, dot, Some(r.say));
			ui.set_attr(dot, "aria-hidden", "true");
			Parts::Run { run: r.root, dot, say: r.say }
		},
		Face::Segments(_) => Parts::Segments,
		Face::Tree(_) => Parts::Tree,
		Face::Meter(_, style) => {
			let ico = ui!(ui, root => <span class="wg-ico" aria-hidden="true"/>).root;
			let gauge = match style {
				Style::Text => Gauge::None,
				Style::Bar => {
					let r = ui!(ui, root =>
						<span class="wg-bar" aria-hidden="true"><span ref=fill class="wg-fill"/></span>
					);
					Gauge::Bar(r.fill)
				},
				Style::Ring => {
					let r = ui!(ui, root =>
						<svg class="wg-ring" viewBox="0 0 16 16" aria-hidden="true">
							<circle class="wg-track" cx="8" cy="8" r="6"/>
							<circle ref=arc class="wg-arc" cx="8" cy="8" r="6" pathLength="1" transform="rotate(-90 8 8)"/>
						</svg>
					);
					Gauge::Ring(r.arc)
				},
				Style::Graph => {
					let viewbox = format!("0 0 {} {}", GRAPH.w, GRAPH.h);
					let r = ui!(ui, root =>
						<svg class="wg-graph" viewBox={viewbox} aria-hidden="true">
							<path ref=area class="wg-area" fill="currentColor" fill-opacity="0.16" stroke="none"/>
							<path ref=line class="wg-line" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>
						</svg>
					);
					Gauge::Graph(r.area, r.line)
				},
			};
			let text = ui!(ui, root => <span class="wg-v"/>).root;
			Parts::Meter(MeterParts { ico, gauge, text })
		},
	}
}

/// Shows `face` in `parts` (mounted for it; `was`: what they showed, when
/// it fits them).
fn fill(ui: &mut Ui<super::Tern>, root: NodeId, parts: Parts, was: Option<&Face>, face: &Face) {
	match (parts, face) {
		(Parts::Text(node), Face::Blank(name)) => {
			ui.set_text(node, name);
			ui.set_attr(
				root,
				"title",
				tr!("widgets.draw.not_available", name = stencil_i18n::Arg::display(&name),),
			);
		},
		(Parts::Text(node), Face::Cwd(line)) => {
			ui.set_text(node, &line.text);
			ui.set_attr(root, "title", line.title.clone());
		},
		(Parts::Git(part), Face::Git(summary)) => part.sync(ui, summary.as_ref()),
		(Parts::Run { run, dot, say }, Face::Run(r)) => {
			ui.toggle_class(run, "snap", r.snap || was.is_none());
			ui.toggle_class(run, "idle", !r.live);
			ui.toggle_class(dot, "live", r.live);
			ui.set_attr(dot, "aria-hidden", if r.live { "false" } else { "true" });
			ui.toggle_class(run, "ok", r.tone == Some("ok"));
			ui.toggle_class(run, "bad", r.tone == Some("bad"));
			ui.set_text(say, &r.line.text);
			ui.set_attr(root, "title", r.line.title.clone());
		},
		(Parts::Segments, Face::Segments(segments)) => segments_into(ui, root, segments),
		(Parts::Tree, Face::Tree(t)) => {
			let old = match was {
				Some(Face::Tree(old)) => Some(old.els.as_slice()),
				_ => None,
			};
			super::tree::sync(ui, root, old, &t.els);
			let on = t.click.is_some();
			root_into(ui, root, &t.title, t.level, t.tone.as_deref(), None, on);
		},
		(Parts::Meter(p), Face::Meter(m, _)) => {
			let old = match was {
				Some(Face::Meter(old, _)) => Some(old),
				_ => None,
			};
			meter_into(ui, root, p, old, m);
		},
		_ => {},
	}
}

/// Shows meter `m` in its parts `p` (`old`: what they showed).
fn meter_into(
	ui: &mut Ui<super::Tern>,
	root: NodeId,
	p: MeterParts,
	old: Option<&Meter>,
	m: &Meter,
) {
	if old.is_none_or(|o| o.icon != m.icon) {
		ui.clear_children(p.ico);
		if let Some(glyph) = &m.icon {
			glyph_into(ui, p.ico, glyph);
		}
		ui.toggle_class(p.ico, "none", m.icon.is_none());
	}
	let value = m.value.map(|v| v.clamp(0.0, 1.0));
	match p.gauge {
		Gauge::None => {},
		Gauge::Bar(fill) => {
			ui.style(fill).var("--v", value.unwrap_or(0.0));
		},
		Gauge::Ring(arc) => {
			let v = value.unwrap_or(0.0);
			let dash = CssValue::Dashes(vec![Length::Px(v), Length::Px(1.0)]);
			ui.style(arc).set(Property::StrokeDasharray, dash);
			ui.toggle_class(arc, "empty", v <= 0.0);
		},
		Gauge::Graph(area, line) => {
			if old.is_none_or(|o| o.series != m.series) {
				let (l, a) = graph(&m.series);
				ui.set_attr(area, "d", a);
				ui.set_attr(line, "d", l);
			}
		},
	}
	ui.set_text(p.text, &m.text);
	ui.toggle_class(p.text, "none", m.text.is_empty());
	let on = m.click.is_some();
	root_into(ui, root, &m.title, m.level, m.tone.as_deref(), m.plugin.as_deref(), on);
}

/// Sets what widget element `root` itself carries: its tooltip `title`,
/// `data-level`, `data-tone`, `data-plugin`, and whether a click acts on it
/// (`on`).
fn root_into(
	ui: &mut Ui<super::Tern>,
	root: NodeId,
	title: &str,
	level: Option<&'static str>,
	tone: Option<&str>,
	plugin: Option<&str>,
	on: bool,
) {
	ui.set_attr(root, "title", title.to_owned());
	for (name, value) in [("data-level", level), ("data-tone", tone), ("data-plugin", plugin)] {
		match value {
			Some(value) => ui.set_attr(root, name, value.to_owned()),
			None => ui.remove_attr(root, name),
		}
	}
	// A widget a click acts on is a button (outside the editor, which
	// takes its clicks: `super::slot_click`), as is one a click shows the
	// card of (`.carded`).
	ui.toggle_class(root, "on", on);
	if on {
		ui.set_attr(root, "role", "button");
	} else if !super::editing_root(ui, root) && !ui.has_class(root, "carded") {
		ui.remove_attr(root, "role");
	}
}

/// Mounts `glyph`'s icon into `host`, sized by the sheet: a brand logo
/// comes sized to its viewBox, so its own size is cleared.
pub fn glyph_into(ui: &mut Ui<super::Tern>, host: NodeId, glyph: &Glyph) {
	if let Some(icon) = glyph.icon() {
		let svg = Component::<super::Tern>::mount(icon, ui, host).root;
		ui.style(svg).clear(Property::Width).clear(Property::Height);
	}
}

/// A graph's line and area paths for `series` (0–1, oldest first), its
/// newest sample on the right edge, [`SPAN`] samples across.
fn graph(series: &[f32]) -> (String, String) {
	let DSize { w, h } = GRAPH;
	let n = series.len().min(SPAN);
	let points: Vec<_> = series[series.len() - n..]
		.iter()
		.enumerate()
		.map(|(i, &share)| {
			let x = stencil_kit::meter::at(SPAN - n + i, SPAN);
			let y = (1.0 + f64::from(share.clamp(0.0, 1.0)) * (h - 2.0)) / h;
			Some(DVec2::new(x, y))
		})
		.collect();
	stencil_kit::meter::paths(&points, w, h, h)
}

/// Rebuilds plugins' status `segments` in `host`: `.wg-seg` spans (with
/// `data-plugin` and `data-tone`), a click running a segment's command.
pub fn segments_into(ui: &mut Ui<super::Tern>, host: NodeId, segments: &[Segment]) {
	ui.clear_children(host);
	for segment in segments {
		let span = ui!(ui, host => <span class="wg-seg" data-plugin={segment.plugin.clone()}/>).root;
		if let Some(tone) = &segment.tone {
			ui.set_attr(span, "data-tone", tone.clone());
		}
		if let Some(icon) = segment
			.icon
			.as_deref()
			.and_then(stencil_surface::icons::named)
		{
			let svg = icon.mount(ui, span).root;
			ui.style(svg).clear(Property::Width).clear(Property::Height);
		}
		ui.append_text(span, &segment.text);
		let Some(command) = &segment.command else {
			continue;
		};
		ui.add_class(span, "on");
		ui.set_attr(span, "role", "button");
		ui.set_attr(span, "title", command.clone());
		let command = command.clone();
		ui.on(span, EventKind::Click, move |app: &mut super::Tern, ev| {
			if super::editing(app) {
				return;
			}
			ev.stop();
			super::act(app, &Act::Command(command.clone()));
		});
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_graph_keeps_its_newest_samples_at_the_right_edge() {
		let (line, _) = graph(&[0.5]);
		assert!(line.starts_with(&format!("M{:.1} ", GRAPH.w)), "{line}");
		let many: Vec<f32> = (0..SPAN * 2)
			.map(|i| if i < SPAN { 1.0 } else { 0.0 })
			.collect();
		let (line, _) = graph(&many);
		// Only the last SPAN (all 0) show: the line stays on the floor.
		let floor = format!("{:.1}", GRAPH.h - 1.0);
		assert!(
			line
				.split(['M', 'L'])
				.filter(|p| !p.is_empty())
				.all(|p| p.trim_end().ends_with(&floor)),
			"{line}"
		);
	}
}
