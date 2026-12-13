//! The file blocks' views each frame (ticks, fits) and where they stand
//! recorded into the session.

use super::*;

/// Advances the visible file blocks' views (caret blink, highlighting,
/// decoded frames, background work); returns whether frames are needed.
pub fn tick(app: &mut Tern, visible: &[u64], window: bool) -> bool {
	let _span = tracing::trace_span!("file_tick", count = visible.len()).entered();
	let now = app.ui.now;
	let mut frames = false;
	each_view(app, visible, |ui, view, doc| {
		frames |= view.tick(ui, doc, now, window);
	});
	if first_changes(app, visible) {
		// The widget bar names the caret's new line.
		app.render();
		frames = true;
	}
	frames |= super::grammars::poll(app);
	frames |= super::gitfiles::tick(app, visible);
	frames |= super::predict::tick(app);
	frames |= super::inline_ai::tick(app);
	super::blame::tick(app, visible);
	frames |= crate::view::quicklook::tick(app, window);
	frames |= crate::view::draft::tick(app, window);
	frames |= crate::view::lightbox::tick(app);
	stencil_code::work::drive(&mut app.ui);
	frames
}

/// Moves the visible views waiting for their file's first change there
/// once its diff landed ([`FirstChange`]); whether any moved.
pub(super) fn first_changes(app: &mut Tern, visible: &[u64]) -> bool {
	let Tern { ui, stage, files, .. } = app;
	let Files { blocks, block_index, docs, doc_index, .. } = files;
	let mut moved = false;
	for &id in visible {
		let Some(&idx) = block_index.get(&id) else {
			continue;
		};
		let shown = &mut blocks[idx];
		if shown.first == FirstChange::Off {
			continue;
		}
		let Some(doc) = doc_index
			.get(&shown.doc)
			.and_then(|&i| docs.get(i))
			.filter(|d| d.load == Load::Ready)
		else {
			continue;
		};
		let (Some(text), Some(view)) = (&doc.text, stage.file_mut(shown.id)) else {
			continue;
		};
		moved |= shown.first.advance(ui, view, &text.borrow(), doc.git_known);
	}
	moved
}

/// Fits the visible file blocks' views, the peek's and the draft editor's to
/// the frame's layout ([`stencil_window::Doc::fit`]).
///
/// A rendered Markdown caret and selection move with text a resize reflowed
/// in this frame.
pub fn fit(app: &mut Tern, visible: &[u64]) {
	let _span = tracing::trace_span!("file_fit", count = visible.len()).entered();
	each_view(app, visible, |ui, view, doc| view.fit(ui, doc.as_deref()));
	crate::view::quicklook::fit(app);
	crate::view::draft::fit(app);
}

/// Runs `f` on the view of each file block in `visible`, with its document
/// (`None` until its text loaded).
pub(super) fn each_view(
	app: &mut Tern,
	visible: &[u64],
	mut f: impl FnMut(&mut Ui<Tern>, &mut FileView, Option<&mut Document>),
) {
	let Tern { ui, stage, files, .. } = app;
	for &id in visible {
		let Some(shown) = files.block(id) else {
			continue;
		};
		let Some(view) = stage.file_mut(shown.id) else {
			continue;
		};
		let text = files.doc(shown.doc).and_then(|d| d.text.as_ref());
		let mut doc = text.map(|t| t.borrow_mut());
		f(ui, view, doc.as_deref_mut());
	}
}

/// Records where the file views stand [`RECORD_MS`] from now (once, however
/// often it is asked meanwhile).
pub fn record_soon(app: &mut Tern) {
	if std::mem::replace(&mut app.files.recording, true) {
		return;
	}
	app.ui.after(RECORD_MS, |app: &mut Tern| {
		app.files.recording = false;
		if record(app, None) {
			app.session.publish();
		}
	});
}

/// Records where the views of the file blocks (`only`: that block) stand
/// into the session ([`crate::session::FileBlock::view`]); whether any
/// changed. A view is recorded only once it was put back where its block
/// stood, so a view still loading never overwrites the saved place.
pub(super) fn record(app: &mut Tern, only: Option<u64>) -> bool {
	let Tern { ui, stage, files, session, .. } = app;
	let mut changed = false;
	for shown in files
		.blocks
		.iter()
		.filter(|s| s.placed && only.is_none_or(|id| id == s.id))
	{
		let Some(text) = files
			.doc(shown.doc)
			.filter(|d| d.load == Load::Ready)
			.and_then(|d| d.text.as_ref())
		else {
			continue;
		};
		let Some(view) = stage.file_mut(shown.id) else {
			continue;
		};
		let text = text.borrow();
		let Some(position) = view.position(ui, &text) else {
			continue;
		};
		let Some(block) = session.pane(shown.id).and_then(Pane::file) else {
			continue;
		};
		let state = view_state(&text.text, position, block.view.zoom);
		if state != block.view {
			session.set_file_view(shown.id, state);
			changed = true;
		}
	}
	changed
}

/// Block view state `view` as a text position in `text`.
pub(super) fn position_of(
	text: &Rope,
	view: &crate::session::file::ViewState,
) -> stencil_editor::Position {
	use stencil_editor::file::offset_at;
	let head = offset_at(text, view.line, view.col);
	let anchor = view
		.sel
		.map_or(head, |(line, col)| offset_at(text, line, col));
	stencil_editor::Position {
		selection: stencil_textbuf::Selection::new(anchor, head),
		top:       offset_at(text, view.top, view.top_col),
		y:         view.dy,
	}
}

/// Text position `position` in `text` as block view state (`zoom` kept).
pub(super) fn view_state(
	text: &Rope,
	position: stencil_editor::Position,
	zoom: Option<f32>,
) -> crate::session::file::ViewState {
	use stencil_editor::file::line_col;
	let sel = position.selection;
	let (line, col) = line_col(text, sel.head);
	let (top, top_col) = line_col(text, position.top);
	crate::session::file::ViewState {
		line,
		col,
		sel: (sel.anchor != sel.head).then(|| line_col(text, sel.anchor)),
		top,
		top_col,
		dy: position.y,
		zoom,
	}
}
