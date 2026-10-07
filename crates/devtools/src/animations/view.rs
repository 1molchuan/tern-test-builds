//! The Animations drawer: Chrome's Animations panel in the house style.
//!
//! ```text
//! ┌ .dt-toolbar ─ [⊘] [⏸] │ [100% 25% 10%] ──────────────── 3 groups ┐
//! ├ .an-groups: group previews, newest first ─────────────────────────┤
//! ├ .an-head: [⏸][↻] 120ms / 450ms │ 0 ─── 100ms ─── 200ms ──▼──     ┤
//! │ .an-rows:   div.card  opacity │   ┄┄┄█████▓▓▓▓▓░░░░░             │
//! │             div.list  fade-in │        ██████░░░░░░░░            │
//! └────────────────────────────────────────────────────────────────────┘
//! ```
//!
//! The group strip previews each recorded group (a bar per effect); the
//! timeline shows the selected one: a ruler with a draggable playhead
//! (scrubbing pauses; ←/→ step it, ⇧ for bigger steps, Home/End), and a
//! virtualized row per effect with its element (hover highlights it in the
//! inspected window, a click reveals it in Elements), its property or
//! name, and a bar from its delay to its end with iteration ticks and the
//! current progress filled in.

use std::rc::Rc;

use stencil_kit::{RowPool, RowView, Segmented, SegmentedHandle};
use stencil_ui::{Component, Event, EventKind, Key, NodeId, Tag, Ui, css::Length, ui};

use super::{Effect, Group, Model, Play, Request, Speed, ms_text};
use crate::{
	link::{DrawerTab, Highlight},
	view::{Devtools, Hosts},
};

/// Row pitch in CSS px.
const ROW: f32 = 22.0;

/// Effects a group preview draws.
const PREVIEW_BARS: usize = 6;

/// Iteration ticks a row draws at most (more read as noise).
const TICKS: usize = 24;

/// Ruler ticks at most.
const RULER_TICKS: usize = 16;

/// A group preview in the strip.
struct Card {
	/// The group.
	id:   u64,
	/// `button.an-card`.
	node: NodeId,
	/// The preview's bars.
	bars: Vec<NodeId>,
	/// The caption.
	cap:  NodeId,
	/// What it shows: effects, span, selected, running.
	key:  (usize, u64, bool, bool),
}

/// One ruler tick: its line and label.
struct Mark {
	/// `.an-mark`.
	node:  NodeId,
	/// Its label.
	label: NodeId,
}

