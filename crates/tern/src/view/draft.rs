//! The draft editor: chat drafts and structured strings in Tern's file view.
//!
//! ⌃G ([`Command::EditDraft`]) in a pane whose program draws a composer it
//! lets Tern edit (omp's: `edit` events, [`stencil_surface::View::draft`]),
//! or the composer's expand button ([`stencil_surface::Output::EditDraft`]),
//! opens its draft as Markdown source in a [`FileView`] over the tab, where
//! and as a glimpse stands ([`super::glimpse::RECT`], `.tn-gl-scrim`, the
//! file block's chrome), the caret where the composer had it, in sight.
//! omp's own ⌃G (the draft in `$EDITOR` in the pty) never runs while it
//! can: the key is Tern's then, and the program's again without one.
//!
//! Drafts are not panes: nothing can keep them beside, in a tab or in
//! picture in picture. Esc, ⌃G again or a press outside sends a composer draft
//! back in one `edit` event (the whole draft, the caret where it was left here,
//! [`stencil_surface::View::redraft`]) and give the composer's pane the
//! keys. Pasted text the program sends whole opens as that text, as omp's
//! own ⌃G hands it to `$EDITOR`; it goes back as text. Other attachments
//! stay the program's, a chip living on while its label (`📷 #1`) does:
//! here the labels are pills, a peek shows one under the pointer, the foot
//! holds a strip of the composer's chips, and pictures or files pasted or
//! dropped here are attached by the program ([`attach`]). Structured values
//! use the same plain-text file view and apply only the value on dismissal.
//! Discard closes either kind without applying the draft.
//!
//! Its view is the [`BLOCK`] of the window's editor host
//! (`view/file/editor_host.rs`, `code_host.rs`).
//!
//! [`Command::EditDraft`]: super::commands::Command::EditDraft

use std::borrow::Cow;

use serde_json::{Value, json};
use stencil_code::{DocMut, Document, FileMeta, Kind, MenuContext, Mode};
use stencil_editor::{
	ContextCommand, EditorHost, EditorMut, FileAction, FileView, Load, Position, Prefs, Status,
	context_command,
	data::outline::{OutlineView, ValueDraft, save_value},
};
use stencil_i18n::tr;
use stencil_kit::{AttachedPopover, Kbd, MenuItem};
use stencil_tern_icons::Icon;
use stencil_textbuf::{Bias, Rope, Selection};
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, Key, NodeId, Ui,
	css::{Length, Property},
	ui,
};

pub use self::attach::{atom_hover, paste, poll};
use super::{Tern, glimpse};

mod attach;

/// The draft editor's block id in the editor host (reserved, as
/// [`super::quicklook::BLOCK`] is).
pub const BLOCK: u64 = u64::MAX - 5;
/// The name its view gives the text (its grammar, its location).
const NAME: &str = "Draft";

/// The draft editor's view state.
#[derive(Default)]
pub struct DraftEditor {
	/// Its `.tn-gl-scrim`.
	scrim:   NodeId,
	/// The draft being edited.
	open:    Option<Open>,
	/// Its pictures' decoders' channel.
	decoder: attach::Decoder,
}

/// A draft being edited.
struct Open {
	/// The pane the draft originated from.
	pane:     u64,
	/// The composer to update on dismissal, or `None` for a structured value.
	composer: Option<Composer>,
	/// Its `.tn-pane.tn-draft`.
	root:     NodeId,
	/// The editor.
	view:     FileView,
	/// The text being edited.
	doc:      Document,
	/// Its light dismiss.
	layer:    Option<AttachedPopover>,
	/// A hidden owner has already requested dismissal after stage sync.
	hidden:   bool,
	/// Its attachments.
	att:      attach::Attach,
}

/// The composer node and its text and caret before editing.
struct Composer {
	node: String,
	was:  (String, usize),
}

/// The shared glimpse shell for a scratch file view.
struct Card {
	root:  NodeId,
	body:  NodeId,
	foot:  NodeId,
	strip: NodeId,
}

/// Mounts the scrim into the stage.
pub fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	app.draft.scrim = ui!(ui, stage => <div class="tn-gl-scrim" aria-hidden="true"/>).root;
}

/// Whether the draft editor is open.
pub const fn is_open(app: &Tern) -> bool {
	app.draft.open.is_some()
}

