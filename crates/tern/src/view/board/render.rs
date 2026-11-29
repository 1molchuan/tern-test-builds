//! A board block's DOM: the toolbar, the lanes (columns on the board,
//! sections in the list: one DOM that `board.css` lays out per view), their
//! cards, the inline editor, the details sheet and the state card.
//!
//! A sync does nothing while neither the board, the view's own state nor the
//! block changed ([`Shown`]). Lanes and cards keep their nodes by id across
//! syncs, so a moved card is the same node re-inserted, and [`glide`] glides
//! it (and the cards making room) from where it was.

use std::collections::HashMap;

use stencil_board::{Board, Card, CardId, Date, LaneId, Span};
use stencil_i18n::tr;
use stencil_kit::{
	FieldHandle, SearchField, Segmented, SegmentedHandle, SubmitPolicy, TextArea, motion,
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, EventKind, NodeId, ScrollBlock, Tag, Ui, anim::Fill, ui};

use super::{BoardView, Phase, Shown, drag, ops, ops::Edit, phone};
use crate::{
	session::{
		Pane,
		board::{BoardBlock, View},
	},
	view::{Tern, keymap::BoardChord},
};

/// What a lane without a heading (the cards above the file's first `##`)
/// is called.
pub(super) fn untitled() -> std::borrow::Cow<'static, str> {
	tr!("blocks.board.tasks")
}

/// How long a card glides to its new place (ms).
const GLIDE_MS: f64 = 240.0;

/// The toolbar's nodes.
pub(super) struct Bar {
	/// The file's folder.
	dir:                     NodeId,
	/// The file's name.
	name:                    NodeId,
	/// The location (both, titled with the full path).
	loc:                     NodeId,
	/// "New file" while the file doesn't exist yet.
	hint:                    NodeId,
	/// Open and done counts.
	count:                   NodeId,
	/// The filter's field.
	pub(super) filter:       NodeId,
	/// Search field chrome.
	pub(super) filter_field: FieldHandle,
	/// Hide done cards.
	hide:                    NodeId,
	/// Board or list.
	modes:                   SegmentedHandle,
}

/// One lane's nodes.
pub(super) struct LaneNodes {
	/// The lane.
	pub(super) id:    LaneId,
	/// `.bd-lane`.
	pub(super) root:  NodeId,
	/// `.bd-lh`, the header.
	pub(super) head:  NodeId,
	/// Its title.
	title:            NodeId,
	/// Its card count.
	count:            NodeId,
	/// `.bd-cards`, the cards.
	pub(super) cards: NodeId,
}

/// One card's nodes.
pub(super) struct CardNodes {
	/// `.bd-card`.
	pub(super) root: NodeId,
	/// The done circle.
	check:           NodeId,
	/// `.bd-cm`, the title and the chips.
	main:            NodeId,
	/// The title.
	title:           NodeId,
	/// The chips.
	meta:            NodeId,
	/// What it last showed.
	key:             Option<CardKey>,
	/// The phone's swipe actions are mounted under it ([`phone::dress`]).
	dressed:         bool,
}

/// What a card shows, to skip unchanged fills.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CardKey {
	/// Its text.
	text:     String,
	/// Done.
	done:     bool,
	/// Subtasks done and in all.
	subtasks: Option<(usize, usize)>,
	/// Notes besides the subtasks.
	notes:    bool,
	/// Today, which its due chip reads against.
	today:    Date,
}

/// The details sheet's nodes.
pub(super) struct Sheet {
	/// `.bd-sheet`.
	pub(super) root:  NodeId,
	/// "In <lane>".
	lane:             NodeId,
	/// The done circle.
	check:            NodeId,
	/// The title field (the card's whole line).
	title:            NodeId,
	/// The card page's wrapping title field: the title without its tags
	/// and due date ([`phone::title_text`]).
	ptitle:           NodeId,
	/// Tags and due date.
	pub(super) chips: NodeId,
	/// The subtasks to tick.
	pub(super) subs:  NodeId,
	/// The notes field.
	pub(super) notes: NodeId,
	/// What it last showed.
	shown:            Option<SheetKey>,
}

impl Sheet {
	/// The title field in use: the card page's on the phone, the line's
	/// otherwise.
	pub(super) const fn title_field(&self, phone: bool) -> NodeId {
		if phone { self.ptitle } else { self.title }
	}
}

/// What the details sheet shows, to skip unchanged fills.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SheetKey {
	/// The card.
	card:  CardId,
	/// Its title.
	text:  String,
	/// Done.
	done:  bool,
	/// Its notes.
	notes: String,
	/// Its subtasks.
	subs:  Vec<(bool, String)>,
	/// Its lane.
	lane:  Option<usize>,
	/// Shown as the phone's card page.
	phone: bool,
}

/// The inline editor mounted for an [`Edit`].
pub(super) struct Editor {
	/// What it edits.
	pub(super) edit:  Edit,
	/// The text field.
	pub(super) input: NodeId,
	/// A new card's or lane's draft (removed with the editor); `None` when
	/// the field sits in an existing card or lane header.
	draft:            Option<NodeId>,
}

