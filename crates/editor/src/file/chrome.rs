//! The toolbar and status: crumbs, location, status, ticks, fitting and the
//! chips.

use super::*;

impl FileView {
	/// Crumb `at` of the location (`button.ed-crumb`): what the host's
	/// browser opens under ([`EditorHost::crumb`]); `None` past the folders.
	pub fn crumb(&self, at: Crumb) -> Option<NodeId> {
		match at {
			Crumb::File => Some(self.head.loc_name),
			Crumb::Folder(i) => self.head.crumbs.get(i).copied(),
		}
	}

	/// Puts `crumbs` in the location as folder crumbs (`.ed-step`: the
	/// button and its chevron), all shown until the bar is fitted again.
	pub(super) fn mount_crumbs<A: EditorHost>(&mut self, ui: &mut Ui<A>, crumbs: &[String]) {
		let id = self.id;
		let f = &mut self.head.fitting;
		f.parts.steps.clear();
		self.head.crumbs.clear();
		let items = crumbs
			.iter()
			.map(|label| Breadcrumb {
				label:      label.clone(),
				selectable: true,
				current:    false,
				arrive:     false,
			})
			.collect();
		Breadcrumbs::<A>::default().items(items).render_with(
			ui,
			self.head.trail,
			|ui, parent, i, item| {
				let r = ui!(ui, parent =>
					<span class="ed-step">
						<button ref=crumb class="ed-crumb" aria-haspopup="tree" aria-expanded="false"
							on:pointerdown={|_app: &mut A, ev| ev.stop()}
							on:click={move |app: &mut A, ev| app.crumb(id, Crumb::Folder(i), ev.current)}>
							{item.label.clone()}
						</button>
						<i:chev-r class="ed-sep"/>
					</span>
				);
				f.parts.steps.push(r.root);
				self.head.crumbs.push(r.crumb);
			},
		);
		let gap = ui!(ui, self.head.trail =>
			<span class="ed-step ed-gap" aria-hidden="true">"…"<i:chev-r class="ed-sep"/></span>
		)
		.root;
		ui.insert_before(self.head.trail, gap, f.parts.steps.first().copied());
		f.parts.gap = gap;
		f.trail = fit::Trail::all(crumbs.len());
	}