/// The mode of the draft editor holding keyboard focus; `None` when it is
/// closed or the keys are elsewhere.
pub fn focused(app: &Tern) -> Option<Mode> {
	let open = app.draft.open.as_ref()?;
	open.view.contains_focus(&app.ui).then(|| open.view.mode())
}

/// Whether ⌃G is the draft editor's: it is open, or the focused grid's
/// composer holds a draft to open.
pub fn applies(app: &Tern) -> bool {
	composer_open(app)
		|| super::composer::focused_grid(app).is_some_and(|id| draft(app, id).is_some())
}

/// Whether [`toggle`] does anything (the palette offers it): the editor is
/// open, or the focused pane's composer holds a draft.
pub fn available(app: &Tern) -> bool {
	composer_open(app)
		|| app
			.session
			.focus_id()
			.is_some_and(|id| draft(app, id).is_some())
}

fn composer_open(app: &Tern) -> bool {
	app.draft
		.open
		.as_ref()
		.is_some_and(|o| o.composer.is_some())
}

/// The structured value editor has focus, rather than the file behind it.
pub fn value_focused(app: &Tern) -> bool {
	app.draft
		.open
		.as_ref()
		.is_some_and(|o| o.composer.is_none() && o.view.contains_focus(&app.ui))
}

/// ⌃G: puts an open draft back in its composer, else opens the focused
/// pane's.
pub fn toggle(app: &mut Tern) {
	if composer_open(app) {
		close(app);
	} else if let Some(id) = app.session.focus_id() {
		open(app, id);
	}
}

/// Pane `pane`'s composer draft, when its live surface has one to edit.
fn draft(app: &Tern, pane: u64) -> Option<stencil_surface::Draft> {
	let term = app.session.pane(pane)?.term.as_ref()?;
	let surface = term.screen().surfaces().live()?;
	app.stage
		.surfaces(pane)?
		.live(term)?
		.draft(&app.ui, surface)
}

/// Opens pane `pane`'s composer draft in the editor; false when it has
/// none or the editor is open already.
pub fn open(app: &mut Tern, pane: u64) -> bool {
	if is_open(app) {
		return false;
	}
	let Some(draft) = draft(app, pane) else {
		return false;
	};
	super::menus::close(app);
	let program = app
		.session
		.pane(pane)
		.map_or_default(crate::session::Pane::label);
	let waker = EditorHost::waker(app);
	let name = tr!("stage.draft.draft");
	let label = tr!("stage.draft.draft_program", name = &name, program = program.as_str());
	let card = mount_card(app, &name, &program, label.into(), Header::Composer);
	let mut att = attach::Attach::new(card.foot, card.strip, draft.attachments);
	let unfold = att.unfold(&draft.text);
	let mut text = draft.text;
	unfold.apply_to_string(&mut text);
	let caret = unfold.map(draft.cursor, Bias::Before);
	let size = text.len() as u64;
	let meta = FileMeta::new(
		format!("{NAME}.md"),
		Kind::Markdown,
		size,
		stencil_textbuf::encoding::Meta::default(),
		false,
	);
	let doc = Document::new(Rope::from(text.as_str()), meta, &waker);
	let view = mount_file(app, &card, &doc, String::from(NAME), caret, Mode::Source);
	present(app, Open {
		pane,
		composer: Some(Composer { node: draft.node, was: (text, caret) }),
		root: card.root,
		view,
		doc,
		layer: None,
		hidden: false,
		att,
	});
	true
}

/// Opens a structured value in the same file view as the Ctrl+G editor.
pub fn open_value(app: &mut Tern, pane: u64, draft: ValueDraft) -> bool {
	if is_open(app) {
		return false;
	}
	super::menus::close(app);
	let ValueDraft { title, path, text, stored, caret, read_only } = draft;
	let file = app
		.session
		.pane(pane)
		.map_or_default(crate::session::Pane::label);
	let header = if read_only.is_some() {
		Header::ReadOnly
	} else {
		Header::Value
	};
	let mut meta = FileMeta::new("", Kind::Code, text.len() as u64, stored, false);
	meta.read_only = read_only;
	let doc = Document::new(text, meta, &EditorHost::waker(app));
	let card = mount_card(app, &title, &file, title.clone(), header);
	let view = mount_file(app, &card, &doc, path, caret, Mode::Text);
	let att = attach::Attach::new(card.foot, card.strip, Vec::new());
	present(app, Open {
		pane,
		composer: None,
		root: card.root,
		view,
		doc,
		layer: None,
		hidden: false,
		att,
	});
	true
}