/// Mounts board block `id`'s view into its pane body.
pub(super) fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, block: &BoardBlock) -> BoardView {
	let r = ui!(ui, body =>
		<div class="tn-board" role="region" aria-label={tr!("blocks.board.board")}
			on:pointerdown={move |app: &mut Tern, ev| super::pressed(app, id, ev)}>
			<div ref=bar class="bd-bar" aria-label={tr!("blocks.board.board")}>
				<span class="bd-ic" aria-hidden="true"><i:kanban/></span>
				<span ref=loc class="bd-loc"><span ref=dir class="bd-dir"/><span ref=name class="bd-name"/></span>
				<span ref=hint class="bd-hint" title={tr!("blocks.board.written_with_the_first_change")}>{tr!("blocks.board.new_file")}</span>
				<span class="bd-sp"/>
				<span ref=count class="bd-count"/>
				<div ref=filter_slot on:pointerdown={|_app: &mut Tern, ev| ev.stop()}/>
				<button ref=hide class="icon-btn bd-hb" aria-pressed="false"
					on:click={move |app: &mut Tern, _| super::chord_in(app, id, BoardChord::HideDone)}><i:eye-off/></button>
				<span ref=modes class="bd-modes"/>
				<button class="icon-btn bd-hb" aria-label={tr!("blocks.board.board_menu")} title={tr!("blocks.board.board")}
					on:click={move |app: &mut Tern, ev| super::more_menu(app, id, ev)}><i:more/></button>
			</div>
			<div ref=ph_chips class="bd-ph-chips" role="tablist" aria-label={tr!("blocks.board.lanes")}/>
			<div class="bd-main">
				<div ref=lanes class="bd-lanes" tabindex="0" role="list" aria-label={tr!("blocks.board.lanes")}
					on:pointerdown={move |app: &mut Tern, ev| drag::press(app, id, ev)}
					on:pointermove={move |app: &mut Tern, ev| drag::follow(app, id, ev)}
					on:pointerup={move |app: &mut Tern, ev| drag::release(app, id, ev)}
					on:keydown={move |app: &mut Tern, ev| drag::key(app, id, ev)}
					on:click={move |app: &mut Tern, ev| ops::click(app, id, ev)}
					on:dblclick={move |app: &mut Tern, ev| ops::double_click(app, id, ev)}>
					<div ref=empty/>
					<button ref=add_lane class="bd-add-lane" tabindex="-1"
						on:click={move |app: &mut Tern, _| super::chord_in(app, id, BoardChord::NewLane)}><i:plus/>{tr!("blocks.board.add_lane")}</button>
				</div>
				<aside ref=sheet class="bd-sheet" aria-label={tr!("blocks.board.card_details")}>
					<div class="bd-sh-head">
						<span ref=sh_lane class="bd-sh-lane"/>
						<span class="bd-sp"/>
						<button class="icon-btn bd-hb" title={tr!("blocks.board.close_esc")} aria-label={tr!("blocks.board.close_details")}
							on:click={move |app: &mut Tern, _| ops::close_details(app, id)}><i:x/></button>
					</div>
					<div class="bd-sh-body">
						<div class="bd-sh-top">
							<button ref=sh_check class="bd-ck" role="checkbox" aria-checked="false" aria-label={tr!("blocks.board.done")}
								on:click={move |app: &mut Tern, _| ops::toggle_details(app, id)}><i:check/></button>
							<input ref=sh_title class="bd-sh-title" type="text" spellcheck="true" aria-label={tr!("blocks.board.title")}
								on:keydown={move |app: &mut Tern, ev| ops::sheet_title_key(app, id, ev)}/>
							<textarea ref=sh_ptitle class="bd-ph-title" rows="1" spellcheck="true" aria-label={tr!("blocks.board.title")}
								on:keydown={move |app: &mut Tern, ev| ops::sheet_title_key(app, id, ev)}/>
						</div>
						<div ref=sh_chips class="bd-sh-chips"/>
						<div ref=sh_subs_l class="bd-ph-label"/>
						<div ref=sh_subs class="bd-sh-subs" role="group" aria-label={tr!("blocks.board.subtasks")}/>
						<div ref=sh_add class="bd-ph-add"/>
						<div class="bd-sh-label">{tr!("blocks.board.notes")}</div>
						<div ref=notes_slot class="bd-notes-slot"/>
					</div>
				</aside>
			</div>
			<div ref=state class="bd-state"/>
			<div ref=ghosts class="bd-ghosts" aria-hidden="true"/>
		</div>
	);
	let filter = SearchField::default()
		.label(tr!("blocks.board.filter_cards"))
		.placeholder(tr!("blocks.board.filter"))
		.on_input(move |app: &mut Tern, text| ops::filtered(app, id, text))
		.on_escape(move |app: &mut Tern| ops::clear_filter(app, id))
		.mount(ui, r.filter_slot);
	ui.add_class(filter.root, "bd-find");
	ui.on(filter.input, EventKind::KeyDown, move |app: &mut Tern, ev| {
		ops::filter_key(app, id, ev);
	});
	let notes = TextArea::default()
		.label(tr!("blocks.board.notes"))
		.placeholder(tr!("blocks.board.notes_in_markdown_lines_are_subtasks"))
		.submit_policy(SubmitPolicy::Never)
		.on_input(move |app: &mut Tern, _| ops::notes_typed(app, id))
		.mount(ui, r.notes_slot);
	ui.add_class(notes.input, "bd-sh-notes");
	ui.on(notes.input, EventKind::KeyDown, move |app: &mut Tern, ev| {
		ops::notes_key(app, id, ev);
	});
	stencil_kit::Toolbar::attach(ui, r.bar);
	let ph = phone::mount(ui, id, phone::Slots {
		root:   r.root,
		lanes:  r.lanes,
		chips:  r.ph_chips,
		subs_l: r.sh_subs_l,
		subs:   r.sh_subs,
		add:    r.sh_add,
	});
	ui.on(r.sh_title, EventKind::FocusOut, move |app: &mut Tern, _| {
		ops::commit_sheet_title(app, id);
	});
	ui.on(r.sh_ptitle, EventKind::Focus, move |app: &mut Tern, _| phone::title_focus(app, id));
	ui.on(r.sh_ptitle, EventKind::FocusOut, move |app: &mut Tern, _| phone::title_blur(app, id));
	ui.on(notes.input, EventKind::FocusOut, move |app: &mut Tern, _| ops::commit_notes(app, id));
	ui.on(r.lanes, EventKind::PointerCancel, move |app: &mut Tern, _| {
		phone::cancel(app, id);
		drag::cancel(app, id);
	});
	let modes = Segmented::default()
		.options(
			View::ALL
				.iter()
				.map(|v| (v.code().to_owned(), v.label().to_owned()))
				.collect(),
		)
		.value(block.view.code())
		.on_change(move |app: &mut Tern, value| {
			if let Some(view) = View::from_code(value) {
				app.session.set_board_view(id, view);
				if let Some(v) = app.stage.board_mut(id) {
					v.refocus = true;
					v.reveal = true;
				}
				app.render();
			}
		})
		.mount(ui, r.modes);
	ui.add_class(modes.root, "mode-seg");
	ui.set_attr(modes.root, "aria-label", tr!("blocks.board.show_as"));
	ui.set_attr(modes.root, "title", super::chord_title(BoardChord::SwitchView));
	let empty = stencil_kit::Empty::default()
		.icon(Icon::Kanban)
		.title(tr!("blocks.board.no_lanes_yet"))
		.body(tr!("blocks.board.lanes_are_the_file_s_headings_cards_are_the"))
		.skin(stencil_kit::EmptySkin {
			root: "bd-empty",
			icon: "bd-ring",
			title: "bd-empty-t",
			body: "bd-empty-s",
			actions: "bd-empty-acts",
			..Default::default()
		})
		.mount_into(ui, r.empty);
	ui!(ui, empty.actions =>
		<button class="btn" on:click={move |app: &mut Tern, _| ops::start_lanes(app, id)}>{tr!("blocks.board.todo_doing_done")}</button>
	);
	ui!(ui, empty.actions =>
		<button class="btn quiet" on:click={move |app: &mut Tern, _| super::chord_in(app, id, BoardChord::NewLane)}><i:plus/>{tr!("blocks.board.add_lane")}</button>
	);
	BoardView {
		id,
		root: r.root,
		bar: Bar {
			dir: r.dir,
			name: r.name,
			loc: r.loc,
			hint: r.hint,
			count: r.count,
			filter: filter.input,
			filter_field: filter,
			hide: r.hide,
			modes,
		},
		lanes_el: r.lanes,
		add_lane: r.add_lane,
		empty: r.empty,
		sheet: Sheet {
			root:   r.sheet,
			lane:   r.sh_lane,
			check:  r.sh_check,
			title:  r.sh_title,
			ptitle: r.sh_ptitle,
			chips:  r.sh_chips,
			subs:   r.sh_subs,
			notes:  notes.input,
			shown:  None,
		},
		state: r.state,
		ghosts: r.ghosts,
		lanes: Vec::new(),
		cards: HashMap::new(),
		owner: HashMap::new(),
		phase: Phase::Loading,
		board: Board::template(),
		history: stencil_board::History::new(),
		epoch: super::api::epoch(),
		doc: None,
		base: stencil_textbuf::Rope::new(),
		seen: 0,
		missing: false,
		unsaved: None,
		settled: crate::view::file::SaveState::Idle,
		stale: false,
		visible: Vec::new(),
		cursor: None,
		lane: 0,
		query: String::new(),
		edit: None,
		editor: None,
		details: None,
		notes_due: None,
		drag: None,
		folded: std::collections::HashSet::new(),
		rev: 0,
		edits: 0,
		shown: None,
		reveal: false,
		refocus: false,
		width: 0.0,
		phone: false,
		ph,
	}
}