/// The mounted Animations panel.
pub struct Panel {
	/// Its root element.
	pub root:  NodeId,
	/// The pause-all toggle.
	pause:     NodeId,
	/// The speed control.
	speed:     SegmentedHandle,
	/// The toolbar's group count.
	count:     NodeId,
	/// The group strip.
	strip:     NodeId,
	/// Its previews, oldest first.
	cards:     Vec<Card>,
	/// The empty state.
	empty:     NodeId,
	/// The selected group's timeline.
	timeline:  NodeId,
	/// The group's play / pause button.
	play:      NodeId,
	/// The group's time over its span.
	clock:     NodeId,
	/// The ruler (the playhead's slider).
	ruler:     NodeId,
	/// Its ticks.
	marks:     Vec<Mark>,
	/// The rows' scroller.
	rows:      NodeId,
	/// Pooled rows.
	pool:      RowPool<Slot>,
	/// The playhead line.
	playhead:  NodeId,
	/// The model version last rendered.
	seen:      u64,
	/// The group the timeline shows, and the span its ruler marks.
	shown:     Option<(u64, u64)>,
	/// The speed last shown.
	speed_set: Speed,
	/// The ruler is being dragged.
	dragging:  bool,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Devtools>, hosts: &Hosts) -> Self {
		let host = hosts.drawer(DrawerTab::Animations);
		let r = ui!(ui, host =>
			<div class="dt-animations an">
				<div ref=bar class="dt-toolbar an-bar" role="toolbar" aria-label="Animations">
					<button class="dt-tool sm" title="Clear all" aria-label="Clear all"
						on:click={|dt: &mut Devtools, _| send(dt, Request::Clear)}><i:slash-circle/></button>
					<button ref=pause class="dt-tool sm an-pause-all" title="Pause all"
						aria-label="Pause all" aria-pressed="false"
						on:click={|dt: &mut Devtools, _| {
							let on = !dt.model().animations.paused;
							send(dt, Request::PauseAll(on));
						}}><i:pause/><i:play/></button>
					<span class="dt-sep" aria-hidden="true"/>
					<span class="an-speed-label">"Speed"</span>
				</div>
				<div ref=strip class="an-groups" role="listbox" aria-label="Animation groups"
					aria-orientation="horizontal"/>
				<div ref=empty class="dt-empty an-empty">
					<div>
						<div class="an-empty-title">"Listening for animations…"</div>
						<div class="an-empty-sub">"Transitions, CSS animations and animate() calls that start while this drawer is open show here."</div>
					</div>
				</div>
				<div ref=timeline class="an-timeline" hidden>
					<div class="an-head">
						<div class="an-who">
							<button ref=play class="dt-tool sm an-play" title="Pause group"
								aria-label="Pause group"
								on:click={|dt: &mut Devtools, _| toggle_group(dt)}><i:pause/><i:play/></button>
							<button class="dt-tool sm" title="Replay group" aria-label="Replay group"
								on:click={|dt: &mut Devtools, _| {
									let selected = dt.model().animations.selected;
									if let Some(group) = selected {
										send(dt, Request::Replay(group));
									}
								}}><i:refresh/></button>
							<span ref=clock class="an-clock"/>
						</div>
						<div ref=ruler class="an-ruler" role="slider" tabindex="0"
							aria-label="Playhead" title="Drag to scrub  ← →"
							aria-valuemin="0" aria-valuemax="0" aria-valuenow="0"/>
					</div>
					<div ref=rows class="an-rows" role="list" aria-label="Animations in group"/>
					<div class="an-lane" aria-hidden="true"><i ref=playhead class="an-playhead"/></div>
				</div>
			</div>
		);
		let speed = Component::mount(
			Speed::ALL
				.iter()
				.fold(Segmented::<Devtools>::default(), |seg, s| seg.option(s.label(), s.label()))
				.value(Speed::Normal.label())
				.on_change(|dt: &mut Devtools, value: &str| {
					if let Some(speed) = Speed::ALL.into_iter().find(|s| s.label() == value) {
						dt.panels.animations.speed_set = speed;
						send(dt, Request::Speed(speed));
					}
				}),
			ui,
			r.bar,
		);
		ui.add_class(speed.root, "an-speed");
		ui.set_attr(speed.root, "aria-label", "Playback speed");
		let fill = ui.create(Tag::Span);
		ui.add_class(fill, "dt-fill");
		ui.append(r.bar, fill);
		let count = ui.create(Tag::Span);
		ui.add_class(count, "an-count");
		ui.append(r.bar, count);

		ui.on(r.strip, EventKind::KeyDown, |dt: &mut Devtools, ev| step_group(dt, ev));
		ui.on(r.ruler, EventKind::PointerDown, |dt: &mut Devtools, ev| {
			if ev.button != stencil_ui::PointerButton::Primary {
				return;
			}
			let ruler = dt.panels.animations.ruler;
			dt.ui.set_pointer_capture(ruler);
			dt.panels.animations.dragging = true;
			dt.ui.add_class(ruler, "dragging");
			scrub_to(dt, ev.x);
			ev.prevent();
		});
		ui.on(r.ruler, EventKind::PointerMove, |dt: &mut Devtools, ev| {
			if dt.panels.animations.dragging {
				scrub_to(dt, ev.x);
			}
		});
		let end = |dt: &mut Devtools, _: &mut Event| {
			let panel = &mut dt.panels.animations;
			if std::mem::take(&mut panel.dragging) {
				dt.ui.remove_class(panel.ruler, "dragging");
			}
		};
		ui.on(r.ruler, EventKind::PointerUp, end);
		ui.on(r.ruler, EventKind::PointerCancel, end);
		ui.on(r.ruler, EventKind::KeyDown, |dt: &mut Devtools, ev| scrub_key(dt, ev));
		ui.on(r.rows, EventKind::Scroll, |dt: &mut Devtools, _| sync_rows(dt, false));
		let pool = RowPool::new(ui, r.rows, ROW, 4);
		Self {
			root: r.root,
			pause: r.pause,
			speed,
			count,
			strip: r.strip,
			cards: Vec::new(),
			empty: r.empty,
			timeline: r.timeline,
			play: r.play,
			clock: r.clock,
			ruler: r.ruler,
			marks: Vec::new(),
			rows: r.rows,
			pool,
			playhead: r.playhead,
			seen: u64::MAX,
			shown: None,
			speed_set: Speed::Normal,
			dragging: false,
		}
	}

	/// Renders what the agent published.
	pub fn render(dt: &mut Devtools) {
		if !dt.view().drawer_shows(DrawerTab::Animations) {
			return;
		}
		let link = Rc::clone(&dt.link);
		let link = link.borrow();
		let model = &link.model.animations;
		let panel = &mut dt.panels.animations;
		if panel.seen == model.version {
			return;
		}
		panel.seen = model.version;
		let ui = &mut dt.ui;
		panel.render_bar(ui, model);
		panel.render_strip(ui, model);
		panel.render_timeline(ui, model);
	}

	/// The toolbar: pause all, speed, group count.
	fn render_bar(&mut self, ui: &mut Ui<Devtools>, model: &Model) {
		let paused = model.paused;
		ui.toggle_class(self.pause, "on", paused);
		ui.set_attr(self.pause, "aria-pressed", if paused { "true" } else { "false" });
		let label = if paused { "Resume all" } else { "Pause all" };
		ui.set_attr(self.pause, "title", label);
		ui.set_attr(self.pause, "aria-label", label);
		if self.speed_set != model.speed {
			self.speed_set = model.speed;
			self.speed.set_value(ui, model.speed.label());
		}
		let count = match model.groups.len() {
			0 => String::new(),
			1 => String::from("1 group"),
			n => format!("{n} groups"),
		};
		ui.set_text(self.count, &count);
		let any = !model.groups.is_empty();
		ui.set_attr(self.empty, "hidden", any);
		ui.set_attr(self.strip, "hidden", !any);
	}

	/// The group previews: drops forgotten groups' cards, adds new ones in
	/// front, redraws those whose content changed.
	fn render_strip(&mut self, ui: &mut Ui<Devtools>, model: &Model) {
		self.cards.retain(|card| {
			let keep = model.group(card.id).is_some();
			if !keep {
				ui.remove(card.node);
			}
			keep
		});
		for group in &model.groups {
			let at = if let Some(at) = self.cards.iter().position(|c| c.id == group.id) {
				at
			} else {
				let card = card(ui, self.strip, group.id);
				self.cards.push(card);
				self.cards.len() - 1
			};
			let selected = model.selected == Some(group.id);
			paint_card(ui, &mut self.cards[at], group, selected);
		}
	}

	/// The selected group's head, ruler, rows and playhead.
	fn render_timeline(&mut self, ui: &mut Ui<Devtools>, model: &Model) {
		let Some(group) = model.shown() else {
			ui.set_attr(self.timeline, "hidden", true);
			self.shown = None;
			self.pool.set_len(ui, 0);
			return;
		};
		ui.set_attr(self.timeline, "hidden", false);
		let shown = (group.id, group.span.to_bits());
		if self.shown != Some(shown) {
			if self.shown.is_none_or(|(id, _)| id != group.id) {
				ui.scroll_to(self.rows, 0.0, 0.0, stencil_ui::ScrollBehavior::Auto);
			}
			self.shown = Some(shown);
			self.mark_ruler(ui, group.span);
		}
		let playing = group.running;
		ui.toggle_class(self.play, "on", !playing);
		let label = if playing {
			"Pause group"
		} else if group.time >= group.span && !group.infinite {
			"Replay group"
		} else {
			"Play group"
		};
		ui.set_attr(self.play, "title", label);
		ui.set_attr(self.play, "aria-label", label);
		let time = playhead(group);
		ui.set_text(self.clock, &format!("{} / {}", ms_text(time), ms_text(group.span)));
		ui.set_attr(self.ruler, "aria-valuemax", format!("{}", group.span.round()));
		ui.set_attr(self.ruler, "aria-valuenow", format!("{}", time.round()));
		ui.set_attr(self.ruler, "aria-valuetext", ms_text(time));
		ui.style(self.playhead)
			.set(stencil_ui::css::Property::Left, Length::Percent(percent(time, group.span)));
		ui.toggle_class(self.timeline, "running", playing);
		self.pool.set_len(ui, group.effects.len());
		self.pool.sync(ui, &mut Rows { group }, true);
	}

	/// Places the ruler's ticks for a timeline spanning `span` ms.
	fn mark_ruler(&mut self, ui: &mut Ui<Devtools>, span: f64) {
		let step = tick_step(span);
		let n = ((span / step).floor() as usize + 1).min(RULER_TICKS);
		while self.marks.len() < n {
			let node = ui.create(Tag::Span);
			ui.add_class(node, "an-mark");
			ui.set_attr(node, "aria-hidden", "true");
			let label = ui.create(Tag::Span);
			ui.append(node, label);
			ui.append(self.ruler, node);
			self.marks.push(Mark { node, label });
		}
		for (i, mark) in self.marks.iter().enumerate() {
			ui.set_attr(mark.node, "hidden", i >= n);
			if i < n {
				let at = step * i as f64;
				ui.style(mark.node)
					.set(stencil_ui::css::Property::Left, Length::Percent(percent(at, span)));
				ui.set_text(mark.label, &ms_text(at));
			}
		}
	}
}

