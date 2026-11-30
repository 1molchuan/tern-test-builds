//! Caret-anchored completion lists with host-owned matching and insertion.
//!
//! A composer can detect `@`, build [`ListboxRow`]s from its file source,
//! mount a list at the caret and route editor keys through [`Completion::key`].
//! The host applies accepted mentions; the popup never takes editor focus.
//!
//! ```ignore
//! let rows = files.iter().map(|name| ListboxRow {
//!     label: name.clone(), ..Default::default()
//! }).collect::<Vec<_>>();
//! let popup = Completion::mount(ui, "mentions", "Mentions", &rows, caret,
//!     |composer, i| composer.insert_mention(i),
//!     |composer, i| composer.preview_mention(i));
//! ```

use std::{
	marker::PhantomData,
	rc::Rc,
	sync::atomic::{AtomicU64, Ordering},
};

use stencil_ui::{
	Event, EventKind, InlineStyle, Key, NodeId, ScrollBlock, Tag, Ui,
	css::Property as P,
	gfx::Rect,
	placement::{Side, place},
	ui,
};

/// A row callback shared by every row of the list.
type RowAction<A> = Rc<dyn Fn(&mut A, usize)>;

use super::{
	ListboxQuery, ListboxReveal, ListboxRow, ListboxRowNodes, ListboxRowStyle, list_jump,
	render_listbox_row,
};

/// Default maximum number of mounted rows.
pub const LIMIT: usize = 80;
const WIDTH: f32 = 380.0;
const HEIGHT: f32 = 260.0;
const GAP: f32 = 4.0;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Result of routing an editor key to a completion list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyOutcome {
	/// The editor should handle this key.
	Ignored,
	/// Select this row.
	Select(usize),
	/// Accept this row.
	Accept(usize),
	/// Dismiss the popup.
	Dismiss,
}

/// Pointer handling for a completion list.
pub enum CompletionPointer {
	/// Prevent pointer presses from taking editor focus.
	KeepFocus,
	/// Leave pointer handling to the host.
	Host,
}

/// A mounted completion list with host-owned callbacks.
pub struct Completion<A> {
	root:    NodeId,
	list:    NodeId,
	doc:     NodeId,
	rows:    Vec<ListboxRowNodes>,
	ids:     Vec<String>,
	list_id: String,
	anchor:  Option<NodeId>,
	sel:     usize,
	marker:  PhantomData<fn(&mut A)>,
}