/// Today in the window's time zone (due chips read against it).
pub(super) fn today() -> Date {
	let d = jiff::Zoned::now().date();
	Date {
		year:  i32::from(d.year()),
		month: d.month().unsigned_abs(),
		day:   d.day().unsigned_abs(),
	}
}

/// Brings block `id`'s view up to date with its board, its own state and
/// the block.
pub(super) fn sync_view(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::board).cloned() else {
		return;
	};
	let on_phone = crate::view::phone::on(app);
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.board_mut(id) else {
		return;
	};
	// A lifted card floats over the lanes until it lands: the lanes stay
	// as the drag arranged them.
	if view.drag.as_ref().is_some_and(drag::Drag::lifted) {
		return;
	}
	let key = Shown {
		rev:   view.rev,
		edits: view.edits,
		block: block.clone(),
		phase: view.phase.clone(),
		phone: on_phone,
	};
	if view.shown.as_ref() == Some(&key) {
		return;
	}
	view.shown = Some(key);
	view.phone = on_phone;
	let _span = tracing::trace_span!("board_render", id).entered();
	view.visible = shown_cards(&view.board, &block, &view.query);
	keep_cursor(view);
	sync_bar(ui, view, &block);
	sync_state(ui, view, &block);
	if view.phase != Phase::Ready {
		return;
	}
	let today = today();
	sync_editor(ui, view);
	sync_lanes(ui, view, today);
	sync_sheet(ui, view, today);
	if view.phone {
		phone::sync(ui, view, &block);
	}
	if std::mem::take(&mut view.reveal) {
		let node = view
			.cursor
			.and_then(|c| view.cards.get(&c))
			.map(|n| n.root)
			.or_else(|| view.lanes.get(view.lane).map(|l| l.root));
		if let Some(node) = node {
			ui.scroll_into_view(node, ScrollBlock::Nearest);
		}
	}
	let editing = view.editor.as_ref().map(|e| e.input);
	if let Some(input) = editing.filter(|&i| ui.focused() != Some(i)) {
		ui.focus(input);
	} else if std::mem::take(&mut view.refocus) && editing.is_none() {
		ui.focus(view.lanes_el);
	}
}