/// Header controls reflect where editing results go.
enum Header {
	Composer,
	Value,
	ReadOnly,
}

fn mount_card(
	app: &mut Tern,
	title: &str,
	detail: &str,
	label: Cow<'static, str>,
	header: Header,
) -> Card {
	let composer = matches!(header, Header::Composer);
	let editable = !matches!(header, Header::ReadOnly);
	let stage = app.stage.root();
	let ui = &mut app.ui;
	let r = ui!(ui, stage =>
		<section class="tn-pane file glimpse headed on tn-float-card tn-draft" class:tn-value={!composer} role="dialog"
			aria-label={label}>
			<header class="tn-head" on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}>
				<span ref=glyph class="tn-glyph" aria-hidden="true"/>
				<span class="tn-title">{title}</span>
				<span class="tn-cwd">{detail}</span>
				<span class="tn-sp"/>
				<button ref=discard class="btn sm quiet tn-draft-discard" type="button" hidden={!editable}
					on:click={|app: &mut Tern, _: &mut Event| {
						if shut(app, Exit::Discard) { app.render(); }
					}}>{tr!("stage.annotate.discard")}</button>
			</header>
			<div ref=body class="tn-body"/>
			<footer ref=foot class="tn-gl-foot tn-draft-foot">
				<div ref=strip class="tn-draft-strip" role="list" aria-label={tr!("stage.draft.attachments")}/>
				<span class="tn-draft-hint">{tr!("stage.draft.click_outside_or_press")}<Kbd key="esc"/>{tr!("stage.draft.to_put_it_back_in_the_composer")}</span>
			</footer>
			<div class="tn-draft-edge" aria-hidden="true"/>
		</section>
	);
	let icon = if composer { Icon::Markdown } else { Icon::File };
	icon.mount(ui, r.glyph);
	if !editable {
		ui.remove(r.discard);
	}
	if matches!(header, Header::Value) {
		ui.on_capture(r.root, EventKind::KeyDown, |app: &mut Tern, ev| {
			if ev.key == Some(Key::Enter) && (ev.mods.primary || ev.mods.secondary) {
				ev.prevent();
				ev.stop();
				close(app);
			}
		});
	}
	let crate::layout::Rect { x, y, w, h } = glimpse::RECT;
	ui.set_style(
		r.root,
		InlineStyle::new()
			.with(Property::Left, Length::Percent(x * 100.0))
			.with(Property::Top, Length::Percent(y * 100.0))
			.with(Property::Width, Length::Percent(w * 100.0))
			.with(Property::Height, Length::Percent(h * 100.0)),
	);
	Card { root: r.root, body: r.body, foot: r.foot, strip: r.strip }
}

fn mount_file(
	app: &mut Tern,
	card: &Card,
	doc: &Document,
	path: String,
	caret: usize,
	mode: Mode,
) -> FileView {
	let waker = EditorHost::waker(app);
	let prefs = prefs(app, doc.meta.kind);
	let y = app.ui.rect(app.stage.root()).h * glimpse::RECT.h / 3.0;
	let ui = &mut app.ui;
	let mut view = FileView::mount(ui, card.body, BLOCK, doc.meta.kind, mode, false, waker);
	let status = Status {
		path,
		note: true,
		load: Load::Ready,
		size: Some(doc.meta.size),
		read_only: doc.meta.read_only.clone(),
		..Status::default()
	};
	view.status(ui, &status, ui.now);
	view.set_prefs(ui, Some(doc), prefs);
	let at = Position { selection: Selection::caret(caret), top: caret, y };
	view.restore(ui, Some(doc), at);
	view.focus(ui);
	view
}

fn present(app: &mut Tern, mut open: Open) {
	let root = open.root;
	let composer = open.composer.is_some();
	open.layer = Some(dismissible(&mut app.ui, root));
	app.ui.add_class(app.draft.scrim, "on");
	app.draft.open = Some(open);
	if composer {
		attach::start(app, root);
	}
	facts(app);
	app.render();
}

fn dismissible(ui: &mut Ui<Tern>, root: NodeId) -> AttachedPopover {
	super::card::dismissible(
		ui,
		root,
		None,
		|app| {
			close(app);
		},
		|app| {
			close(app);
		},
	)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
	Apply,
	Discard,
}