impl<A: 'static> Completion<A> {
	/// Mounts rows at the viewport caret with the default cap.
	pub fn mount(
		ui: &mut Ui<A>,
		class: &str,
		label: &str,
		rows: &[ListboxRow],
		caret: Rect,
		pick: impl Fn(&mut A, usize) + 'static,
		hover: impl Fn(&mut A, usize) + 'static,
	) -> Self {
		Self::mount_capped(ui, class, label, rows, caret, LIMIT, pick, hover)
	}

	/// Mounts rows at the viewport caret with a caller-selected cap.
	pub fn mount_capped(
		ui: &mut Ui<A>,
		class: &str,
		label: &str,
		rows: &[ListboxRow],
		caret: Rect,
		max_rows: usize,
		pick: impl Fn(&mut A, usize) + 'static,
		hover: impl Fn(&mut A, usize) + 'static,
	) -> Self {
		Self::mount_with_pointer(
			ui,
			class,
			label,
			rows,
			caret,
			max_rows,
			pick,
			hover,
			CompletionPointer::KeepFocus,
		)
	}

	/// Mounts a capped list with host-selected pointer handling.
	pub fn mount_with_pointer(
		ui: &mut Ui<A>,
		class: &str,
		label: &str,
		rows: &[ListboxRow],
		caret: Rect,
		max_rows: usize,
		pick: impl Fn(&mut A, usize) + 'static,
		hover: impl Fn(&mut A, usize) + 'static,
		pointer: CompletionPointer,
	) -> Self {
		let body = ui.body();
		let completion = Self::mount_in(ui, body, class, label, rows, max_rows, pick, hover, pointer);
		let z = ui.zoom_of(completion.root);
		let bounds = Rect { x: 0.0, y: 0.0, w: ui.viewport.w, h: ui.viewport.h };
		let p =
			place(caret, [z.window(WIDTH), z.window(HEIGHT)].into(), bounds, GAP, 8.0, Side::Below);
		ui.set_style(
			completion.root,
			InlineStyle::new()
				.with(P::Left, z.local(p.x))
				.with(P::Top, z.local(p.y))
				.with(P::MaxHeight, z.local(p.max_h)),
		);
		completion
	}

	/// Mounts a capped list inside a host-owned container without positioning
	/// it.
	pub fn mount_in(
		ui: &mut Ui<A>,
		parent: NodeId,
		class: &str,
		label: &str,
		rows: &[ListboxRow],
		max_rows: usize,
		pick: impl Fn(&mut A, usize) + 'static,
		hover: impl Fn(&mut A, usize) + 'static,
		pointer: CompletionPointer,
	) -> Self {
		let r = ui!(ui, parent =>
			<div class="cmpl" role="listbox" aria-label={label.to_owned()}>
				<div ref=list class="cmpl-list"/>
				<div ref=doc class="cmpl-doc"/>
			</div>
		);
		if matches!(pointer, CompletionPointer::KeepFocus) {
			ui.on(r.root, EventKind::PointerDown, |_app: &mut A, ev| {
				ev.prevent();
				ev.stop();
			});
		}
		ui.add_class(r.root, class);
		ui.on(r.list, EventKind::Wheel, |_app: &mut A, ev| ev.stop());
		let list_id = format!("cmpl-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed));
		ui.set_attr(r.root, "id", list_id.clone());
		let mut nodes = Vec::with_capacity(rows.len().min(max_rows));
		let mut ids = Vec::with_capacity(rows.len().min(max_rows));
		let pick: RowAction<A> = Rc::new(pick);
		let hover: RowAction<A> = Rc::new(hover);
		let mut group = "";
		for (i, row) in rows.iter().take(max_rows).enumerate() {
			if row.group != group {
				group = &row.group;
				if !group.is_empty() {
					let heading = ui.create(Tag::Div);
					ui.add_class(heading, "cmpl-group");
					ui.append_text(heading, group);
					ui.append(r.list, heading);
				}
			}
			let n = render_listbox_row(
				ui,
				r.list,
				row,
				row.marks.as_deref().unwrap_or_default(),
				&ListboxRowStyle { class: "cmpl-row", lead_class: "cmpl-ic", active: i == 0 },
			);
			ui.add_class(n.label, "cmpl-w");
			let id = format!("{list_id}-option-{i}");
			ui.set_attr(n.root, "id", id.clone());
			let pick = Rc::clone(&pick);
			ui.on(n.root, EventKind::Click, move |app: &mut A, _| pick(app, i));
			let hover = Rc::clone(&hover);
			ui.on(n.root, EventKind::PointerMove, move |app: &mut A, _| hover(app, i));
			nodes.push(n);
			ids.push(id);
		}
		if rows.len() > max_rows {
			let more = stencil_i18n::tr!("completion.more", count = rows.len() - max_rows);
			ui!(ui, r.list => <div class="cmpl-more">{more}</div>);
		}
		let mut completion = Self {
			root: r.root,
			list: r.list,
			doc: r.doc,
			rows: nodes,
			ids,
			list_id,
			anchor: None,
			sel: 0,
			marker: PhantomData,
		};
		if let Some(anchor) = ui.focused() {
			completion.attach_anchor(ui, anchor);
		}
		completion
	}

	/// Connects a focused input or custom editor node to this popup.
	pub fn attach_anchor(&mut self, ui: &mut Ui<A>, anchor: NodeId) {
		if let Some(old) = self
			.anchor
			.filter(|old| *old != anchor && ui.contains(*old))
		{
			ui.remove_attr(old, "aria-controls");
			ui.remove_attr(old, "aria-activedescendant");
			ui.set_attr(old, "aria-expanded", "false");
		}
		self.anchor = Some(anchor);
		ui.set_attr(anchor, "aria-controls", self.list_id.clone());
		ui.set_attr(anchor, "aria-expanded", "true");
		if let Some(id) = self.ids.get(self.sel) {
			ui.set_attr(anchor, "aria-activedescendant", id.clone());
		} else {
			ui.remove_attr(anchor, "aria-activedescendant");
		}
	}

	/// Returns the popup root for host composition.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Returns a mounted option's parts (root, lead, label, detail) for
	/// host-provided row decoration.
	pub fn row(&self, i: usize) -> Option<ListboxRowNodes> {
		self.rows.get(i).copied()
	}

	/// Returns the list container for host-provided loading or empty children.
	pub const fn status_slot(&self) -> NodeId {
		self.list
	}

	/// Returns the leading slot for a row, making it available to custom
	/// content.
	pub fn lead_slot(&self, ui: &mut Ui<A>, i: usize) -> Option<NodeId> {
		let lead = self.rows.get(i)?.lead;
		ui.remove_attr(lead, "hidden");
		Some(lead)
	}

	/// Interprets unmodified navigation, accept and dismiss keys.
	pub fn key(&self, event: &Event) -> KeyOutcome {
		if event.mods.shift || event.mods.primary || event.mods.secondary || event.mods.alt {
			return KeyOutcome::Ignored;
		}
		if matches!(event.key, Some(Key::Up | Key::Down | Key::PageUp | Key::PageDown))
			&& let Some(index) = list_jump(event, self.sel, self.rows.len(), ListboxQuery::NonEmpty)
		{
			return KeyOutcome::Select(index);
		}
		match event.key {
			Some(Key::Enter | Key::Tab) if !self.rows.is_empty() => KeyOutcome::Accept(self.sel),
			Some(Key::Escape) => KeyOutcome::Dismiss,
			_ => KeyOutcome::Ignored,
		}
	}

	/// Returns the selected row index.
	pub const fn sel(&self) -> usize {
		self.sel
	}

	/// Selects a row and optionally reveals it; returns whether it changed.
	pub fn select(&mut self, ui: &mut Ui<A>, i: usize, reveal: ListboxReveal) -> bool {
		if i >= self.rows.len() || i == self.sel {
			return false;
		}
		ui.set_attr(self.rows[self.sel].root, "aria-selected", "false");
		ui.remove_class(self.rows[self.sel].root, "sel");
		ui.set_attr(self.rows[i].root, "aria-selected", "true");
		ui.add_class(self.rows[i].root, "sel");
		self.sel = i;
		if let Some(anchor) = self.anchor {
			ui.set_attr(anchor, "aria-activedescendant", self.ids[i].clone());
		}
		if matches!(reveal, ListboxReveal::Nearest) {
			ui.scroll_into_view(self.rows[i].root, ScrollBlock::Nearest);
		}
		true
	}

	/// Computes a wrapped single-step or clamped page-step target.
	pub fn step_to(&self, by: isize) -> usize {
		let len = isize::try_from(self.rows.len())
			.unwrap_or(isize::MAX)
			.max(1);
		let at = isize::try_from(self.sel).unwrap_or(0) + by;
		let to = if by.abs() == 1 {
			at.rem_euclid(len)
		} else {
			at.clamp(0, len - 1)
		};
		usize::try_from(to).unwrap_or(0)
	}

	/// Shows a documentation line, or hides it when text is absent.
	pub fn set_doc(&self, ui: &mut Ui<A>, text: Option<&str>) {
		ui.toggle_class(self.doc, "on", text.is_some());
		ui.set_text(self.doc, text.unwrap_or(""));
	}

	/// Disconnects the editor and unmounts the list.
	pub fn remove(self, ui: &mut Ui<A>) {
		if let Some(anchor) = self.anchor.filter(|anchor| ui.contains(*anchor)) {
			ui.remove_attr(anchor, "aria-controls");
			ui.remove_attr(anchor, "aria-activedescendant");
			ui.set_attr(anchor, "aria-expanded", "false");
		}
		ui.remove(self.root);
	}
}