/// The cards each lane shows: those matching the filter, done ones only
/// while they aren't hidden.
fn shown_cards(board: &Board, block: &BoardBlock, query: &str) -> Vec<Vec<CardId>> {
	let query = query.trim();
	board
		.lanes
		.iter()
		.map(|lane| {
			lane
				.cards
				.iter()
				.filter(|c| !(block.hide_done && c.done()) && (query.is_empty() || c.matches(query)))
				.map(|c| c.id)
				.collect()
		})
		.collect()
}

/// Keeps the cursor on a shown card: a hidden or removed one gives way to
/// its lane's nearest shown card; the lane stays in range.
fn keep_cursor(view: &mut BoardView) {
	let lanes = view.board.lanes.len();
	view.lane = view.lane.min(lanes.saturating_sub(1));
	let Some(cursor) = view.cursor else {
		return;
	};
	if let Some((lane, _)) = view.shown_at(cursor) {
		view.lane = lane;
		return;
	}
	let (lane, at) = view.board.find(cursor).unwrap_or((view.lane, 0));
	view.lane = lane.min(lanes.saturating_sub(1));
	let near = view.board.lanes.get(view.lane).and_then(|l| {
		let shown = view.visible.get(view.lane)?;
		// The first shown card after it, else the last one before it.
		l.cards[at.min(l.cards.len())..]
			.iter()
			.chain(l.cards[..at.min(l.cards.len())].iter().rev())
			.find(|c| shown.contains(&c.id))
			.map(|c| c.id)
	});
	view.cursor = near;
}

/// The toolbar: location, counts, hide-done, the view switch.
fn sync_bar(ui: &mut Ui<Tern>, view: &BoardView, block: &BoardBlock) {
	let bar = &view.bar;
	let dir = block
		.path
		.parent()
		.map_or_default(|p| format!("{}/", crate::session::display_path(p)));
	ui.set_text(bar.dir, &dir);
	ui.set_text(bar.name, block.name());
	ui.set_attr(bar.loc, "title", block.path.to_string_lossy().into_owned());
	ui.toggle_class(bar.hint, "on", view.phase == Phase::Ready && view.missing);
	let (open, done) = view.board.counts();
	let shown: usize = view.visible.iter().map(Vec::len).sum();
	let count = if !view.query.trim().is_empty() {
		format!("{shown} of {}", open + done)
	} else if block.hide_done && done > 0 {
		tr!("blocks.board.open_open_done_done_hidden", open = open, done = done)
	} else {
		tr!("blocks.board.open_open_done_done", open = open, done = done)
	};
	ui.set_text(bar.count, &count);
	ui.toggle_class(bar.hide, "on", block.hide_done);
	ui.set_attr(bar.hide, "aria-pressed", if block.hide_done { "true" } else { "false" });
	ui.set_attr(bar.hide, "title", super::chord_title(BoardChord::HideDone));
	ui.set_attr(bar.hide, "aria-label", BoardChord::HideDone.label());
	bar.modes.set_value(ui, block.view.code());
	if ui.focused() != Some(bar.filter) && ui.input_value(bar.filter) != view.query {
		bar.filter_field.set_value(ui, &view.query);
	}
	// The phone reads the board top to bottom: lane sections.
	ui.toggle_class(view.root, "list", block.view == View::List || view.phone);
	ui.toggle_class(view.root, "phone", view.phone);
	ui.toggle_class(view.root, "filtering", !view.query.is_empty());
	ui.set_attr(view.root, "aria-label", tr!("blocks.board.board_name", name = block.name()));
}

/// The card over the body while the board can't show: loading (skeleton
/// lanes) or failed (the reason, Retry, Open as Markdown).
fn sync_state(ui: &mut Ui<Tern>, view: &BoardView, block: &BoardBlock) {
	let card = view.state;
	ui.clear_children(card);
	ui.toggle_class(view.root, "noted", view.phase != Phase::Ready);
	let id = view.id;
	match &view.phase {
		Phase::Ready => {},
		Phase::Loading => {
			let r = ui!(ui, card => <div class="bd-skel" aria-label={tr!("blocks.board.loading")}/>);
			for cards in [3, 2, 1] {
				let lane = ui!(ui, r.root => <div class="bd-skel-lane"><i class="bd-skel-h"/></div>);
				for _ in 0..cards {
					ui!(ui, lane.root => <i class="bd-skel-card"/>);
				}
			}
		},
		Phase::Failed(reason) => {
			let title = tr!("blocks.board.couldn_t_read_name", name = block.name());
			let reason = reason.clone();
			let empty = Component::mount(
				stencil_kit::Empty::default()
					.kind(stencil_kit::EmptyKind::Error)
					.icon(Icon::Warn)
					.title(title)
					.body(reason)
					.skin(stencil_kit::EmptySkin {
						root: "bd-card-state",
						icon: "bd-ring",
						title: "bd-empty-t",
						body: "bd-state-err",
						actions: "bd-empty-acts",
						..Default::default()
					}),
				ui,
				card,
			);
			if let Some(icon) = ui.children(empty.root).first().copied() {
				ui.add_class(icon, "bad");
			}
			ui!(ui, empty.actions =>
				<button class="btn" on:click={move |app: &mut Tern, _| ops::retry(app, id)}>{tr!("blocks.board.retry")}</button>
			);
			ui!(ui, empty.actions =>
				<button class="btn quiet" on:click={move |app: &mut Tern, _| super::chord_in(app, id, BoardChord::OpenMarkdown)}>{tr!("blocks.board.open_as_markdown")}</button>
			);
		},
	}
}