/// Applies or discards the draft, then removes its overlay. A rejected
/// source edit stays open, including after an outside press.
fn shut(app: &mut Tern, exit: Exit) -> bool {
	let Some(mut open) = app.draft.open.take() else {
		return false;
	};
	if let Some(layer) = open.layer.take() {
		layer.close(&mut app.ui);
	}
	if exit == Exit::Apply
		&& open.composer.is_none()
		&& !open.doc.read_only()
		&& let Err(error) = save_value(app, open.pane, &open.doc.text)
	{
		// Light dismiss takes its registration before calling back.
		open.layer = Some(dismissible(&mut app.ui, open.root));
		open.view.focus(&mut app.ui);
		app.draft.open = Some(open);
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			&tr!("files_carly.file_editor_host.save"),
			&error,
		);
		return false;
	}
	attach::close(&mut app.ui, &mut open.att);
	let pane = open.pane;
	let from_composer = open.composer.is_some();
	let composer = open
		.composer
		.take()
		.filter(|_| exit == Exit::Apply)
		.map(|composer| {
			let text = open.doc.text.to_string();
			let caret = open
				.view
				.position(&mut app.ui, &open.doc)
				.map_or(text.len(), |p| p.selection.head);
			(composer, text, caret)
		});
	open.view.reset(&mut app.ui);
	if app.ui.contains(open.root) {
		app.ui.remove(open.root);
	}
	let scrim = app.draft.scrim;
	app.ui.remove_class(scrim, "on");
	if !from_composer {
		let focused = app.session.focus_id() == Some(pane);
		let Tern { ui, stage, .. } = app;
		if let Some(view) = stage.file_mut(pane) {
			if let Some(outline) = view
				.data_mut()
				.and_then(stencil_editor::data::DataView::outline_mut)
			{
				outline.dismiss_expanded(ui);
			}
			if focused {
				view.focus(ui);
			}
		}
		return true;
	}
	if let Some((composer, text, caret)) = composer
		&& (text.as_str(), caret) != (composer.was.0.as_str(), composer.was.1)
	{
		let Tern { ui, session, stage, .. } = app;
		let told = session
			.pane_mut(pane)
			.and_then(|p| p.term.as_mut())
			.zip(stage.surfaces_mut(pane))
			.is_some_and(|(term, (_, views))| views.redraft(ui, term, &composer.node, &text, caret));
		if !told {
			tracing::debug!(pane, "draft editor closed: its composer is gone");
		}
	}
	if app.session.focus_id() == Some(pane) {
		let Tern { ui, stage, .. } = app;
		if let Some(grid) = stage.grid_mut(pane) {
			grid.focus(ui);
		}
		super::composer::publish(app);
	}
	true
}

/// Applies the draft and dismisses its editor; a rejected edit stays open.
pub fn close(app: &mut Tern) -> bool {
	if !shut(app, Exit::Apply) {
		return false;
	}
	app.render();
	true
}

/// Closes the editor once its pane left the stage (gone, or its tab
/// hidden); at the end of `stage::sync`, before the grid takes focus.
pub fn sync(app: &mut Tern) {
	let Some(open) = app.draft.open.as_mut() else {
		return;
	};
	let pane = open.pane;
	let composer = open.composer.is_some();
	let shown = app
		.stage
		.pane_root(pane)
		.is_some_and(|root| !app.ui.has_class(root, "off"));
	let active_value = || {
		app.stage
			.file(pane)
			.and_then(FileView::data)
			.and_then(stencil_editor::data::DataView::outline)
			.is_some_and(OutlineView::has_expanded)
	};
	if !composer && !active_value() {
		shut(app, Exit::Discard);
	} else if shown {
		open.hidden = false;
		if composer {
			attach::sync(app);
		}
	} else if composer {
		shut(app, Exit::Apply);
	} else if !open.hidden {
		open.hidden = true;
		let root = open.root;
		// Applying a source edit can render; let this stage sync finish first.
		app.ui.after(0.0, move |app: &mut Tern| {
			if app
				.draft
				.open
				.as_ref()
				.is_some_and(|o| o.root == root && o.hidden)
			{
				close(app);
			}
		});
	}
}

/// Advances the editor's view (caret blink, highlighting, background
/// work); whether it needs frames.
pub fn tick(app: &mut Tern, window: bool) -> bool {
	let now = app.ui.now;
	let Tern { ui, draft, .. } = app;
	draft
		.open
		.as_mut()
		.is_some_and(|open| open.view.tick(ui, Some(&mut open.doc), now, window))
}

