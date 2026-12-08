//! The draft editor: a chat composer's draft in Tern's Markdown editor.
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
//! It is no file: nothing saves it, nothing asks before it closes, and it
//! offers no keeping beside, in a tab or in picture in picture. Esc, its ×,
//! ⌃G again or a press outside it put the text back in the composer in one
//! `edit` event (the whole draft, the caret where it was left here,
//! [`stencil_surface::View::redraft`]) and give the composer's pane the
//! keys. Pasted text the program sends whole opens as that text, as omp's
//! own ⌃G hands it to `$EDITOR`; it goes back as text. Other attachments
//! stay the program's, a chip living on while its label (`📷 #1`) does:
//! here the labels are pills, a peek shows one under the pointer, the foot
//! holds a strip of the composer's chips, and pictures or files pasted or
//! dropped here are attached by the program ([`attach`]).
//!
//! Its view is the [`BLOCK`] of the window's editor host
//! (`view/file/editor_host.rs`, `code_host.rs`).
//!
//! [`Command::EditDraft`]: super::commands::Command::EditDraft

use serde_json::{Value, json};
use stencil_code::{DocMut, Document, FileMeta, Kind, MenuContext, Mode};
use stencil_editor::{
	ContextCommand, EditorHost, EditorMut, FileAction, FileView, Load, Position, Prefs, Status,
	context_command,
};
use stencil_i18n::tr;
use stencil_kit::{AttachedPopover, Kbd, MenuItem};
use stencil_tern_icons::Icon;
use stencil_textbuf::{Bias, Rope, Selection};
use stencil_ui::{
	Event, InlineStyle, NodeId,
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
	/// The pane whose composer it came from.
	pane:  u64,
	/// The composer editor's node id ([`stencil_surface::Draft::node`]).
	node:  String,
	/// The text and caret it opened with (pasted text unfolded): a close
	/// changing neither tells the program nothing.
	was:   (String, usize),
	/// Its `.tn-pane.tn-draft`.
	root:  NodeId,
	/// The editor.
	view:  FileView,
	/// The text being edited.
	doc:   Document,
	/// Its light dismiss.
	layer: Option<AttachedPopover>,
	/// Its attachments.
	att:   attach::Attach,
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
	is_open(app) || super::composer::focused_grid(app).is_some_and(|id| draft(app, id).is_some())
}

/// Whether [`toggle`] does anything (the palette offers it): the editor is
/// open, or the focused pane's composer holds a draft.
pub fn available(app: &Tern) -> bool {
	is_open(app)
		|| app
			.session
			.focus_id()
			.is_some_and(|id| draft(app, id).is_some())
}