/// Mounts the inline editor the view's edit asks for (and unmounts the one
/// it replaces).
fn sync_editor(ui: &mut Ui<Tern>, view: &mut BoardView) {
	if view.editor.as_ref().map(|e| e.edit) == view.edit {
		return;
	}
	if let Some(old) = view.editor.take() {
		if let Some(draft) = old.draft {
			ui.remove(draft);
		} else {
			if let Some(host) = ui.parent(old.input).and_then(|p| ui.closest(p, ".editing")) {
				ui.remove_class(host, "editing");
			}
			ui.remove(old.input);
		}
	}
	let Some(edit) = view.edit else {
		return;
	};
	let id = view.id;
	let field = |ui: &mut Ui<Tern>, parent: NodeId, label: &str, value: &str| {
		let r = ui!(ui, parent =>
			<input class="bd-edit" type="text" spellcheck="true" autocomplete="off"
				on:keydown={move |app: &mut Tern, ev| ops::editor_key(app, id, ev)}/>
		);
		ui.set_attr(r.root, "aria-label", label.to_owned());
		ui.set_input_value(r.root, value);
		ui.select_input(r.root);
		ui.on(r.root, EventKind::FocusOut, move |app: &mut Tern, _| ops::editor_blur(app, id));
		r.root
	};
	let (input, draft) = match edit {
		Edit::Card(card) => {
			let (Some(nodes), Some(text)) =
				(view.cards.get(&card), view.board.card(card).map(|c| c.text.clone()))
			else {
				view.edit = None;
				return;
			};
			ui.add_class(nodes.root, "editing");
			let input = field(ui, nodes.main, &tr!("blocks.board.card_title"), &text);
			ui.insert_before(nodes.main, input, Some(nodes.title));
			(input, None)
		},
		Edit::New { .. } => {
			let r = ui!(ui, view.ghosts =>
				<div class="bd-card draft editing"><span class="bd-ck" aria-hidden="true"/><div ref=main class="bd-cm"/></div>
			);
			(field(ui, r.main, &tr!("blocks.board.new_card"), ""), Some(r.root))
		},
		Edit::Lane(lane) => {
			let (Some(nodes), Some(title)) =
				(view.lanes.get(lane), view.board.lanes.get(lane).map(|l| l.title.clone()))
			else {
				view.edit = None;
				return;
			};
			let title = title.unwrap_or_default();
			ui.add_class(nodes.head, "editing");
			let input = field(ui, nodes.head, &tr!("blocks.board.lane_title"), &title);
			ui.insert_before(nodes.head, input, Some(nodes.title));
			(input, None)
		},
		Edit::NewLane(_) => {
			let r = ui!(ui, view.ghosts =>
				<section class="bd-lane draft"><header ref=head class="bd-lh editing"/><div class="bd-cards"/></section>
			);
			(field(ui, r.head, &tr!("blocks.board.new_lane"), ""), Some(r.root))
		},
	};
	view.editor = Some(Editor { edit, input, draft });
}