/// Fits the editor's view to the frame's layout ([`FileView::fit`]).
pub fn fit(app: &mut Tern) {
	let Tern { ui, draft, .. } = app;
	if let Some(open) = draft.open.as_mut() {
		open.view.fit(ui, Some(&open.doc));
	}
}

/// The editor's view and text, for
/// [`EditorHost::editor`](stencil_editor::EditorHost::editor).
pub fn editor(app: &mut Tern) -> Option<EditorMut<'_, Tern>> {
	let Tern { ui, draft, .. } = app;
	let open = draft.open.as_mut()?;
	Some(EditorMut { ui, view: &mut open.view, doc: Some(DocMut::from(&mut open.doc)) })
}

/// The pane the draft came from (links in it open from there).
pub fn owner(app: &Tern) -> Option<u64> {
	app.draft.open.as_ref().map(|o| o.pane)
}

/// The editor's text settings, choosing wrap for its contents' kind.
fn prefs(app: &mut Tern, kind: Kind) -> Prefs {
	let settings = &app.session.settings;
	let scale = app.ui.scale;
	let row = crate::profile::row_height(&mut app.ui.fonts, settings, settings.font_size, scale);
	Prefs {
		font: settings.font_size,
		line_height: row / f32::from(settings.font_size),
		cell_width: settings.adjust_cell_width,
		wrap: if kind == Kind::Markdown {
			settings.files.wrap_prose
		} else {
			settings.files.wrap_code
		},
		line_numbers: settings.files.line_numbers,
		sticky_scroll: false,
		font_ligatures: settings.files.font_ligatures,
		cursor: settings.cursor.style(settings.cursor.editors),
		ime: settings.editor_ime,
		vim_mode: settings.files.vim_mode,
		..Prefs::default()
	}
}

/// The draft's text changed: the toolbar's facts and the attachments'
/// strip follow it, a peek goes.
pub fn edited(app: &mut Tern) {
	facts(app);
	if composer_open(app) {
		attach::edited(app);
	}
}

/// The toolbar's facts (line and column) follow the caret and the text.
pub fn facts(app: &mut Tern) {
	let Tern { ui, draft, .. } = app;
	if let Some(open) = draft.open.as_mut() {
		let facts = open.view.summary();
		open.view.set_facts(ui, &facts);
	}
}

/// Opens the file editor's line/column location field.
pub fn focus_goto(app: &mut Tern) {
	if let Some(open) = app.draft.open.as_ref() {
		open.view.focus_goto(&mut app.ui);
	}
}

/// Moves the caret to 0-based `line`, `col` (a `:line` link in the draft).
pub fn goto(app: &mut Tern, line: u32, col: u32) {
	let Tern { ui, draft, .. } = app;
	if let Some(open) = draft.open.as_mut() {
		open.view.goto(ui, &open.doc, line, col);
	}
}

/// The view's mode control (Source or Rendered).
pub fn mode(app: &mut Tern, mode: Mode) {
	let Tern { ui, draft, .. } = app;
	let Some(open) = draft.open.as_mut() else {
		return;
	};
	if open.composer.is_none() && mode != Mode::Text {
		return;
	}
	open.view.set_mode(ui, Some(&open.doc), mode);
	open.view.focus(ui);
	facts(app);
	app.render();
}

/// A toolbar or menu action: wrap and the modes apply; a draft has no file
/// for the rest.
pub fn action(app: &mut Tern, what: FileAction) {
	match what {
		FileAction::Close => {
			close(app);
		},
		FileAction::Save => {
			close(app);
		},
		FileAction::Show(m) => mode(app, m),
		FileAction::ToggleWrap => {
			let Some(kind) = app.draft.open.as_ref().map(|o| o.doc.meta.kind) else {
				return;
			};
			let files = &mut app.session.settings.files;
			let wrap = if kind == Kind::Markdown {
				&mut files.wrap_prose
			} else {
				&mut files.wrap_code
			};
			*wrap = !*wrap;
			app.session.save_settings();
			let prefs = prefs(app, kind);
			let Tern { ui, draft, .. } = app;
			if let Some(open) = draft.open.as_mut() {
				open.view.set_prefs(ui, Some(&open.doc), prefs);
			}
			app.render();
		},
		_ => {},
	}
}

