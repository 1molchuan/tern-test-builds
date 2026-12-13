//! The file views' host ([`EditorHost`] for the window).

use super::*;

impl EditorHost for Tern {
	const OPENS_DISASSEMBLER: bool = true;
	const VIEWS_DIAGRAMS: bool = true;

	fn editor(&mut self, id: u64) -> Option<EditorMut<'_, Self>> {
		if id == crate::view::quicklook::BLOCK {
			return crate::view::quicklook::editor(self);
		}
		if id == crate::view::draft::BLOCK {
			return crate::view::draft::editor(self);
		}
		if crate::view::git::editor::hosts(self, id) {
			return crate::view::git::editor::editor(self, id);
		}
		if crate::view::explorer::hosts_preview(self, id) {
			return crate::view::explorer::editor(self, id);
		}
		let Self { ui, stage, files, .. } = self;
		let view = stage.file_mut(id)?;
		let doc = files
			.doc_of_block(id)
			.and_then(|d| d.text.as_ref())
			.map(|t| DocMut::from(t.borrow_mut()));
		Some(EditorMut { ui, view, doc })
	}

	/// Grammars come from the syntax folder and plugins; a browser tab
	/// has neither.
	fn adds_languages(&self) -> bool {
		cfg!(native)
	}

	/// Opens the Custom Syntax Highlighting guide in the browser.
	fn add_language(&mut self, _id: u64) {
		self
			.system
			.open_url(crate::view::commands::SYNTAXES_GUIDE_URL);
	}

	fn open_value_editor(
		&mut self,
		id: u64,
		value: stencil_editor::data::outline::ValueDraft,
	) -> bool {
		crate::view::draft::open_value(self, id, value)
	}

	fn save(&mut self, id: u64, req: SaveRequest) {
		if id == crate::view::draft::BLOCK {
			crate::view::draft::close(self);
			return;
		}
		let Some(block) = self.session.pane(id).and_then(Pane::file).cloned() else {
			return;
		};
		let Some(doc) = self.files.doc_of_block(id).map(|d| d.id) else {
			return;
		};
		if req.ask
			|| req.as_path.is_none()
				&& self
					.files
					.doc_mut(doc)
					.is_some_and(|d| d.new_file && d.file.path.is_empty())
		{
			if crate::session::hosts::on_this_machine(block.file.host) {
				let dialog = SaveDialog {
					title:       Some(
						stencil_i18n::tr!("files_carly.file_editor_host.save_as").into_owned(),
					),
					message:     None,
					button:      Some(
						stencil_i18n::tr!("files_carly.file_editor_host.save").into_owned(),
					),
					directory:   Some(if block.is_note() {
						crate::session::home_dir()
					} else {
						block.file.dir()
					}),
					name:        Some(if block.is_note() {
						note_file_name(block.name())
					} else {
						block.file.name().to_owned()
					}),
					filters:     Vec::new(),
					show_hidden: false,
				};
				self.files.asking.push(id);
				self
					.system
					.save_dialog_then(dialog, move |app: &mut Self, result| {
						answer(app, Ask::SaveAs(id), &result);
					});
			} else if let Some(view) = self.stage.file(id) {
				// No native dialog browses another host: the location
				// field takes the new path.
				view.focus_location(&mut self.ui);
			}
			return;
		}
		let now = self.ui.now;
		let over = self.files.doc_mut(doc).and_then(|d| {
			d.saving = Some(now);
			d.savers.push_back(None);
			d.save_failed = None;
			d.over.take()
		});
		self.files.client.save(doc, req.as_path, over);
	}

	fn mode(&mut self, id: u64, mode: Mode) {
		if id == crate::view::draft::BLOCK {
			crate::view::draft::mode(self, mode);
			return;
		}
		if crate::view::explorer::hosts_preview(self, id) {
			crate::view::explorer::set_preview_mode(self, id, mode);
			return;
		}
		if mode == Mode::Table {
			if crate::view::phone::on(self)
				&& !self
					.session
					.pane(id)
					.and_then(Pane::file)
					.is_some_and(|b| stencil_db::format::JSONL.names(&b.file.path))
			{
				record::table_mode(self, id);
			} else {
				show_table(self, id);
			}
			return;
		}
		bind::choose_mode(self, id, false);
		self.session.set_file_mode(id, mode);
		self.render();
	}

	fn mode_keys() -> String {
		crate::view::keymap::shown_label(&crate::view::keymap::Action::Run(
			crate::view::commands::Command::ToggleSource,
		))
	}

	fn action(&mut self, id: u64, what: FileAction) {
		if id == crate::view::quicklook::BLOCK {
			crate::view::quicklook::action(self, what);
			return;
		}
		if id == crate::view::draft::BLOCK {
			crate::view::draft::action(self, what);
			return;
		}
		if crate::view::git::editor::hosts(self, id) {
			crate::view::git::editor::action(self, id, what);
			return;
		}
		action(self, id, what);
	}

	fn waker(&self) -> stencil_thread::Wake {
		self.files.waker.clone()
	}

	fn asset(&mut self, id: u64, path: &str) {
		if id == crate::view::lightbox::MODEL {
			crate::view::lightbox::asset(self, path);
			return;
		}
		if crate::view::surface_media::owns(id) {
			crate::view::surface_media::asset(self, id, path);
			return;
		}
		// A web image downloads, whichever host the file is on.
		if web::is_web(path) {
			web::start(self, id, path);
			return;
		}
		// A `data:` URI carries its bytes.
		if stencil_encoding::data_url::strip_scheme(path).is_some() {
			let bytes = stencil_encoding::data_url::DataUrl::parse_with_legacy_base64(path)
				.ok_or_else(|| String::from("a data: URI without a payload"))
				.and_then(|data| data.decode().map_err(|error| error.to_string()))
				.map(|bytes| Arc::from(bytes.as_ref()));
			answer_asset(self, id, path, bytes);
			return;
		}
		if crate::view::git::diff::media::owner(id).is_some()
			&& crate::view::git::editor::hosts(self, id)
		{
			crate::view::git::diff::media::asset(self, id, path);
			return;
		}
		let base = if id == crate::view::quicklook::BLOCK {
			crate::view::quicklook::file(self)
		} else {
			self
				.session
				.pane(id)
				.and_then(Pane::file)
				.map(|b| b.file.clone())
		};
		let Some(base) = base else {
			return;
		};
		let file = FileRef { host: base.host, path: asset_path(&base, path) };
		fetch_asset(self, id, &file, path);
	}

	fn view_diagram(&mut self, _id: u64, source: &str) {
		crate::view::lightbox::open_diagram(self, source);
	}

	fn view_image(&mut self, id: u64) -> bool {
		crate::view::surface_media::owns(id) && crate::view::surface_media::expand(self, id)
	}

	fn paste_image(&mut self, id: u64) -> bool {
		// A draft has no folder to save a picture in: its program takes
		// pictures pasted into its composer.
		if id == crate::view::draft::BLOCK {
			self.files.pasted = None;
			return false;
		}
		let Some(image) = self.files.pasted.take() else {
			return false;
		};
		#[cfg(native)]
		{
			let Some(name) = save_pasted(self, id, &image) else {
				stencil_kit::toast(
					&mut self.ui,
					&stencil_i18n::tr!(
						"files_carly.file_editor_host.the_pasted_image_can_t_be_saved_here"
					),
					"",
				);
				return false;
			};
			let txs = self
				.editor(id)
				.and_then(|EditorMut { ui, view, doc }| {
					let mut doc = doc?;
					Some(view.markdown_mut()?.insert_image(ui, &mut doc, &name))
				})
				.unwrap_or_default();
			for tx in &txs {
				self.edited(id, tx);
			}
			if !txs.is_empty() {
				self.selection_changed(id);
			}
			true
		}
		#[cfg(wasm)]
		{
			let _ = (id, image);
			false
		}
	}

	fn link_path(&self, id: u64, path: &Path) -> Option<String> {
		let block = self.session.pane(id).and_then(Pane::file)?;
		if block.is_note() || !crate::session::hosts::on_this_machine(block.file.host) {
			return None;
		}
		relative_link(&block.file.dir(), path)
	}

	fn popup(
		&mut self,
		_id: u64,
		x: f32,
		y: f32,
		invoker: NodeId,
		items: Vec<MenuItem<Self>>,
	) -> Option<MenuHandle> {
		crate::view::menus::toggle_at(self, invoker, x, y, items)
	}

	fn record(&mut self, id: u64, record: usize) {
		record::open(self, id, record);
	}

	fn crumb(&mut self, id: u64, at: Crumb, crumb: NodeId) {
		// A draft is in no folder.
		if id == crate::view::draft::BLOCK {
			return;
		}
		crate::view::crumbs::open(self, id, at, crumb);
	}

	fn history(&mut self, id: u64, forward: bool) -> bool {
		let went = self.session.file_history(id, forward);
		if went {
			self.render();
		}
		went
	}

	fn markdown_chord(&self, press: &KeyPress) -> Option<stencil_editor::markdown::keys::Chord> {
		crate::view::keys::markdown_chord(self, press)
	}

	/// Auto-save on focus change: focus went somewhere outside block `id`.
	fn focus_left(&mut self, id: u64) {
		phone::keyboard_moved(self);
		if self.session.settings.files.auto_save != AutoSave::OnFocusChange
			|| self
				.stage
				.file(id)
				.is_some_and(|v| v.contains_focus(&self.ui))
		{
			return;
		}
		if let Some(doc) = self.files.doc_of_block(id).map(|d| d.id) {
			auto_save(self, doc);
		}
	}

	/// A notebook's cell editor makes its cell the selection; which pane
	/// has focus the stage's pane listeners decide, as for every block.
	fn activate(&mut self, id: u64) {
		phone::keyboard_moved(self);
		crate::view::notebook::activate(self, id);
	}

	fn media(&mut self, id: u64) -> Option<stencil_editor::MediaMut<'_, Self>> {
		if id == crate::view::lightbox::MODEL {
			return crate::view::lightbox::media(self);
		}
		if crate::view::surface_media::owns(id) {
			return crate::view::surface_media::media(self, id);
		}
		if crate::view::git::diff::media::owner(id).is_some()
			&& crate::view::git::editor::hosts(self, id)
		{
			return crate::view::git::diff::media::media(self, id);
		}
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(stencil_editor::MediaMut { ui, view: view.media_mut() })
	}

	fn image(&mut self, id: u64) -> Option<stencil_editor::ImageMut<'_, Self>> {
		if id == crate::view::lightbox::BLOCK {
			return crate::view::lightbox::image(self);
		}
		if crate::view::surface_media::owns(id) {
			return crate::view::surface_media::image(self, id);
		}
		if crate::view::git::editor::hosts(self, id) {
			return crate::view::git::diff::media::image(self, id);
		}
		if crate::view::sqlite::code_of(id).is_some() {
			return crate::view::sqlite::image(self, id);
		}
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(stencil_editor::ImageMut { ui, view: view.image_mut()? })
	}

	fn audio(&mut self, id: u64) -> Option<stencil_editor::AudioMut<'_, Self>> {
		if crate::view::surface_media::owns(id) {
			let stencil_editor::MediaMut { ui, view } = crate::view::surface_media::media(self, id)?;
			return Some(stencil_editor::AudioMut { ui, view: view.audio_mut()? });
		}
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(stencil_editor::AudioMut { ui, view: view.audio_mut()? })
	}

	fn video(&mut self, id: u64) -> Option<stencil_editor::VideoMut<'_, Self>> {
		if crate::view::surface_media::owns(id) {
			let stencil_editor::MediaMut { ui, view } = crate::view::surface_media::media(self, id)?;
			return Some(stencil_editor::VideoMut { ui, view: view.video_mut()? });
		}
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(stencil_editor::VideoMut { ui, view: view.video_mut()? })
	}

	fn slides(&mut self, id: u64) -> Option<stencil_editor::SlidesMut<'_, Self>> {
		let EditorMut { ui, view, .. } = self.editor(id)?;
		Some(stencil_editor::SlidesMut { ui, view: view.slides_mut()? })
	}

	fn copy_image(&mut self, _id: u64, data: stencil_window::ClipboardData) {
		self.system.set_clipboard(data);
	}

	fn run_script(&mut self, id: u64, script: &str, command: &str, cwd: &Path) {
		super::data::run_script(self, id, script, command, cwd);
	}

	fn run_command(&mut self, id: u64, command: &str, cwd: &Path) {
		super::data::run_command(self, id, command, cwd);
	}

	fn open_beside(&mut self, id: u64, path: &Path, key: &[String]) {
		super::data::open_beside(self, id, path, key);
	}

	fn check_path(&mut self, id: u64, rel: &str) {
		super::gitfiles::check_path(self, id, rel);
	}

	fn action_tags(&mut self, id: u64, repo: &str) {
		super::gitfiles::action_tags(self, id, repo);
	}

	fn git_op(&mut self, id: u64, op: stencil_editor::GitOp) {
		super::gitfiles::git_op(self, id, op);
	}

	fn open_url(&mut self, url: &str) {
		self.system.open_url(url.to_owned());
	}

	fn request_paste(&mut self, _id: u64) {
		// The window reads the clipboard and pastes into the focused view.
		self.input.paste = Some(crate::view::Paste::Text);
	}

	fn open_attachment(&mut self, id: u64, name: &str, bytes: Arc<[u8]>) {
		#[cfg(native)]
		{
			let safe_name = Path::new(name)
				.file_name()
				.and_then(|n| n.to_str())
				.filter(|n| !n.is_empty() && *n != "." && *n != "..")
				.unwrap_or("attachment");
			match LocalCopy::write(id, std::ffi::OsStr::new(safe_name), &bytes) {
				Ok(copy) => {
					let path = copy.path().to_path_buf();
					self.files.attachments.push(copy);
					open_from(self, Open::new(FileRef::local(path), Where::Tab), plugins::Origin::Link);
				},
				Err(error) => {
					tracing::warn!(id, name, %error, "cannot write document attachment");
				},
			}
		}
		#[cfg(wasm)]
		{
			let _ = (id, name, bytes);
		}
	}
}