/// The lanes and their cards in the board's order, the drafts among them,
/// the selection marked.
fn sync_lanes(ui: &mut Ui<Tern>, view: &mut BoardView, today: Date) {
	let mut old = std::mem::take(&mut view.lanes);
	let draft = view.editor.as_ref().and_then(|e| Some((e.edit, e.draft?)));
	let mut order = Vec::with_capacity(view.board.lanes.len() + 2);
	for lane in &view.board.lanes {
		let nodes = match old.iter().position(|n| n.id == lane.id) {
			Some(at) => old.swap_remove(at),
			None => mount_lane(ui, view.lanes_el, lane.id),
		};
		order.push(nodes.root);
		view.lanes.push(nodes);
	}
	if let Some((Edit::NewLane(at), host)) = draft {
		order.insert(at.min(order.len()), host);
	}
	order.push(view.add_lane);
	order.push(view.empty);
	if ui.children(view.lanes_el) != order.as_slice() {
		for node in order {
			ui.append(view.lanes_el, node);
		}
	}
	ui.toggle_class(view.root, "bare", view.board.lanes.is_empty());
	let done_lane = view.board.done_lane();
	let lanes = view.board.lanes.len();
	let dragged = view.drag.as_ref().map(drag::Drag::card);
	let mut seen: Vec<CardId> = Vec::new();
	for (l, lane) in view.board.lanes.iter().enumerate() {
		let nodes = &view.lanes[l];
		let shown = &view.visible[l];
		let title = match &lane.title {
			Some(title) => std::borrow::Cow::Borrowed(title.as_str()),
			None => untitled(),
		};
		ui.set_text(nodes.title, &title);
		ui.toggle_class(nodes.title, "untitled", lane.title.is_none());
		// A plain checklist (one lane, no heading) needs no section header.
		ui.toggle_class(nodes.root, "solo", lanes == 1 && lane.title.is_none());
		ui.set_text(nodes.count, shown.len().format_into(&mut std::fmt::NumBuffer::new()));
		ui.toggle_class(nodes.root, "done-lane", done_lane == Some(l));
		ui.toggle_class(nodes.root, "folded", view.folded.contains(&lane.id));
		ui.toggle_class(nodes.root, "cur", view.cursor.is_none() && view.lane == l);
		ui.toggle_class(nodes.root, "vacant", shown.is_empty());
		ui.set_attr(
			nodes.root,
			"aria-label",
			tr!("blocks.board.title_count_cards", title = &title, count = shown.len()),
		);
		let mut kids = Vec::with_capacity(shown.len() + 1);
		for &card in shown {
			let Some(c) = lane.cards.iter().find(|c| c.id == card) else {
				continue;
			};
			seen.push(card);
			let entry = view.cards.entry(card).or_insert_with(|| {
				let n = mount_card(ui, nodes.cards);
				view.owner.insert(n.root, card);
				n
			});
			fill_card(ui, entry, c, today);
			if view.phone && !entry.dressed {
				phone::dress(ui, entry.root);
				entry.dressed = true;
			}
			ui.toggle_class(entry.root, "cur", view.cursor == Some(card));
			if dragged != Some(card) {
				kids.push(entry.root);
			}
		}
		if let Some((Edit::New { lane: at_lane, at }, host)) = draft
			&& at_lane == l
		{
			kids.insert(at.min(kids.len()), host);
		}
		if ui.children(nodes.cards) != kids.as_slice() {
			for node in kids {
				ui.append(nodes.cards, node);
			}
		}
	}
	let gone = view
		.cards
		.extract_if(|c, _| !seen.contains(c) && dragged != Some(*c));
	for (_, nodes) in gone {
		view.owner.remove(&nodes.root);
		ui.remove(nodes.root);
	}
	// Lanes that went go last: removing one frees the cards still in it, and
	// a re-read file numbers its lanes anew, so a lane's cards often live on
	// in another lane's section (moved into it above).
	for lane in old {
		ui.remove(lane.root);
	}
}

/// Mounts lane `lane`'s section into `parent` (placed by the caller; its
/// buttons act through the lanes' delegated click, `ops::click`).
fn mount_lane(ui: &mut Ui<Tern>, parent: NodeId, lane: LaneId) -> LaneNodes {
	let r = ui!(ui, parent =>
		<section class="bd-lane" role="listitem">
			<header ref=head class="bd-lh">
				<button class="icon-btn bd-fold" tabindex="-1" aria-label={tr!("blocks.board.fold_section")}><i:chev/></button>
				<span ref=title class="bd-lt"/>
				<span ref=count class="bd-ln"/>
				<span class="bd-ldone" title={tr!("blocks.board.done_lane_cards_moved_here_are_marked_done")}><i:check/></span>
				<span class="bd-sp"/>
				<button class="icon-btn bd-lb bd-lplus" tabindex="-1" aria-label={tr!("blocks.board.new_card_at_the_top")}
					title={tr!("blocks.board.new_card_at_the_top")}><i:plus/></button>
				<button class="icon-btn bd-lb bd-lmore" tabindex="-1" aria-label={tr!("blocks.board.lane_menu")} title={tr!("blocks.board.lane")}><i:more/></button>
			</header>
			<div ref=cards class="bd-cards" role="list"/>
			<button class="bd-add" tabindex="-1"><i:plus/>{tr!("blocks.board.add_card")}</button>
		</section>
	);
	LaneNodes {
		id:    lane,
		root:  r.root,
		head:  r.head,
		title: r.title,
		count: r.count,
		cards: r.cards,
	}
}

/// Mounts an empty card into `parent`.
fn mount_card(ui: &mut Ui<Tern>, parent: NodeId) -> CardNodes {
	let r = ui!(ui, parent =>
		<div class="bd-card" role="listitem">
			<button ref=check class="bd-ck" role="checkbox" aria-checked="false" tabindex="-1" aria-label={tr!("blocks.board.done")}><i:check/></button>
			<div ref=main class="bd-cm">
				<div ref=title class="bd-ct"/>
				<div ref=meta class="bd-cmeta"/>
			</div>
		</div>
	);
	CardNodes {
		root:    r.root,
		check:   r.check,
		main:    r.main,
		title:   r.title,
		meta:    r.meta,
		dressed: false,
		key:     None,
	}
}