/// Queues an Animations request.
fn send(dt: &mut Devtools, request: Request) {
	dt.send(crate::Request::Animations(request));
}

/// The group play / pause button: pauses a running group, else plays it
/// on (from the start once it ended).
fn toggle_group(dt: &mut Devtools) {
	let (group, on) = {
		let model = dt.model();
		let Some(group) = model.animations.shown() else {
			return;
		};
		(group.id, group.running)
	};
	send(dt, Request::Pause { group, on });
}

/// ←/→ in the strip select the previous or next group (strip order:
/// newest first).
fn step_group(dt: &mut Devtools, ev: &mut Event) {
	let by: isize = match ev.key {
		Some(Key::Left) => 1,
		Some(Key::Right) => -1,
		_ => return,
	};
	let target = {
		let model = dt.model();
		let groups = &model.animations.groups;
		let at = model
			.animations
			.selected
			.and_then(|id| groups.iter().position(|g| g.id == id));
		let next =
			at.map_or_else(|| Some(groups.len().saturating_sub(1)), |at| at.checked_add_signed(by));
		next.and_then(|i| groups.get(i)).map(|g| g.id)
	};
	if let Some(id) = target {
		send(dt, Request::Select(Some(id)));
		if let Some(card) = dt.panels.animations.cards.iter().find(|c| c.id == id) {
			dt.ui.focus(card.node);
		}
		ev.prevent();
		ev.stop();
	}
}