/// ⌃G: puts an open draft back in its composer, else opens the focused
/// pane's.
pub fn toggle(app: &mut Tern) {
	if !close(app)
		&& let Some(id) = app.session.focus_id()
	{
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
	let prefs = prefs(app);
	let stage = app.stage.root();
	// The caret a third of the way down the editor, as a jump shows it.
	let y = app.ui.rect(stage).h * glimpse::RECT.h / 3.0;
	let now = app.ui.now;
	let name = tr!("stage.draft.draft");
	let label = tr!("stage.draft.draft_program", name = &name, program = program.as_str());
	let ui = &mut app.ui;
	let r = ui!(ui, stage =>
		<section class="tn-pane file glimpse headed on tn-float-card tn-draft" role="dialog"
			aria-label={label}>
			<header class="tn-head">
				<span class="tn-glyph" aria-hidden="true"><i:markdown/></span>
				<span class="tn-title">{name}</span>
				<span class="tn-cwd">{program}</span>
				<span class="tn-sp"/>
				<button class="icon-btn tn-hb tn-close" title={tr!("stage.draft.back_to_the_composer")} aria-label={tr!("stage.draft.close")}
					on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
					on:click={|app: &mut Tern, _: &mut Event| { close(app); }}><i:x/></button>
			</header>
			<div ref=body class="tn-body"/>
			<footer ref=foot class="tn-gl-foot tn-draft-foot">
				<div ref=strip class="tn-draft-strip" role="list" aria-label={tr!("stage.draft.attachments")}/>
				<span class="tn-draft-hint">{tr!("stage.draft.click_outside_or_press")}<Kbd key="esc"/>{tr!("stage.draft.to_put_it_back_in_the_composer")}</span>
			</footer>
		</section>
	);
	let crate::layout::Rect { x, y: top, w, h } = glimpse::RECT;
	ui.set_style(
		r.root,
		InlineStyle::new()
			.with(Property::Left, Length::Percent(x * 100.0))
			.with(Property::Top, Length::Percent(top * 100.0))
			.with(Property::Width, Length::Percent(w * 100.0))
			.with(Property::Height, Length::Percent(h * 100.0)),
	);
	let mut att = attach::Attach::new(r.foot, r.strip, draft.attachments);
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
	let mut view = FileView::mount(ui, r.body, BLOCK, Kind::Markdown, Mode::Source, false, waker);
	let status = Status {
		path: String::from(NAME),
		note: true,
		load: Load::Ready,
		size: Some(size),
		..Status::default()
	};
	view.status(ui, &status, now);
	view.set_prefs(ui, Some(&doc), prefs);
	let at = Position { selection: Selection::caret(caret), top: caret, y };
	view.restore(ui, Some(&doc), at);
	view.focus(ui);
	let layer = super::card::dismissible(
		ui,
		r.root,
		None,
		|app| {
			close(app);
		},
		|app| {
			close(app);
		},
	);
	ui.add_class(app.draft.scrim, "on");
	tracing::debug!(pane, bytes = size, "draft editor opened");
	app.draft.open = Some(Open {
		pane,
		node: draft.node,
		was: (text, caret),
		root: r.root,
		view,
		doc,
		layer: Some(layer),
		att,
	});
	attach::start(app, r.root);
	facts(app);
	app.render();
	true
}

/// Closes the editor, short of the render ([`close`]): its text and caret
/// go back to the composer and its pane's grid takes the keys. Whether it
/// was open.
fn shut(app: &mut Tern) -> bool {
	let Some(mut open) = app.draft.open.take() else {
		return false;
	};
	if let Some(layer) = open.layer.take() {
		layer.close(&mut app.ui);
	}
	attach::close(&mut app.ui, &mut open.att);
	let text = open.doc.text.to_string();
	let caret = open
		.view
		.position(&mut app.ui, &open.doc)
		.map_or(text.len(), |p| p.selection.head);
	open.view.reset(&mut app.ui);
	if app.ui.contains(open.root) {
		app.ui.remove(open.root);
	}
	let scrim = app.draft.scrim;
	app.ui.remove_class(scrim, "on");
	let pane = open.pane;
	if (text.as_str(), caret) != (open.was.0.as_str(), open.was.1) {
		let Tern { ui, session, stage, .. } = app;
		let told = session
			.pane_mut(pane)
			.and_then(|p| p.term.as_mut())
			.zip(stage.surfaces_mut(pane))
			.is_some_and(|(term, (_, views))| views.redraft(ui, term, &open.node, &text, caret));
		if !told {
			tracing::debug!(pane, "draft editor closed: its composer is gone");
		}
	}
	if app.session.pane(pane).is_some() {
		if app.session.focus_id() != Some(pane) {
			app.session.focus(pane);
		}
		let Tern { ui, stage, .. } = app;
		if let Some(grid) = stage.grid_mut(pane) {
			grid.focus(ui);
		}
		super::composer::publish(app);
	}
	true
}

/// Closes the editor, its draft back in its composer ([`shut`]); whether it
/// was open.
pub fn close(app: &mut Tern) -> bool {
	if !shut(app) {
		return false;
	}
	app.render();
	true
}

/// Closes the editor once its pane left the stage (gone, or its tab
/// hidden); at the end of `stage::sync`, before the grid takes focus.
pub fn sync(app: &mut Tern) {
	let Some(pane) = app.draft.open.as_ref().map(|o| o.pane) else {
		return;
	};
	let shown = app
		.stage
		.pane_root(pane)
		.is_some_and(|root| !app.ui.has_class(root, "off"));
	if !shown {
		shut(app);
		return;
	}
	attach::sync(app);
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

/// The editor's text settings: a file block's, prose wrapping.
fn prefs(app: &mut Tern) -> Prefs {
	let settings = &app.session.settings;
	let scale = app.ui.scale;
	let row = crate::profile::row_height(&mut app.ui.fonts, settings, settings.font_size, scale);
	Prefs {
		font:         settings.font_size,
		line_height:  row / f32::from(settings.font_size),
		cell_width:   settings.adjust_cell_width,
		wrap:         settings.files.wrap_prose,
		line_numbers: settings.files.line_numbers,
		cursor:       settings.cursor.style(settings.cursor.editors),
		ime:          settings.editor_ime,
	}
}

/// The draft's text changed: the toolbar's facts and the attachments'
/// strip follow it, a peek goes.
pub fn edited(app: &mut Tern) {
	facts(app);
	attach::edited(app);
}

/// The toolbar's facts (line and column) follow the caret and the text.
pub fn facts(app: &mut Tern) {
	let Tern { ui, draft, .. } = app;
	if let Some(open) = draft.open.as_mut() {
		let facts = open.view.summary();
		open.view.set_facts(ui, &facts);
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
		FileAction::Show(m) => mode(app, m),
		FileAction::ToggleWrap => {
			let files = &mut app.session.settings.files;
			files.wrap_prose = !files.wrap_prose;
			app.session.save_settings();
			let prefs = prefs(app);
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
		MenuContext::Text { selection, .. } => {
			let mut items = Vec::new();
			if *selection {
				items.push(edit(&tr!("stage.draft.cut"), Icon::Scissors, "cmd+x", ContextCommand::Cut));
				items.push(edit(
					&tr!("stage.draft.copy"),
					Command::Copy.icon(),
					"cmd+c",
					ContextCommand::Copy,
				));
			}
			items.push(edit(
				&tr!("stage.draft.paste"),
				Command::Paste.icon(),
				"cmd+v",
				ContextCommand::Paste,
			));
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
			let current = open.view.mode();
			let wraps = app.session.settings.files.wrap_prose;
			let show = |label: &str, m: Mode| {
				MenuItem::new(label)
					.radio(current == m)
					.on_click(move |app: &mut Tern| mode(app, m))
			};
			let items = vec![
				show(&tr!("stage.draft.source"), Mode::Source),
				show(&tr!("stage.draft.rendered"), Mode::Rendered),
				MenuItem::separator(),
				MenuItem::new(tr!("stage.draft.wrap_lines"))
					.checked(wraps)
					.on_click(|app: &mut Tern| action(app, FileAction::ToggleWrap)),
			];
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
		"node": open.node,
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