/// Shows `card` in `nodes`: its title, chips and done state (only what
/// changed).
fn fill_card(ui: &mut Ui<Tern>, nodes: &mut CardNodes, card: &Card, today: Date) {
	let key = CardKey {
		text: card.text.clone(),
		done: card.done(),
		subtasks: card.subtasks(),
		notes: card.has_notes(),
		today,
	};
	if nodes.key.as_ref() == Some(&key) {
		return;
	}
	let meta = card.meta();
	ui.clear_children(nodes.title);
	title_spans(ui, nodes.title, &meta.spans);
	ui.toggle_class(nodes.title, "untitled", meta.spans.is_empty());
	if meta.spans.is_empty() {
		ui.append_text(nodes.title, &tr!("blocks.board.untitled"));
	}
	ui.clear_children(nodes.meta);
	chips(ui, nodes.meta, &meta.tags, meta.due, today);
	if let Some((done, all)) = key.subtasks {
		let chip = chip(
			ui,
			nodes.meta,
			"bd-subs",
			Some(stencil_tern_icons::Icon::ListChecks),
			&tr!("blocks.board.done_all", done = done, all = all),
		);
		ui.toggle_class(chip, "all", done == all);
		ui.set_attr(
			chip,
			"title",
			tr!("blocks.board.done_of_all_subtasks_done", done = done, all = all),
		);
	}
	if key.notes {
		let chip = chip(ui, nodes.meta, "bd-notes", Some(stencil_tern_icons::Icon::Note), "");
		ui.set_attr(chip, "title", tr!("blocks.board.has_notes"));
		ui.set_attr(chip, "aria-label", tr!("blocks.board.has_notes"));
	}
	let any = !ui.children(nodes.meta).is_empty();
	ui.toggle_class(nodes.root, "has-meta", any);
	ui.toggle_class(nodes.root, "done", key.done);
	ui.set_attr(nodes.check, "aria-checked", if key.done { "true" } else { "false" });
	ui.set_attr(
		nodes.check,
		"title",
		if key.done {
			tr!("blocks.board.mark_open_space")
		} else {
			tr!("blocks.board.mark_done_space")
		},
	);
	ui.set_attr(nodes.root, "aria-label", card.text.clone());
	nodes.key = Some(key);
}

/// Appends `spans` to `parent`: text, inline code, links (their text; the
/// address is the title).
fn title_spans(ui: &mut Ui<Tern>, parent: NodeId, spans: &[Span]) {
	for span in spans {
		match span {
			Span::Text(text) => {
				ui.append_text(parent, text);
			},
			Span::Code(code) => {
				let node = ui.create(Tag::Code);
				ui.append_text(node, code);
				ui.append(parent, node);
			},
			Span::Link { text, url } => {
				let node = ui.create(Tag::Span);
				ui.add_class(node, "bd-link");
				ui.set_attr(node, "title", url.clone());
				ui.append_text(node, text);
				ui.append(parent, node);
			},
		}
	}
}

/// Appends a chip (`class`, an optional glyph, `text`) to `parent`.
fn chip(
	ui: &mut Ui<Tern>,
	parent: NodeId,
	class: &str,
	icon: Option<stencil_tern_icons::Icon>,
	text: &str,
) -> NodeId {
	let mut chip = stencil_kit::Chip::default().label(text).class("bd-chip");
	if let Some(icon) = icon {
		chip = chip.icon(icon);
	}
	let node = Component::mount(chip, ui, parent).root;
	ui.add_class(node, class);
	node
}

/// Appends tag chips and the due chip to `parent`.
fn chips(ui: &mut Ui<Tern>, parent: NodeId, tags: &[String], due: Option<Date>, today: Date) {
	for tag in tags {
		let node = chip(ui, parent, "bd-tag", None, tag);
		ui.set_attr(node, "title", tr!("blocks.board.tag_2", tag = stencil_i18n::Arg::display(&tag)));
	}
	if let Some(due) = due {
		let node =
			chip(ui, parent, "bd-due", Some(stencil_tern_icons::Icon::Clock), &due_label(due, today));
		let days = days(due) - days(today);
		ui.toggle_class(node, "late", days < 0);
		ui.toggle_class(node, "today", days == 0);
		ui.toggle_class(node, "soon", (1..=2).contains(&days));
		ui.set_attr(
			node,
			"title",
			tr!("blocks.board.due_due", due = stencil_i18n::Arg::display(&due)),
		);
	}
}

/// Days since 1970-01-01 (proleptic Gregorian; Howard Hinnant's
/// `days_from_civil`).
fn days(d: Date) -> i64 {
	let y = i64::from(d.year) - i64::from(d.month <= 2);
	let era = y.div_euclid(400);
	let yoe = y - era * 400;
	let m = i64::from(d.month);
	let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(d.day) - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	era * 146_097 + doe - 719_468
}