	/// Whether the location field is being edited.
	pub fn editing_location<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.focused() == Some(self.head.loc_in)
	}

	/// Gives the location field keyboard focus with its text selected (the
	/// app's ⌘L); in Rules mode the rules view's "check a path" field takes
	/// it instead.
	pub fn focus_location<A: 'static>(&self, ui: &mut Ui<A>) {
		if self.mode == Mode::Rules
			&& self
				.views
				.data
				.as_ref()
				.is_some_and(|data| data.focus_check(ui))
		{
			return;
		}
		let path = self.disk.shown.as_ref().map_or_default(|s| s.path.clone());
		ui.add_class(self.head.bar, "loc-edit");
		ui.set_input_value(self.head.loc_in, &path);
		ui.focus(self.head.loc_in);
		ui.select_input(self.head.loc_in);
	}

	/// Gives the location field focus holding `:` (⌃G: type a line, or
	/// `line:col`).
	pub fn focus_goto<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.add_class(self.head.bar, "loc-edit");
		ui.set_input_value(self.head.loc_in, ":");
		ui.focus(self.head.loc_in);
		ui.select_input_range(self.head.loc_in, 1, 1);
	}

	/// Flashes the read-only lock (typing into a read-only file).
	pub fn flash_lock<A: stencil_ui::HasUi>(&self, ui: &mut Ui<A>) {
		let chips: Vec<NodeId> = ui.children(self.head.chips).to_vec();
		let lock = chips.into_iter().find(|&c| ui.has_class(c, "lock"));
		if let Some(lock) = lock {
			ui.add_class(lock, "flash");
			ui.after(500.0, move |app: &mut A| {
				let ui = app.ui();
				if ui.contains(lock) {
					ui.remove_class(lock, "flash");
				}
			});
		}
	}

	/// Shows `status`: toolbar, chips, bars, cards and the load hairline
	/// (only what changed since the last call). `now` is the app's clock
	/// (ms) for the skeleton delay and the chip's fade.
	pub fn status<A: EditorHost>(&mut self, ui: &mut Ui<A>, status: &Status, now: f64) {
		if self.disk.shown.as_ref() == Some(status) {
			// The keyboard may have come or gone.
			self.sync_touch(ui);
			return;
		}
		let first = self.disk.shown.is_none();
		let old = self.disk.shown.take().unwrap_or_default();
		if first || old.crumbs != status.crumbs {
			self.mount_crumbs(ui, &status.crumbs);
		}
		if first
			|| old.path != status.path
			|| old.preview != status.preview
			|| old.note != status.note
		{
			let name = if status.note {
				status.path.as_str()
			} else {
				Path::new(&status.path)
					.file_name()
					.and_then(|n| n.to_str())
					.unwrap_or(&status.path)
			};
			set_text(ui, self.head.loc_name, name);
			ui.set_attr(
				self.head.loc,
				"title",
				tr!("file_toolbar.location_title", path = &status.path),
			);
			ui.set_attr(
				self.head.loc,
				"aria-label",
				tr!("file_toolbar.location_path", path = &status.path),
			);
			ui.toggle_class(self.head.loc, "preview", status.preview);
			ui.toggle_class(self.head.loc, "note", status.note);
			// A note's title names no file to browse beside.
			ui.set_attr(self.head.loc_name, "disabled", status.note);
		}
		if first || old.dirty != status.dirty || old.saving != status.saving {
			let on = status.dirty || status.saving;
			ui.toggle_class(self.head.loc_dot, "on", on);
			ui.toggle_class(self.head.loc_dot, "saving", status.saving);
			if on {
				ui.remove_attr(self.head.loc_dot, "aria-hidden");
				ui.set_attr(self.head.loc_dot, "role", "img");
				ui.set_attr(
					self.head.loc_dot,
					"aria-label",
					if status.saving {
						tr!("file_status.saving")
					} else {
						tr!("file_status.edited")
					},
				);
				ui.set_attr(
					self.head.loc_dot,
					"title",
					if status.saving {
						tr!("file_status.saving_hint")
					} else {
						tr!("file_status.unsaved_hint")
					},
				);
			} else {
				ui.set_attr(self.head.loc_dot, "aria-hidden", "true");
			}
		}
		let chips = |s: &Status| {
			(
				s.new_file,
				s.restored,
				s.updated,
				(s.read_only.is_some(), s.fallback.clone(), s.large.is_some(), s.lsp.clone()),
			)
		};
		if first
			|| old.path != status.path
			|| old.crumbs != status.crumbs
			|| old.note != status.note
			|| old.dirty != status.dirty
			|| old.saving != status.saving
			|| chips(&old) != chips(status)
		{
			// Something in the bar changed width: measure it again.
			self.head.fitting.widths = None;
		}
		ui.toggle_class(self.head.back, "on", status.back);
		ui.toggle_class(self.head.forward, "on", status.forward);
		ui.set_attr(self.head.back, "disabled", !status.back);
		ui.set_attr(self.head.forward, "disabled", !status.forward);
		if first
			|| old.load != status.load
			|| old.size != status.size
			|| old.modified != status.modified
		{
			self.sync_load(ui, status, now);
		}
		if first || old.bar != status.bar || old.save_failed != status.save_failed {
			self.sync_bar(ui, status.bar, status.save_failed.as_ref());
		}
		if let Some(chip) = self.sync_chips(ui, status, (!first).then_some(&old))
			&& !old.updated
		{
			self.head.updated = Some((now, chip));
		}
		ui.toggle_class(self.root, "read-only", status.read_only.is_some());
		// The facts' tooltip: the rest of what is known about the file.
		let tip = [
			status.size.map(crate::file::human_size),
			status
				.modified
				.as_ref()
				.map(|m| tr!("file_status.modified_at", when = m.as_str())),
		]
		.into_iter()
		.flatten()
		.collect::<Vec<_>>()
		.join(" · ");
		if tip.is_empty() {
			ui.remove_attr(self.head.facts, "title");
		} else {
			ui.set_attr(self.head.facts, "title", tip);
		}
		log_status(&old, status);
		self.disk.shown = Some(status.clone());
		self.sync_touch(ui);
	}

	/// Advances the shown view (caret blink, highlight batches, decoded
	/// frames, background measurements) and the block's own timers (the
	/// skeleton's delay, the updated chip's fade, the SVG redraw); returns
	/// whether frames are needed. `window`: the window has focus.
	pub fn tick<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: Option<&mut Document>,
		now: f64,
		window: bool,
	) -> bool {
		let _span = tracing::trace_span!("file_tick").entered();
		let mut more = false;
		let text = matches!(self.mode, Mode::Text | Mode::Source);
		if let Some(doc) = doc {
			// A place waiting for the code view's first layout.
			if self.fed.pending_anchor.is_some() && text {
				self.show(ui, Some(doc));
				more |= self.fed.pending_anchor.is_some();
			}
			if let Some(code) = self.views.code.as_mut().filter(|_| text) {
				more |= code.tick(ui, doc, now, window);
			}
			if let Some(md) = self
				.views
				.markdown
				.as_mut()
				.filter(|_| self.mode == Mode::Rendered && self.kind != Kind::Markup)
			{
				more |= md.tick(ui, doc, now);
			}
			self.sync_git_chip(ui);
			if let Some(since) = self.fed.svg_since {
				if now - since >= SVG_REDRAW_MS {
					self.redraw_svg(ui, doc);
				} else {
					more = true;
				}
			}
			if let Some(since) = self.fed.diagram_since {
				if now - since >= DIAGRAM_REDRAW_MS {
					self.fed.diagram_since = None;
					let name = self.shown_path();
					if let Some(diagram) = self.views.diagram.as_mut() {
						diagram.show(ui, doc, &name);
					}
				} else {
					more = true;
				}
			}
			// A text model shows once its text loaded (a peek's status
			// follows its text).
			if self.mode == Mode::Model && self.fed.model_seen != Some(doc.version) {
				self.show_model_text(ui, doc);
			}
			if self.mode == Mode::Document && self.fed.doc_seen != Some(doc.version) {
				self.show_document_text(ui, doc);
			}
			self.tick_data(ui, Some(doc));
		} else {
			self.tick_data(ui, None);
		}
		more |= media::tick(ui, &mut [&mut self.views.media], now);
		if let Some(hex) = self.views.hex.as_mut().filter(|_| self.mode == Mode::Hex) {
			more |= hex.tick(ui, now, window);
		}
		if let Some(docx) = self
			.views
			.docx
			.as_mut()
			.filter(|_| self.mode == Mode::Document)
		{
			more |= docx.tick(ui);
		}
		if let Some(markup) = self
			.views
			.markup
			.as_mut()
			.filter(|_| self.mode == Mode::Rendered && self.kind == Kind::Markup)
		{
			more |= markup.tick(ui);
		}
		if let Some(pdf) = self.views.pdf.as_mut().filter(|_| self.mode == Mode::Pdf) {
			more |= pdf.tick(ui, now);
		}
		if let Some(slides) = self
			.views
			.slides
			.as_mut()
			.filter(|_| self.mode == Mode::Slides)
		{
			more |= slides.tick(ui);
		}
		if let Some(archive) = self
			.views
			.archive
			.as_mut()
			.filter(|_| self.mode == Mode::Archive)
		{
			more |= archive.tick(ui);
		}
		if let Some(font) = self.views.font.as_mut().filter(|_| self.mode == Mode::Font) {
			more |= font.tick(ui);
		}
		if let Some(audio) = self
			.views
			.audio
			.as_mut()
			.filter(|_| self.mode == Mode::Audio)
		{
			more |= audio.tick(ui, now);
		}
		if let Some(video) = self
			.views
			.video
			.as_mut()
			.filter(|_| self.mode == Mode::Video)
		{
			more |= video.tick(ui, now);
		}
		more |= self.tick_facts(ui);
		self.sync_external(ui);
		if let Some(compare) = self.views.compare.as_mut() {
			more |= compare.tick(ui);
		}
		more |= self.tick_disk_card(ui);
		if let Some(at) = self.disk.opening {
			if now - at >= SKELETON_MS {
				self.disk.opening = None;
				ui.add_class(self.frame.card, "skeleton-on");
			} else {
				more = true;
			}
		}
		if let Some((at, chip)) = self.head.updated {
			if now - at >= UPDATED_MS {
				self.head.updated = None;
				if ui.contains(chip) {
					ui.add_class(chip, "gone");
				}
			} else {
				more = true;
			}
		}
		more
	}

	/// Once the frame is laid out (the host's post-layout pass, `Doc::fit`):
	/// the rendered Markdown view lays its caret, selection and change
	/// marks over the text as this frame draws it
	/// ([`crate::markdown::MarkdownEditor::fit`]), and the toolbar gives
	/// way to the room this frame leaves it. Every host calls it each
	/// frame it calls [`Self::tick`], which forces no layout of its own.
	pub fn fit<A: 'static>(&mut self, ui: &mut Ui<A>, doc: Option<&Document>) {
		if let (Some(md), Some(doc)) = (
			self
				.views
				.markdown
				.as_mut()
				.filter(|_| self.mode == Mode::Rendered && self.kind != Kind::Markup),
			doc,
		) {
			md.fit(ui, doc);
		}
		if let Some(pdf) = self.views.pdf.as_mut().filter(|_| self.mode == Mode::Pdf) {
			pdf.fit(ui);
		}
		if let Some(slides) = self
			.views
			.slides
			.as_mut()
			.filter(|_| self.mode == Mode::Slides)
		{
			slides.fit(ui);
		}
		self.fit_bar(ui);
	}

	/// Relabels the mode control's tooltips from the host's current
	/// [`EditorHost::mode_keys`]. The app calls this after its keymap
	/// changes, so a rebind shows at once instead of at the next mount.
	pub fn refresh_keys<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		self.apply_chrome(ui);
	}

	/// Applies the toolbar spec of the current kind and mode ([`chrome`]):
	/// the root's `data-kind`/`data-mode`, the view tools' visibility and
	/// the mode control (rebuilt when its options or the host's mode keys
	/// differ; else only its selection moves). A no-op while the spec and
	/// keys are the ones applied.
	pub(super) fn apply_chrome<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let mut spec = chrome(self.kind, self.mode, self.rendered);
		if matches!(self.kind, Kind::Model | Kind::Markup) && self.fed.binary {
			// A binary model or compressed markup file has no text buffer to show.
			spec.modes = &[];
		}
		if self.touch.on
			&& self.mode == Mode::Hex
			&& !self.fed.binary
			&& self.fed.hex_source.is_none()
		{
			// A text viewed as hex: the pill switches back to its text.
			spec.modes = match self.kind {
				Kind::Code => &[Mode::Hex, Mode::Text],
				Kind::Markdown
				| Kind::Vector
				| Kind::Markup
				| Kind::Diagram
				| Kind::Data
				| Kind::Manifest
				| Kind::Lockfile
				| Kind::Tasks
				| Kind::Rules => &[Mode::Hex, Mode::Source],
				_ => &[],
			};
		}
		if self.table {
			match (self.kind, self.mode) {
				(Kind::Code, Mode::Text | Mode::Table) => spec.modes = &[Mode::Table, Mode::Text],
				(Kind::Data, Mode::Outline | Mode::Source) => {
					spec.modes = &[Mode::Outline, Mode::Source, Mode::Table];
				},
				_ => {},
			}
		}
		if self.has_external_facts() {
			spec.tools = true;
		}
		// The host's mode keys switch the view's own modes, not to its table.
		let keys = if spec.modes.contains(&Mode::Table) {
			String::new()
		} else {
			A::mode_keys()
		};
		let old = self.head.chrome.replace(spec);
		let keys_old = std::mem::replace(&mut self.head.mode_keys, keys.clone());
		if old == Some(spec) && keys_old == keys {
			return;
		}
		ui.set_attr(self.root, "data-kind", kind_name(spec.kind));
		ui.set_attr(self.root, "data-mode", spec.mode.name());
		ui.toggle_class(self.head.tools, "ed-off", !spec.tools);
		self.head.fitting.widths = None;
		self.sync_mode_toggle(ui, spec, &keys);
		if let (Some(old), Some(seg)) = (old, self.head.seg)
			&& old.modes == spec.modes
			&& keys_old == keys
		{
			seg.set_value(ui, spec.mode.name());
			return;
		}
		self.head.seg = None;
		ui.clear_children(self.head.modes);
		if spec.modes.is_empty() {
			return;
		}
		let id = self.id;
		let mut seg = Segmented::<A>::default().value(spec.mode.name()).on_change(
			move |app: &mut A, value: &str| {
				if let Some(mode) = Mode::parse(value) {
					app.mode(id, mode);
				}
			},
		);
		for &mode in spec.modes {
			seg = if self.touch.on {
				// A thumb reads words: Preview | Source, Picture | Source.
				seg.option(mode.name(), touch_label(spec.kind, mode))
			} else {
				let title = mode_title(&mode_label(spec.kind, mode), &keys);
				seg.icon_option(mode.name(), mode_icon(spec.kind, mode), title)
			};
		}
		let handle = seg.mount(ui, self.head.modes);
		ui.add_class(handle.root, "mode-seg");
		ui.set_attr(handle.root, "aria-label", tr!("file_toolbar.view"));
		self.head.seg = Some(handle);
	}

	/// Syncs the folded mode control: one button switching to the mode
	/// not shown (`Show Source`, with the host's keys appended by
	/// [`mode_title`]), shown instead of the control when the block is
	/// narrow ([`fit::Step::Compact`]).
	pub(super) fn sync_mode_toggle<A: EditorHost>(&self, ui: &mut Ui<A>, spec: Chrome, keys: &str) {
		ui.clear_children(self.head.mode_t);
		let Some(&next) = spec.modes.iter().find(|&&m| m != spec.mode) else {
			return;
		};
		let id = self.id;
		let label = show_mode_label(spec.kind, next);
		let title = mode_title(&label, keys);
		let r = ui!(ui, self.head.mode_t =>
			<button class="icon-btn" title={title} aria-label={label}
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| app.mode(id, next)}/>
		);
		Component::<A>::mount(mode_icon(spec.kind, next), ui, r.root);
	}

	/// Syncs the card (skeleton, failure, metadata) and the load hairline.
	pub(super) fn sync_load<A: EditorHost>(&mut self, ui: &mut Ui<A>, status: &Status, now: f64) {
		ui.clear_children(self.frame.card);
		ui.remove_class(self.frame.card, "skeleton-on");
		ui.remove_class(self.frame.card, "skeleton");
		let id = self.id;
		let (width, busy) = match status.load {
			Load::Opening => (0.0, true),
			Load::Loading { done, total } if total > 0 => {
				#[expect(clippy::cast_precision_loss, reason = "a percentage")]
				let pct = (done as f64 / total as f64 * 100.0).clamp(4.0, 100.0);
				(pct, true)
			},
			Load::Loading { .. } => (4.0, true),
			Load::Ready | Load::Failed(_) => (0.0, false),
		};
		ui.toggle_class(self.frame.prog, "on", busy);
		#[expect(clippy::cast_possible_truncation, reason = "a percentage")]
		let width = Length::Percent(width as f32);
		ui.style(self.frame.prog).set(P::Width, width);
		ui.toggle_class(self.root, "loading", busy && self.shows_skeleton());
		match &status.load {
			Load::Opening | Load::Loading { .. } if self.shows_skeleton() => {
				// Skeleton rows at the text's rhythm, shown only past the
				// delay so quick loads never flash it.
				ui.add_class(self.frame.card, "skeleton");
				self.disk.opening = Some(now);
				let widths = [62.0, 48.0, 71.0, 35.0, 0.0, 58.0, 44.0, 66.0, 27.0, 53.0, 0.0, 40.0];
				for w in widths {
					let row = ui!(ui, self.frame.card => <div class="ed-skel"/>).root;
					ui.style(row).var("--w", Length::Percent(w));
				}
			},
			Load::Failed(failure) => {
				self.disk.opening = None;
				let (title, action) = failure_text(failure, &status.path);
				// Not found: the title names the file and the location (or the
				// peek's header) names where, abbreviated; the raw canonical path
				// would only repeat it as a debug string.
				let detail = (failure.kind != FailureKind::NotFound).then(|| failure.detail.clone());
				let r = ui!(ui, self.frame.card =>
					<div class="ed-err" role="alert">
						<span class="ed-err-ic"><i:warn/></span>
						<div class="ed-err-t">{title}</div>
						<div ref=row class="ed-err-row"/>
					</div>
				);
				if let Some(detail) = detail {
					let sub = ui!(ui, r.root => <div class="ed-err-s">{detail}</div>).root;
					ui.insert_before(r.root, sub, Some(r.row));
				}
				for (label, action, quiet) in action {
					// A phone opens elsewhere through the share sheet, and has no
					// Finder to reveal in.
					let (label, action) = match action {
						FileAction::OpenOutside if self.touch.on => {
							(tr!("file_actions.open_in"), FileAction::Share)
						},
						action => (label, action),
					};
					if self.touch.on && action == FileAction::Reveal {
						continue;
					}
					let b = ui!(ui, r.row =>
						<button class="btn sm" class:quiet={quiet} on:click={move |app: &mut A, _| app.action(id, action)}>{label}</button>
					)
					.root;
					let _ = b;
				}
			},
			Load::Ready
				if matches!(self.kind, Kind::External | Kind::Unsupported)
					&& self.mode == Mode::Card =>
			{
				self.disk.opening = None;
				self.metadata_card(ui, status, None);
			},
			Load::Ready if self.mode == Mode::External => {
				self.disk.opening = None;
				if let Some(reason) = self
					.views
					.media
					.external()
					.and_then(ExternalView::unavailable)
				{
					let reason = reason.to_owned();
					self.metadata_card(ui, status, Some(&reason));
				}
			},
			_ => self.disk.opening = None,
		}
		let shown = !ui.children(self.frame.card).is_empty();
		ui.toggle_class(self.frame.card, "on", shown);
	}

	/// Whether the loading state shows skeleton rows (text) rather than a
	/// quiet card (images show their own placeholder).
	pub(super) const fn shows_skeleton(&self) -> bool {
		self.mode.is_text() || matches!(self.mode, Mode::Hex)
	}

	/// The metadata card of a file no view here shows (`reason`: why the
	/// platform's reader or player cannot show it here).
	pub(super) fn metadata_card<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		status: &Status,
		reason: Option<&str>,
	) {
		let id = self.id;
		let path = Path::new(&status.path);
		let name = path
			.file_name()
			.map_or_else(|| status.path.clone(), |n| n.to_string_lossy().into_owned());
		let (_, mut rows) = crate::facts::default_rows(path, status.size, status.modified.as_deref());
		let sheet = self.facts.sheet.as_ref();
		if let Some(kind) = sheet.and_then(|s| s.kind.as_deref())
			&& let Some(first) = rows.first_mut()
		{
			kind.clone_into(&mut first.value);
		}
		if let Some(sheet) = sheet {
			rows.extend(sheet.rows.iter().cloned());
		}
		let note: Cow<'static, str> = match reason {
			Some(reason) if !reason.is_empty() && self.touch.on => {
				tr!("file_metadata.phone_reason", reason = reason.trim_end_matches('.')).into()
			},
			Some(reason) if !reason.is_empty() => {
				tr!("file_metadata.desktop_reason", reason = reason.trim_end_matches('.')).into()
			},
			_ => match sheet.and_then(|s| s.note.as_deref()) {
				Some(note) => Cow::Owned(note.to_owned()),
				None if self.touch.on => tr!("file_metadata.phone_unavailable"),
				None if self.kind == Kind::External => tr!("file_metadata.external"),
				None => tr!("file_metadata.no_preview"),
			},
		};
		let card = if self.touch.on {
			// A phone has no default app or Finder: the share sheet's Open in…
			// and the bytes.
			let r = ui!(ui, self.frame.card =>
				<div class="ed-meta">
					<div ref=title class="ed-meta-t">{name}</div>
					<dl ref=dl class="ed-meta-dl"/>
					<div ref=note_el class="ed-meta-note">{note}</div>
					<div class="ed-err-row">
						<button class="btn ed-ph-open tp-press tp-btn" on:click={move |app: &mut A, _| app.action(id, FileAction::Share)}>{tr!("file_actions.open_in")}</button>
						<button class="btn quiet tp-press tp-btn" on:click={move |app: &mut A, _| app.action(id, FileAction::ViewAsHex)}>{tr!("file_actions.view_as_hex")}</button>
					</div>
				</div>
			);
			(r.root, r.title, r.dl, r.note_el)
		} else if A::OPENS_DISASSEMBLER
			&& self.kind == Kind::Unsupported
			&& sheet.is_some_and(|s| s.executable)
		{
			let r = ui!(ui, self.frame.card =>
				<div class="ed-meta">
					<div ref=title class="ed-meta-t">{name}</div>
					<dl ref=dl class="ed-meta-dl"/>
					<div ref=note_el class="ed-meta-note">{note}</div>
					<div class="ed-err-row">
						<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::OpenInDisassembler)}>{"Open in Disassembler"}</button>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::OpenOutside)}>{tr!("file_actions.open_in_default_app")}</button>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::Reveal)}>{tr!("file_actions.reveal")}</button>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::ViewAsHex)}>{tr!("file_actions.view_as_hex")}</button>
					</div>
				</div>
			);
			(r.root, r.title, r.dl, r.note_el)
		} else {
			let r = ui!(ui, self.frame.card =>
				<div class="ed-meta">
					<div ref=title class="ed-meta-t">{name}</div>
					<dl ref=dl class="ed-meta-dl"/>
					<div ref=note_el class="ed-meta-note">{note}</div>
					<div class="ed-err-row">
						<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::OpenOutside)}>{tr!("file_actions.open_in_default_app")}</button>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::Reveal)}>{tr!("file_actions.reveal")}</button>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::ViewAsHex)}>{tr!("file_actions.view_as_hex")}</button>
					</div>
				</div>
			);
			(r.root, r.title, r.dl, r.note_el)
		};
		let (root, title, dl, note_el) = card;
		if let Some((key, size)) = self.facts.cover {
			let cover = ui!(ui, root => <div class="ed-meta-cover"/>).root;
			ui.set_painted(cover, crate::facts::CoverPaint { key, size });
			ui.insert_before(root, cover, Some(title));
		} else {
			let icon = ui!(ui, root => <span class="ed-meta-ic"><i:file/></span>).root;
			ui.insert_before(root, icon, Some(title));
		}
		for row in rows {
			ui!(ui, dl => <dt>{row.label}</dt>);
			ui!(ui, dl => <dd>{row.value}</dd>);
		}
		if let Some(preview) = sheet.and_then(|s| s.text_preview.as_deref()) {
			let pre = ui!(ui, root => <pre class="ed-meta-pre">{preview.to_owned()}</pre>).root;
			ui.insert_before(root, pre, Some(note_el));
		}
	}

	/// Whether External, Audio or Video mode is actively showing media and has
	/// extracted facts to offer behind its toolbar `ⓘ` button.
	pub(super) fn has_external_facts(&self) -> bool {
		let active = match self.mode {
			Mode::External => self
				.views
				.media
				.external()
				.and_then(ExternalView::unavailable)
				.is_none(),
			Mode::Audio | Mode::Video => true,
			_ => false,
		};
		active
			&& self
				.facts
				.sheet
				.as_ref()
				.is_some_and(|s| !s.rows.is_empty() || s.cover.is_some())
	}

	/// Starts background facts extraction from in-memory `bytes` if not already
	/// running for the same bytes.
	pub(super) fn start_facts_bytes(&mut self, bytes: &Arc<[u8]>) {
		if crate::facts::PROVIDERS.is_empty() {
			return;
		}
		if let FactsSource::Bytes(prev) = &self.facts.source
			&& Arc::ptr_eq(prev, bytes)
		{
			return;
		}
		self.facts.source = FactsSource::Bytes(Arc::clone(bytes));
		self.facts.handle = Some(crate::facts::spawn_bytes(
			std::path::PathBuf::from(self.shown_path()),
			Arc::clone(bytes),
			self.waker.clone(),
		));
	}

	/// Starts background facts extraction from a paged
	/// [`crate::hex::ByteSource`].
	pub(super) fn start_facts_pages(&mut self, source: &Arc<dyn crate::hex::ByteSource>) {
		if crate::facts::PROVIDERS.is_empty() {
			return;
		}
		if let FactsSource::Pages(prev) = &self.facts.source
			&& Arc::ptr_eq(prev, source)
		{
			return;
		}
		self.facts.source = FactsSource::Pages(Arc::clone(source));
		self.facts.handle = Some(crate::facts::spawn_pages(
			std::path::PathBuf::from(self.shown_path()),
			Arc::clone(source),
			self.waker.clone(),
		));
	}

	/// Starts background facts extraction from a text `doc` (for text-based
	/// `Kind::Unsupported` files such as `.ics`, `.vcf`, `.pem` shown in Card
	/// mode).
	pub(super) fn start_facts_text(&mut self, doc: &Document) {
		if crate::facts::PROVIDERS.is_empty() {
			return;
		}
		if matches!(self.facts.source, FactsSource::Text(v) if v == doc.version) {
			return;
		}
		self.facts.source = FactsSource::Text(doc.version);
		let path = std::path::PathBuf::from(self.shown_path());
		#[cfg(not(target_arch = "wasm32"))]
		if doc.meta.lossy && path.is_file() {
			self.facts.handle = Some(crate::facts::spawn_local(path, self.waker.clone()));
			return;
		}
		let raw: Vec<u8> = stencil_textbuf::encoding::encode(&doc.text, &doc.meta.stored)
			.flat_map(|chunk| chunk.into_owned())
			.collect();
		self.facts.handle = Some(crate::facts::spawn_bytes(path, Arc::from(raw), self.waker.clone()));
	}

	/// Starts background facts extraction from a local file path (for External
	/// mode media on native targets).
	#[cfg(not(target_arch = "wasm32"))]
	pub(super) fn start_facts_local(&mut self, path: &Path) {
		if crate::facts::PROVIDERS.is_empty() {
			return;
		}
		if let FactsSource::Local(prev) = &self.facts.source
			&& prev.as_path() == path
		{
			return;
		}
		self.facts.source = FactsSource::Local(path.to_path_buf());
		self.facts.handle = Some(crate::facts::spawn_local(path.to_path_buf(), self.waker.clone()));
	}

	/// Drains the background facts worker, uploading cover art and updating the
	/// metadata card and External `ⓘ` button when facts arrive.
	pub(super) fn tick_facts<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let Some(handle) = &self.facts.handle else {
			return false;
		};
		let mut out = None;
		let done = handle.drain(|item| out = Some(item));
		match out {
			Some(Some(output)) => {
				self.facts.handle = None;
				self.apply_facts_output(ui, output);
				false
			},
			Some(None) => {
				self.facts.handle = None;
				false
			},
			None if done => {
				self.facts.handle = None;
				false
			},
			None => {
				#[cfg(wasm)]
				work::drive(ui);
				true
			},
		}
	}

	/// Applies a finished [`crate::facts::FactsOutput`] to the view.
	pub(super) fn apply_facts_output<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		output: crate::facts::FactsOutput,
	) {
		if let Some((old_key, _)) = self.facts.cover.take() {
			ui.remove_image(old_key);
		}
		if let Some(bmp) = output.cover {
			let key = ui.add_mipmapped_image(gfx::ImageData {
				width:  bmp.width,
				height: bmp.height,
				format: gfx::ImageFormat::Rgba8Premul,
				bytes:  bmp.pixels,
			});
			let size = Size::new(bmp.width as f32, bmp.height as f32);
			self.facts.cover = Some((key, size));
		}
		self.facts.sheet = Some(output.sheet);
		self.refresh_facts_ui(ui);
	}

	/// Refreshes the metadata card (if shown) and the External `ⓘ` button.
	fn refresh_facts_ui<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if let Some(status) = self.disk.shown.clone()
			&& status.load == Load::Ready
		{
			let card_mode =
				matches!(self.kind, Kind::External | Kind::Unsupported) && self.mode == Mode::Card;
			let unavail = (self.mode == Mode::External)
				.then(|| {
					self
						.views
						.media
						.external()
						.and_then(ExternalView::unavailable)
						.map(str::to_owned)
				})
				.flatten();
			if card_mode || unavail.is_some() {
				ui.clear_children(self.frame.card);
				self.metadata_card(ui, &status, unavail.as_deref());
				let shown = !ui.children(self.frame.card).is_empty();
				ui.toggle_class(self.frame.card, "on", shown);
			}
		}
		self.sync_facts_info_btn(ui);
		self.apply_chrome(ui);
	}

	/// Shows or hides the External `ⓘ` toolbar button in `self.head.tools`.
	pub(super) fn sync_facts_info_btn<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if self.has_external_facts() {
			let id = self.id;
			let btn = *self.facts.info_btn.get_or_insert_with(|| {
				let btn = IconButton::default()
					.icon(Icon::Info)
					.title(tr!("media_common.info_hint"))
					.mount(ui, self.head.tools);
				ui.add_class(btn, "ed-info-btn");
				ui.set_attr(btn, "aria-expanded", "false");
				ui.on(btn, EventKind::PointerDown, |_app: &mut A, ev| ev.stop());
				ui.on(btn, EventKind::Click, move |app: &mut A, _| {
					toggle_facts_popover(app, id);
				});
				self.head.fitting.widths = None;
				btn
			});
			ui.remove_class(btn, "ed-off");
		} else {
			self.close_facts_info(ui);
			if let Some(btn) = self.facts.info_btn {
				ui.add_class(btn, "ed-off");
			}
		}
	}

	/// Opens or closes the External `ⓘ` facts popover; returns `(popover,
	/// button)` when opened so the caller can register light-dismiss.
	pub(super) fn toggle_facts_info<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
	) -> Option<(NodeId, Option<NodeId>)> {
		if self.facts.popover.is_some() {
			self.close_facts_info(ui);
			return None;
		}
		let sheet = self.facts.sheet.as_ref()?;
		let path = self.shown_path();
		let title = Path::new(&path)
			.file_name()
			.map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
		let r = ui!(ui, self.frame.body =>
			<div class="ed-info ed-facts-info" role="dialog" aria-label={tr!("file_metadata.info_dialog")}>
				<div class="ed-info-t">{title}</div>
				<dl ref=dl class="ed-info-dl"/>
			</div>
		);
		if let Some((key, size)) = self.facts.cover {
			let cover = ui!(ui, r.root => <div class="ed-meta-cover"/>).root;
			ui.set_painted(cover, crate::facts::CoverPaint { key, size });
			ui.insert_before(r.root, cover, Some(r.dl));
		}
		for row in &sheet.rows {
			ui!(ui, r.dl => <dt>{row.label.clone()}</dt>);
			ui!(ui, r.dl => <dd>{row.value.clone()}</dd>);
		}
		self.facts.popover = Some(r.root);
		if let Some(btn) = self.facts.info_btn {
			ui.set_attr(btn, "aria-expanded", "true");
			ui.add_class(btn, "on");
		}
		Some((r.root, self.facts.info_btn))
	}

	/// Closes the External `ⓘ` popover if open.
	pub(super) fn close_facts_info<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(pop) = self.facts.popover.take()
			&& ui.contains(pop)
		{
			ui.remove(pop);
		}
		if let Some(btn) = self.facts.info_btn
			&& ui.contains(btn)
		{
			ui.set_attr(btn, "aria-expanded", "false");
			ui.remove_class(btn, "on");
		}
	}

	/// Releases facts state, cover art upload and popover when resetting the
	/// view.
	pub(super) fn clear_facts<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.close_facts_info(ui);
		self.facts.info_btn = None;
		self.facts.handle = None;
		self.facts.sheet = None;
		self.facts.source = FactsSource::None;
		if let Some((key, _)) = self.facts.cover.take() {
			ui.remove_image(key);
		}
	}

	/// Syncs the conflict, deleted and save-failed bars.
	pub(super) fn sync_bar<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		bar: Bar,
		failed: Option<&SaveFailed>,
	) {
		ui.clear_children(self.frame.bars);
		ui.toggle_class(self.root, "barred", bar != Bar::None || failed.is_some());
		let id = self.id;
		if let Some(failed) = failed {
			let r = ui!(ui, self.frame.bars =>
				<div class="ed-conflict failed" role="alert">
					<span class="ed-bar-ic"><i:warn/></span>
					<span class="ed-bar-t">{tr!("file_failure.save")}</span>
					<span class="ed-bar-d">{failed.message.clone()}</span>
					<span class="ed-sp"/>
					<span ref=fix/>
					<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::SaveAs)}>{tr!("file_actions.save_as")}</button>
				</div>
			);
			if failed.missing_parent {
				ui!(ui, r.fix =>
					<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::CreateFolders)}>{tr!("file_actions.create_folders")}</button>
				);
			} else {
				ui!(ui, r.fix =>
					<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::Retry)}>{tr!("file_actions.retry")}</button>
				);
			}
		}
		// A finger's card (or none): the strip only on the desktop.
		if self.disk_card(ui, if self.touch.on { bar } else { Bar::None }) {
			return;
		}
		match bar {
			Bar::None => {},
			Bar::Conflict => {
				ui!(ui, self.frame.bars =>
					<div class="ed-conflict" role="alert">
						<span class="ed-bar-ic"><i:warn/></span>
						<span class="ed-bar-t">{tr!("file_disk.conflict_bar")}</span>
						<span class="ed-sp"/>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::Compare)}>{tr!("file_actions.compare")}</button>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::KeepMine)}>{tr!("file_actions.keep_mine")}</button>
						<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::UseDisk)}>{tr!("file_actions.use_disk_version")}</button>
					</div>
				);
			},
			Bar::Deleted { dirty } => {
				let r = ui!(ui, self.frame.bars =>
					<div class="ed-conflict deleted" role="alert">
						<span class="ed-bar-ic"><i:trash/></span>
						<span class="ed-bar-t">{tr!("file_disk.deleted_bar")}</span>
						<span class="ed-sp"/>
						<span ref=keep/>
						<button class="btn sm quiet" on:click={move |app: &mut A, _| app.action(id, FileAction::Close)}>{tr!("file_actions.close")}</button>
					</div>
				);
				// Always offered (quiet while the buffer is clean): the text it
				// holds can be written back either way.
				let b = ui!(ui, r.keep =>
					<button class="btn sm" on:click={move |app: &mut A, _| app.action(id, FileAction::Recreate)}>{tr!("file_actions.recreate")}<Kbds keys={&["⌘", "S"]}/></button>
				).root;
				ui.toggle_class(b, "quiet", !dirty);
			},
		}
	}

	/// Syncs the toolbar chips; returns the "Updated from disk" chip when
	/// it was mounted now.
	pub(super) fn sync_chips<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		status: &Status,
		old: Option<&Status>,
	) -> Option<NodeId> {
		let same = old.is_some_and(|o| {
			o.new_file == status.new_file
				&& o.read_only == status.read_only
				&& o.restored == status.restored
				&& o.updated == status.updated
				&& o.fallback == status.fallback
				&& o.large == status.large
				&& o.lsp == status.lsp
		});
		if same {
			return None;
		}
		ui.clear_children(self.head.chips);
		let id = self.id;
		if let Some(reason) = &status.read_only {
			let chip = Chip::default()
				.class("ed-chip")
				.icon(Icon::Lock)
				.title(reason.clone())
				.mount(ui, self.head.chips)
				.root;
			ui.add_class(chip, "lock");
			ui.set_attr(chip, "role", "img");
			ui.set_attr(chip, "aria-label", tr!("file_status.read_only"));
		}
		if status.new_file {
			Chip::default()
				.class("ed-chip")
				.label(tr!("file_status.new_file"))
				.title(tr!("file_status.new_file_hint"))
				.mount(ui, self.head.chips);
		}
		if let Some(name) = &status.fallback {
			let chip = ui!(ui, self.head.chips =>
				<button class="ed-chip warn" on:click={move |app: &mut A, ev| encoding_menu(app, id, ev)}/>
			)
			.root;
			Chip::<A>::default()
				.tone(ChipTone::Warning)
				.label(tr!("file_status.opened_as", name = name))
				.title(tr!("file_status.opened_as_hint"))
				.mount_into(ui, chip);
			Component::<A>::mount(Icon::Chev, ui, chip);
		}
		if let Some(reason) = &status.large {
			Chip::default()
				.class("ed-chip")
				.label(tr!("file_status.large_file"))
				.title(reason.clone())
				.mount(ui, self.head.chips);
		}
		if status.restored {
			let chip = Chip::default()
				.class("ed-chip")
				.tone(ChipTone::Accent)
				.label(tr!("file_status.restored"))
				.title(tr!("file_status.restored_hint"))
				.mount(ui, self.head.chips)
				.root;
			ui.add_class(chip, "accent");
		}
		if let Some(lsp) = &status.lsp {
			let (cls, tone) = match lsp.tone {
				LspChipTone::Starting => ("ed-chip lsp starting", ChipTone::Warning),
				LspChipTone::Ready => ("ed-chip lsp ready", ChipTone::Accent),
				LspChipTone::Error => ("ed-chip lsp error", ChipTone::Warning),
			};
			let btn = ui!(ui, self.head.chips =>
				<button class={cls} title={lsp.title.clone()}
					on:pointerdown={|_app: &mut A, ev| ev.stop()}
					on:click={move |app: &mut A, _| app.action(id, FileAction::LspMenu)}/>
			)
			.root;
			Chip::<A>::default()
				.tone(tone)
				.label(lsp.label.clone())
				.mount_into(ui, btn);
		}
		status.updated.then(|| {
			let chip = Chip::default()
				.class("ed-chip")
				.label(tr!("file_status.updated"))
				.mount(ui, self.head.chips)
				.root;
			ui.add_class(chip, "updated");
			chip
		})
	}
}

/// Opens or closes block `id`'s External `ⓘ` facts popover, wiring
/// light-dismiss when opened.
fn toggle_facts_popover<A: EditorHost>(app: &mut A, id: u64) {
	let Some(EditorMut { ui, view, .. }) = app.editor(id) else {
		return;
	};
	if let Some((pop, btn)) = view.toggle_facts_info(ui) {
		ui.light_dismiss(pop, btn, move |app: &mut A| {
			if let Some(EditorMut { ui, view, .. }) = app.editor(id) {
				view.close_facts_info(ui);
			}
		});
	}
}