/// Scrubs the shown group to the ruler position under viewport `x`.
fn scrub_to(dt: &mut Devtools, x: f32) {
	let Some((group, span)) = dt.model().animations.shown().map(|g| (g.id, g.span)) else {
		return;
	};
	let rect = dt.ui.rect(dt.panels.animations.ruler);
	let fraction = f64::from(((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0));
	send(dt, Request::Seek { group, time: fraction * span });
}

/// The ruler's keys: ←/→ step the playhead by 1% of the span (⇧ 10%),
/// Home/End jump to the ends.
fn scrub_key(dt: &mut Devtools, ev: &mut Event) {
	let Some((group, span, time)) = dt
		.model()
		.animations
		.shown()
		.map(|g| (g.id, g.span, playhead(g)))
	else {
		return;
	};
	let step = span * if ev.mods.shift { 0.1 } else { 0.01 };
	let time = match ev.key {
		Some(Key::Left) => time - step,
		Some(Key::Right) => time + step,
		Some(Key::Home) => 0.0,
		Some(Key::End) => span,
		_ => return,
	};
	send(dt, Request::Seek { group, time: time.clamp(0.0, span) });
	ev.prevent();
	ev.stop();
}

/// Refills the timeline's rows (on scroll; `all` after content changed).
fn sync_rows(dt: &mut Devtools, all: bool) {
	let link = Rc::clone(&dt.link);
	let link = link.borrow();
	let Some(group) = link.model.animations.shown() else {
		return;
	};
	dt.panels
		.animations
		.pool
		.sync(&mut dt.ui, &mut Rows { group }, all);
}

/// The effect a row element shows, for its handlers.
fn row_effect(dt: &Devtools, node: NodeId) -> Option<NodeId> {
	let row = dt.panels.animations.pool.row_at(&dt.ui, node)?;
	let model = dt.model();
	model.animations.shown()?.effects.get(row).map(|e| e.node)
}

/// A new preview for group `id`, in front of the strip.
fn card(ui: &mut Ui<Devtools>, strip: NodeId, id: u64) -> Card {
	let node = ui.create(Tag::Button);
	ui.add_class(node, "an-card");
	ui.set_attr(node, "role", "option");
	let first = ui.children(strip).first().copied();
	ui.insert_before(strip, node, first);
	let mini = ui.create(Tag::Span);
	ui.add_class(mini, "an-mini");
	ui.set_attr(mini, "aria-hidden", "true");
	ui.append(node, mini);
	let cap = ui.create(Tag::Span);
	ui.add_class(cap, "an-cap");
	ui.append(node, cap);
	ui.on(node, EventKind::Click, move |dt: &mut Devtools, _| {
		send(dt, Request::Select(Some(id)));
	});
	let bars = (0..PREVIEW_BARS)
		.map(|i| {
			let bar = ui.create(Tag::I);
			ui.add_class(bar, "an-mini-bar");
			ui.style(bar)
				.set(stencil_ui::css::Property::Top, 1.0 + 5.0 * i as f32);
			ui.append(mini, bar);
			bar
		})
		.collect();
	Card { id, node, bars, cap, key: (usize::MAX, 0, false, false) }
}

/// Redraws `card` for `group` when what it shows changed.
fn paint_card(ui: &mut Ui<Devtools>, card: &mut Card, group: &Group, selected: bool) {
	let key = (group.effects.len(), group.span.to_bits(), selected, group.running);
	if card.key == key {
		return;
	}
	card.key = key;
	ui.toggle_class(card.node, "on", selected);
	ui.toggle_class(card.node, "running", group.running);
	ui.set_attr(card.node, "aria-selected", if selected { "true" } else { "false" });
	let n = group.effects.len();
	let what = if n == 1 {
		String::from("1 animation")
	} else {
		format!("{n} animations")
	};
	ui.set_attr(card.node, "title", format!("{what} · {}", ms_text(group.span)));
	ui.set_attr(card.node, "aria-label", format!("{what}, {}", ms_text(group.span)));
	ui.set_text(card.cap, &format!("{n} · {}", ms_text(group.span)));
	for (i, &bar) in card.bars.iter().enumerate() {
		let Some(e) = group.effects.get(i) else {
			ui.set_attr(bar, "hidden", true);
			continue;
		};
		ui.set_attr(bar, "hidden", false);
		ui.set_attr(bar, "data-kind", e.kind.key());
		let left = percent(e.offset + e.delay, group.span);
		let width = percent(e.shown_active(), group.span).max(3.0);
		ui.style(bar)
			.set(stencil_ui::css::Property::Left, Length::Percent(left.min(97.0)))
			.set(stencil_ui::css::Property::Width, Length::Percent(width));
	}
}

/// The playhead's time in `group`: wraps around the span while an
/// infinite effect repeats past it.
fn playhead(group: &Group) -> f64 {
	if group.infinite && group.time > group.span {
		group.time % group.span
	} else {
		group.time.min(group.span)
	}
}

/// `at` as a percentage of `span`.
fn percent(at: f64, span: f64) -> f32 {
	if span <= 0.0 {
		return 0.0;
	}
	((at / span).clamp(0.0, 1.0) * 100.0) as f32
}

/// A ruler step for `span` ms: 1, 2 or 5 × 10ⁿ ms, about six to a span.
fn tick_step(span: f64) -> f64 {
	let raw = (span / 6.0).max(1.0);
	let magnitude = 10f64.powf(raw.log10().floor());
	[1.0, 2.0, 5.0, 10.0]
		.into_iter()
		.map(|m| m * magnitude)
		.find(|step| *step >= raw)
		.unwrap_or(10.0 * magnitude)
}

/// One pooled row's elements and what they show.
pub struct Slot {
	/// The element link.
	label:  NodeId,
	/// The property or name.
	name:   NodeId,
	/// The delay line.
	delay:  NodeId,
	/// The active bar.
	bar:    NodeId,
	/// The progress inside it.
	fill:   NodeId,
	/// The iteration ticks' container.
	ticks:  NodeId,
	/// The effect it shows.
	effect: Option<stencil_ui::anim::AnimId>,
	/// The iterations its ticks were drawn for (`f64` bits).
	ticked: u64,
}

/// Fills rows from the shown group.
struct Rows<'a> {
	/// The group the timeline shows.
	group: &'a Group,
}