/// How a due chip names `due`: Today, Tomorrow, Yesterday, else `Oct 5`
/// (with the year when it isn't this one).
pub(super) fn due_label(due: Date, today: Date) -> String {
	const MONTHS: [&str; 12] =
		["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
	match days(due) - days(today) {
		0 => tr!("blocks.board.today").into_owned(),
		1 => tr!("blocks.board.tomorrow").into_owned(),
		-1 => tr!("blocks.board.yesterday").into_owned(),
		_ => {
			let month = MONTHS[usize::from(due.month.clamp(1, 12)) - 1];
			if due.year == today.year {
				format!("{month} {}", due.day)
			} else {
				format!("{month} {}, {}", due.day, due.year)
			}
		},
	}
}

/// The details sheet: open over the selected card while it exists; fields
/// being typed in keep their text.
fn sync_sheet(ui: &mut Ui<Tern>, view: &mut BoardView, today: Date) {
	let card = view.details.and_then(|c| view.board.card(c));
	ui.toggle_class(view.root, "sheeted", card.is_some());
	let Some(card) = card else {
		view.sheet.shown = None;
		return;
	};
	let notes = view.board.notes(card.id);
	let subs = card.subtask_list();
	let key = SheetKey {
		card:  card.id,
		text:  card.text.clone(),
		done:  card.done(),
		notes: notes.clone(),
		subs:  subs.clone(),
		lane:  view.board.find(card.id).map(|(l, _)| l),
		phone: view.phone,
	};
	if view.sheet.shown.as_ref() == Some(&key) {
		return;
	}
	let same_card = view.sheet.shown.as_ref().is_some_and(|s| s.card == card.id);
	let sheet = &view.sheet;
	let lane = view
		.board
		.find(card.id)
		.and_then(|(l, _)| view.board.lanes[l].title.clone())
		.unwrap_or_else(|| untitled().into_owned());
	ui.set_text(sheet.lane, &tr!("blocks.board.in_lane", lane = stencil_i18n::Arg::display(&lane)));
	let done = card.done();
	ui.set_attr(sheet.check, "aria-checked", if done { "true" } else { "false" });
	ui.toggle_class(sheet.root, "done", done);
	let field = sheet.title_field(view.phone);
	if !(same_card && ui.focused() == Some(field)) {
		if view.phone {
			ui.remove_class(field, "src");
			ui.set_input_value(field, &phone::plain(card));
		} else {
			ui.set_input_value(field, &card.text);
		}
	}
	if !(same_card && ui.focused() == Some(sheet.notes)) {
		// The card page lists the subtasks above the notes: its notes
		// field holds the rest.
		let shown = if view.phone {
			phone::prose(&notes)
		} else {
			notes
		};
		ui.set_input_value(sheet.notes, &shown);
	}
	if !same_card {
		ui.toggle_class(sheet.root, "ph-push", view.phone);
	}
	if view.phone {
		phone::fill_page(ui, view, card.id, &lane, today);
		view.sheet.shown = Some(key);
		return;
	}
	ui.clear_children(sheet.chips);
	let meta = card.meta();
	chips(ui, sheet.chips, &meta.tags, meta.due, today);
	ui.clear_children(sheet.subs);
	let id = view.id;
	for (n, (done, text)) in subs.iter().enumerate() {
		let r = ui!(ui, sheet.subs =>
			<button class="bd-sub" role="checkbox"
				on:click={move |app: &mut Tern, _| ops::toggle_subtask(app, id, n)}>
				<span class="bd-ck" aria-hidden="true"><i:check/></span>
				<span ref=lbl class="lbl"/>
			</button>
		);
		ui.set_text(r.lbl, text);
		ui.set_attr(r.root, "aria-checked", if *done { "true" } else { "false" });
		ui.toggle_class(r.root, "done", *done);
	}
	view.sheet.shown = Some(key);
}

/// Runs `change`, then glides the cards of block `id` it moved (`only`:
/// just that one) from where they were; returns what `change` returns.
pub(super) fn glide<R>(
	app: &mut Tern,
	id: u64,
	only: Option<CardId>,
	change: impl FnOnce(&mut Tern) -> R,
) -> R {
	let Some(root) = app.stage.board(id).map(|v| v.root) else {
		return change(app);
	};
	let cards = move |app: &Tern| -> Vec<(CardId, NodeId)> {
		app.stage.board(id).map_or_default(|v| {
			v.cards
				.iter()
				.filter(|&(c, _)| only.is_none_or(|o| o == *c))
				.map(|(&c, n)| (c, n.root))
				.collect()
		})
	};
	let timing = motion::timing(GLIDE_MS, motion::OUT, Fill::None);
	motion::flip_children(app, root, cards, change, timing)
}

/// The cards a [`Flight`] carries.
#[derive(Clone, Copy, Debug)]
enum Flying {
	/// This card alone.
	Only(CardId),
	/// Every card but this one (the one held in a drag).
	AllBut(CardId),
}

/// What a [`fly`] carries and the spring it rides.
#[derive(Clone, Copy, Debug)]
pub(super) struct Flight {
	/// The cards that travel.
	cards:    Flying,
	/// The spring's duration (s).
	duration: f64,
	/// The spring's bounce (0: none).
	bounce:   f64,
}

impl Flight {
	/// `card` alone on the bouncy spring (.5 s, bounce .3): the phone's
	/// Move sheet.
	pub(super) const fn card(card: CardId) -> Self {
		Self { cards: Flying::Only(card), duration: 0.5, bounce: 0.3 }
	}

	/// Every card but the `held` one on the smooth spring (.4 s, no
	/// bounce): a dragged card's slot moving, so the lanes make room rather
	/// than jump.
	pub(super) const fn around(held: CardId) -> Self {
		Self { cards: Flying::AllBut(held), duration: 0.4, bounce: 0.0 }
	}
}

/// Runs `change`, then has the cards of block `id` that `flight` carries
/// travel from where they were to where `change` left them on its spring.
pub(super) fn fly(app: &mut Tern, id: u64, flight: Flight, change: impl FnOnce(&mut Tern)) {
	let Some(root) = app.stage.board(id).map(|v| v.root) else {
		change(app);
		return;
	};
	let cards = move |app: &Tern| -> Vec<(CardId, NodeId)> {
		app.stage.board(id).map_or_default(|v| {
			v.cards
				.iter()
				.filter(|&(c, _)| match flight.cards {
					Flying::Only(card) => *c == card,
					Flying::AllBut(held) => *c != held,
				})
				.map(|(&c, n)| (c, n.root))
				.collect()
		})
	};
	let spring =
		stencil_kit::motion::fling::SpringParams::from_duration(flight.duration, flight.bounce);
	motion::flip_keyed(
		app,
		motion::FlipSpace::Container { node: root, stay_hidden: true },
		cards,
		|app, _| change(app),
		motion::FlipMotion::Spring((spring.k, spring.c), Fill::Backwards),
		|_, _| {},
	);
}