/// The editor's menus at viewport (`x`, `y`): the text's edit actions, or
/// the `⋯` menu's modes and wrap.
pub fn menu(app: &mut Tern, x: f32, y: f32, at: &MenuContext) {
	use super::commands::Command;
	let Some(open) = app.draft.open.as_ref() else {
		return;
	};
	let edit = |label: &str, icon: Icon, keys: &str, what: ContextCommand| {
		MenuItem::new(label)
			.lead(icon)
			.sub(super::menus::spelled(keys))
			.on_click(move |app: &mut Tern| {
				context_command(app, BLOCK, what);
				app.render();
			})
	};
	let (items, invoker) = match at {
		MenuContext::Text { selection, read_only, .. } => {
			let mut items = Vec::new();
			if *selection {
				if !*read_only {
					items.push(edit(
						&tr!("stage.draft.cut"),
						Icon::Scissors,
						"cmd+x",
						ContextCommand::Cut,
					));
				}
				items.push(edit(
					&tr!("stage.draft.copy"),
					Command::Copy.icon(),
					"cmd+c",
					ContextCommand::Copy,
				));
			}
			if !*read_only {
				items.push(edit(
					&tr!("stage.draft.paste"),
					Command::Paste.icon(),
					"cmd+v",
					ContextCommand::Paste,
				));
			}
			items.push(edit(
				&tr!("stage.draft.select_all"),
				Icon::Selection,
				"cmd+a",
				ContextCommand::SelectAll,
			));
			if *selection {
				items.push(MenuItem::separator());
				items.push(edit(
					&tr!("stage.draft.use_selection_for_find"),
					Icon::Search,
					"cmd+e",
					ContextCommand::FindSelection,
				));
			}
			(items, None)
		},
		MenuContext::More { invoker } => {
			let file = &app.session.settings.files;
			let mut items = Vec::new();
			let wraps = if open.composer.is_some() {
				let current = open.view.mode();
				let show = |label: &str, m: Mode| {
					MenuItem::new(label)
						.radio(current == m)
						.on_click(move |app: &mut Tern| mode(app, m))
				};
				items.extend([
					show(&tr!("stage.draft.source"), Mode::Source),
					show(&tr!("stage.draft.rendered"), Mode::Rendered),
					MenuItem::separator(),
				]);
				file.wrap_prose
			} else {
				file.wrap_code
			};
			items.push(
				MenuItem::new(tr!("stage.draft.wrap_lines"))
					.checked(wraps)
					.on_click(|app: &mut Tern| action(app, FileAction::ToggleWrap)),
			);
			(items, *invoker)
		},
		_ => return,
	};
	match invoker {
		Some(invoker) => {
			super::menus::toggle_at(app, invoker, x, y, items);
		},
		None => {
			super::menus::open_at(app, x, y, items);
		},
	}
}

/// What the control protocol's `state` says of it: the pane, the text, the
/// caret (bytes) and the attachments ([`attach::state`]).
pub fn state(app: &mut Tern) -> Value {
	let Tern { ui, draft, .. } = app;
	let Some(open) = draft.open.as_mut() else {
		return Value::Null;
	};
	let caret = open.view.position(ui, &open.doc).map(|p| p.selection.head);
	json!({
		"pane": open.pane,
		"node": open.composer.as_ref().map(|c| &c.node),
		"text": open.doc.text.to_string(),
		"caret": caret,
		"mode": open.view.mode().name(),
		"focused": open.view.contains_focus(ui),
		"attachments": attach::state(ui, &open.att),
	})
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Key, KeyPress, Modifiers};

	use super::*;

	/// ⌃G in a shell (no composer, no draft) stays the program's: the
	/// window neither keeps it nor opens anything.
	#[test]
	fn ctrl_g_reaches_a_program_without_a_draft() {
		let dir = tempfile::tempdir().expect("tmp");
		let settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let session = crate::session::Session::new(settings, dir.path().to_path_buf(), true);
		let mut app = Tern::new(session);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		let id = app.session.focus_id().expect("a pane");
		let input = app.stage.grid(id).expect("its grid").input();
		app.ui.focus(input);
		let ctrl = Modifiers { secondary: true, ..Modifiers::default() };
		let press = KeyPress::new(Key::Char('g'), ctrl);
		assert!(!applies(&app), "no draft to edit");
		assert!(!crate::view::keys::kept(&app, &press), "the program gets ⌃G");
		toggle(&mut app);
		assert!(!is_open(&app));
	}
}