impl RowView<Devtools> for Rows<'_> {
	type Slot = Slot;

	fn create(&mut self, ui: &mut Ui<Devtools>, node: NodeId) -> Slot {
		ui.add_class(node, "an-row");
		ui.set_attr(node, "role", "listitem");
		let who = ui!(ui, node =>
			<div class="an-who">
				<button ref=label class="an-el dt-tag" title="Reveal in Elements"/>
				<span ref=name class="an-name"/>
			</div>
		);
		let track = ui!(ui, node =>
			<div class="an-track">
				<i ref=delay class="an-delay" aria-hidden="true"/>
				<span ref=bar class="an-span">
					<i ref=fill class="an-fill" aria-hidden="true"/>
					<span ref=ticks class="an-ticks" aria-hidden="true"/>
				</span>
			</div>
		);
		let label = who.label;
		ui.on(label, EventKind::PointerEnter, |dt: &mut Devtools, ev| {
			if let Some(node) = row_effect(dt, ev.current) {
				dt.send(crate::Request::Highlight(Some(Highlight::Node(node))));
			}
		});
		ui.on(label, EventKind::PointerLeave, |dt: &mut Devtools, _| {
			dt.send(crate::Request::Highlight(None));
		});
		ui.on(label, EventKind::Click, |dt: &mut Devtools, ev| {
			if let Some(node) = row_effect(dt, ev.current) {
				dt.send(crate::Request::Highlight(None));
				dt.reveal_node(node);
			}
		});
		Slot {
			label,
			name: who.name,
			delay: track.delay,
			bar: track.bar,
			fill: track.fill,
			ticks: track.ticks,
			effect: None,
			ticked: u64::MAX,
		}
	}

	fn fill(&mut self, ui: &mut Ui<Devtools>, node: NodeId, slot: &mut Slot, row: usize) {
		let Some(e) = self.group.effects.get(row) else {
			return;
		};
		let span = self.group.span;
		if slot.effect != Some(e.id) {
			slot.effect = Some(e.id);
			ui.set_text(slot.label, &e.label);
			ui.set_text(slot.name, &e.name);
			ui.set_attr(node, "data-kind", e.kind.key());
			ui.set_attr(node, "aria-label", format!("{} {}, {}", e.label, e.name, e.kind.label()));
			ui.set_attr(slot.bar, "title", describe(e));
		}
		let p = stencil_ui::css::Property::Left;
		let w = stencil_ui::css::Property::Width;
		ui.style(slot.delay)
			.set(p, Length::Percent(percent(e.offset, span)))
			.set(w, Length::Percent(percent(e.delay.max(0.0), span)));
		ui.set_attr(slot.delay, "hidden", e.delay <= 0.0);
		let active = e.shown_active();
		ui.style(slot.bar)
			.set(p, Length::Percent(percent(e.offset + e.delay, span)))
			.set(w, Length::Percent(percent(active, span)));
		let into = e.current - e.delay;
		let done = if active <= 0.0 || into <= 0.0 {
			0.0
		} else if e.iterations.is_finite() || into <= active {
			(into / active).min(1.0)
		} else {
			(into % active) / active
		};
		ui.style(slot.fill)
			.set(w, Length::Percent((done * 100.0) as f32));
		let iterations = e.shown_iterations();
		if slot.ticked != iterations.to_bits() {
			slot.ticked = iterations.to_bits();
			ui.clear_children(slot.ticks);
			let ticks = (iterations.ceil() as usize).saturating_sub(1);
			let ticks = if ticks > TICKS { 0 } else { ticks };
			for k in 1..=ticks {
				let tick = ui.create(Tag::I);
				ui.add_class(tick, "an-tick");
				ui.style(tick)
					.set(p, Length::Percent(((k as f64 / iterations) * 100.0) as f32));
				ui.append(slot.ticks, tick);
			}
		}
		ui.toggle_class(node, "paused", e.play == Play::Paused);
		ui.toggle_class(node, "done", matches!(e.play, Play::Finished | Play::Gone));
		ui.toggle_class(node, "gone", e.play == Play::Gone);
		ui.toggle_class(node, "infinite", !e.iterations.is_finite());
	}
}

/// A row bar's tooltip: `opacity · 200ms ease-out · delay 50ms · ×3
/// alternate · fill both`.
fn describe(e: &Effect) -> String {
	use std::fmt::Write as _;

	use stencil_ui::anim::{Direction, Fill};
	let mut out = format!("{} · {} {}", e.name, ms_text(e.duration), e.easing);
	if e.delay != 0.0 {
		let _ = write!(out, " · delay {}", ms_text(e.delay));
	}
	if e.iterations != 1.0 {
		if e.iterations.is_finite() {
			let _ = write!(out, " · ×{}", e.iterations);
		} else {
			out.push_str(" · ×∞");
		}
	}
	match e.direction {
		Direction::Normal => {},
		Direction::Reverse => out.push_str(" reverse"),
		Direction::Alternate => out.push_str(" alternate"),
		Direction::AlternateReverse => out.push_str(" alternate-reverse"),
	}
	match e.fill {
		Fill::None => {},
		Fill::Forwards => out.push_str(" · fill forwards"),
		Fill::Backwards => out.push_str(" · fill backwards"),
		Fill::Both => out.push_str(" · fill both"),
	}
	out
}
