//! The code views' host ([`CodeHost`] for the window), routing SQLite and
//! notebook cells to their blocks.

use super::*;

impl CodeHost for Tern {
	fn code(&mut self, id: u64, slot: u32) -> Option<stencil_code::CodeMut<'_, Self>> {
		if crate::view::sqlite::code_of(id).is_some() {
			return crate::view::sqlite::code(self, id);
		}
		if crate::view::notebook::code_of(id).is_some() {
			return crate::view::notebook::code(self, id);
		}
		if slot != 0 {
			return None;
		}
		let EditorMut { ui, view, doc } = self.editor(id)?;
		let doc = doc?;
		Some(stencil_code::CodeMut { ui, view: view.code_mut()?, doc })
	}

	fn edited(&mut self, id: u64, tx: &Transaction) {
		if crate::view::sqlite::code_of(id).is_some() {
			crate::view::sqlite::edited(self, id, tx);
			return;
		}
		if crate::view::notebook::code_of(id).is_some() {
			crate::view::notebook::edited(self, id, tx);
			return;
		}
		// A draft is the view's own text until it goes back to its composer.
		if id == crate::view::draft::BLOCK {
			crate::view::draft::edited(self);
			return;
		}
		let Some(doc) = self.files.doc_of_block(id).map(|d| d.id) else {
			return;
		};
		self.files.client.edit(doc, &tx.changes);
		predict::on_edited(self, id);
		nav::remap_doc(self, doc, &tx.changes);
		// A note is never dirty (its hub saves it by itself).
		let dirty = self.files.client.dirty(doc);
		edited_for_auto_save(self, doc, dirty);
		let already = self
			.session
			.pane(id)
			.and_then(Pane::file)
			.is_some_and(|b| b.dirty == dirty && !(dirty && b.preview));
		// A note's first line names it: the header and tab follow as it is
		// typed.
		let title = |app: &Self| {
			app.session
				.pane(id)
				.and_then(Pane::file)
				.and_then(|b| b.title.clone())
		};
		let before = title(self);
		name_notes(self);
		let retitled = title(self) != before;
		if !already || retitled {
			mark_dirty(self, doc, dirty);
			self.render();
		} else {
			// Other blocks on the same document repaint; the header is as
			// it was.
			let others: Vec<u64> = self
				.files
				.blocks
				.iter()
				.filter(|s| s.doc == doc && s.id != id)
				.map(|s| s.id)
				.collect();
			let text = self.files.doc(doc).and_then(|d| d.text.clone());
			if let Some(text) = text {
				for other in others {
					if let Some(view) = self.stage.file_mut(other) {
						view.show(&mut self.ui, Some(&text.borrow()));
					}
				}
			}
		}
	}

	fn open(&mut self, id: u64, target: &OpenTarget, mods: Modifiers) {
		// A line of the draft goes in the draft's view.
		if id == crate::view::draft::BLOCK
			&& let OpenTarget::Path { path, line: Some(line), col, .. } = target
			&& path.is_empty()
		{
			crate::view::draft::goto(self, line.saturating_sub(1), col.unwrap_or(1).saturating_sub(1));
			return;
		}
		// A link in the peek opens as one in the block it peeks from, one
		// in the draft from its composer's pane.
		let id = if id == crate::view::quicklook::BLOCK {
			crate::view::quicklook::owner(self).unwrap_or(id)
		} else if id == crate::view::draft::BLOCK {
			crate::view::draft::owner(self).unwrap_or(id)
		} else {
			id
		};
		match target {
			OpenTarget::Path { path, line, col, .. } if path.is_empty() => {
				if let Some(line) = line {
					goto(self, id, line.saturating_sub(1), col.unwrap_or(1).saturating_sub(1));
				}
			},
			OpenTarget::Path { path, line, col, fragment } => {
				let Some(file) = linked_file(self, id, path) else {
					return;
				};
				let how = if mods.alt {
					Where::Beside
				} else {
					Where::Replace(id)
				};
				let open = Open { file, line: *line, col: *col, how };
				let opened = open_from(self, open, plugins::Origin::Link);
				// A Markdown file scrolls to the heading its text names once
				// that arrives; a scene's viewpoint binds once its model view
				// parsed it.
				if let (Some(name), Some(block)) = (
					fragment,
					opened
						.block()
						.and_then(|b| self.session.pane_mut(b))
						.and_then(Pane::file_mut),
				) {
					if block.kind == Kind::Markdown {
						block.heading = Some(name.clone());
					} else {
						block.viewpoint = Some(name.clone());
					}
					self.render();
				}
			},
			OpenTarget::Url(url) => {
				if crate::view::routed_link(self, id, url, mods) {
					return;
				}
				if mods.alt {
					self.session.focus(id);
					crate::view::browser::open(self, url);
				} else {
					self.system.open_url(url.clone());
				}
			},
			OpenTarget::Anchor(anchor) => {
				let Self { ui, stage, files, .. } = self;
				if let (Some(view), Some(text)) =
					(stage.file_mut(id), files.doc_of_block(id).and_then(|d| d.text.clone()))
				{
					view.goto_anchor(ui, &text.borrow(), anchor);
				}
			},
		}
	}

	fn menu(&mut self, id: u64, x: f32, y: f32, at: MenuContext) {
		if id == crate::view::draft::BLOCK {
			crate::view::draft::menu(self, x, y, &at);
			return;
		}
		if crate::view::surface_media::owns(id) {
			if let MenuContext::Image { pixel } = at {
				crate::view::surface_media::menu(self, id, x, y, pixel.is_some());
			}
			return;
		}
		if crate::view::sqlite::code_of(id).is_some() {
			crate::view::sqlite::editor_menu(self, id, x, y, &at);
			return;
		}
		if crate::view::notebook::code_of(id).is_some() {
			crate::view::notebook::editor_menu(self, id, x, y, &at);
			return;
		}
		if id == crate::view::lightbox::BLOCK {
			if let MenuContext::Image { pixel } = at {
				crate::view::lightbox::menu(self, x, y, pixel.is_some());
			}
			return;
		}
		if crate::view::git::editor::hosts(self, id) {
			crate::view::git::editor::menu(self, id, x, y, at);
			return;
		}
		menu(self, id, x, y, &at);
	}

	fn keeps(&self, press: &KeyPress) -> bool {
		if crate::view::git::editor::keeps(self, press) {
			return true;
		}
		if crate::view::sqlite::keeps(self, press) {
			return true;
		}
		if crate::view::notebook::keeps(self, press) {
			return true;
		}
		crate::view::lightbox::keeps(self, &press.key, press.mods)
			|| crate::view::keys::kept_in_file(self, press)
	}

	fn chord(&self, press: &KeyPress) -> Option<stencil_code::keys::Chord> {
		crate::view::keys::code_chord(self, press)
	}

	fn set_font_size(&mut self, id: u64, px: u16) {
		if crate::view::git::editor::hosts(self, id) {
			crate::view::git::diff::set_font_size(self, id, px);
			return;
		}
		if crate::view::sqlite::code_of(id).is_some() {
			crate::view::sqlite::set_font_size(self, id, px);
			return;
		}
		if crate::view::notebook::code_of(id).is_some() {
			crate::view::notebook::set_font_size(self, id, px);
			return;
		}
		self.session.set_editor_font(px);
		self.render();
	}

	fn toggle_wrap(&mut self, id: u64) {
		EditorHost::action(self, id, FileAction::ToggleWrap);
	}

	fn selection_changed(&mut self, id: u64) {
		if id == crate::view::draft::BLOCK {
			crate::view::draft::facts(self);
			return;
		}
		if crate::view::git::editor::hosts(self, id) {
			crate::view::git::editor::selection_changed(self, id);
			return;
		}
		if crate::view::sqlite::code_of(id).is_some() {
			crate::view::sqlite::selection_changed(self, id);
			return;
		}
		if crate::view::notebook::code_of(id).is_some() {
			crate::view::notebook::selection_changed(self, id);
			return;
		}
		crate::view::stage::sync_heads(self);
		crate::view::widgets::sync(self);
		lsp::dismiss_completion_for(self, id);
		lsp::hover::dismiss_for(self, id);
		predict::on_selection_changed(self, id);
		record_soon(self);
	}

	fn open_commit(&mut self, id: u64, sha: &str) {
		super::blame::open_commit(self, id, sha);
	}

	fn stage(&mut self, id: u64, hunk: String) {
		if crate::view::git::editor::hosts(self, id) {
			crate::view::git::editor::stage(self, id, hunk);
			return;
		}
		let Some(doc) = self.files.block(id).map(|s| s.doc) else {
			return;
		};
		self.files.client.stage(doc, hunk);
		if let Some(d) = self.files.doc_mut(doc) {
			d.staging += 1;
		}
	}

	fn peek(&mut self, id: u64, target: &OpenTarget, at: stencil_ui::gfx::Rect) -> bool {
		if id == crate::view::quicklook::BLOCK || id == crate::view::draft::BLOCK {
			return false;
		}
		// On the phone a long press on a path lifts Quick Look with its menu.
		if crate::view::phone::on(self)
			&& let OpenTarget::Path { path, line, .. } = target
			&& !path.is_empty()
			&& let Some(file) = linked_file(self, id, path)
		{
			return quick_look(self, file, *line, at, None);
		}
		crate::view::quicklook::open(self, id, target, at)
	}

	fn code_exit(&mut self, id: u64, _slot: u32, exit: stencil_code::Exit) {
		if crate::view::notebook::code_of(id).is_some() {
			crate::view::notebook::code_exit(self, id, exit);
		}
	}

	fn feel(&mut self, feel: stencil_code::Feel) {
		use crate::view::touch::Haptic;
		let h = match feel {
			stencil_code::Feel::Selection => Haptic::Selection,
			stencil_code::Feel::Light => Haptic::Light,
			stencil_code::Feel::Medium => Haptic::Medium,
			stencil_code::Feel::Success => Haptic::Success,
			stencil_code::Feel::Warning => Haptic::Warning,
			stencil_code::Feel::Error => Haptic::Error,
		};
		crate::view::touch::haptic(self, h);
	}

	fn atom_hover(&mut self, id: u64, _slot: u32, hover: Option<stencil_code::AtomHover>) {
		// The draft's attachment labels peek at their attachment.
		if id == crate::view::draft::BLOCK {
			crate::view::draft::atom_hover(self, hover);
		}
	}

	fn inline_ai_submit(&mut self, id: u64, slot: u32, request: stencil_code::InlineAiRequest) {
		inline_ai::submit(self, id, slot, request);
	}

	fn inline_ai_cancel(&mut self, id: u64, slot: u32) {
		inline_ai::cancel(self, id, slot);
	}

	fn undoable(&mut self, id: u64, slot: u32, what: stencil_code::Undoable) {
		// A draft offers no Undo toast: ⌘Z undoes in it.
		if id == crate::view::draft::BLOCK {
			return;
		}
		undo::offer(self, id, slot, what);
	}

	fn run_target(&mut self, id: u64, runnable: &stencil_code::Runnable) {
		let Some(file) = self
			.session
			.pane(id)
			.and_then(Pane::file)
			.map(|b| b.file.clone())
		else {
			return;
		};
		let mut cwd = file.dir();
		// For Cargo targets, walk up to the nearest crate directory holding
		// `Cargo.toml` so `cargo test` / `cargo run` executes in the right root.
		if runnable.command.starts_with("cargo ") {
			let mut dir = cwd.as_path();
			loop {
				if dir.join("Cargo.toml").is_file() {
					cwd = dir.to_path_buf();
					break;
				}
				let Some(parent) = dir.parent() else {
					break;
				};
				dir = parent;
			}
		}
		super::data::run_script(self, id, &runnable.symbol, &runnable.command, &cwd);
	}

	fn refused(&mut self, id: u64) {
		if id == crate::view::draft::BLOCK {
			return;
		}
		if crate::view::git::editor::hosts(self, id) {
			crate::view::git::editor::refused(self, id);
			return;
		}
		if crate::view::sqlite::code_of(id).is_some() {
			crate::view::sqlite::refused(self, id);
			return;
		}
		if crate::view::notebook::code_of(id).is_some() {
			return;
		}
		if let Some(view) = self.stage.file(id) {
			view.flash_lock(&mut self.ui);
		}
		if self.files.told.contains(&id) {
			return;
		}
		self.files.told.push(id);
		let Some(name) = self
			.session
			.pane(id)
			.and_then(Pane::file)
			.map(|b| b.file.name().to_owned())
		else {
			return;
		};
		stencil_kit::toast_level(
			&mut self.ui,
			stencil_kit::ToastLevel::Info,
			&stencil_i18n::tr!(
				"files_carly.file_code_host.name_is_read_only",
				name = stencil_i18n::Arg::display(&name)
			),
			&stencil_i18n::tr!("files_carly.file_code_host.save_as_to_keep_changes_s"),
		);
	}

	fn lsp_key(&mut self, id: u64, press: &KeyPress) -> bool {
		lsp::on_key(self, id, press)
	}

	fn lsp_click(
		&mut self,
		id: u64,
		byte: usize,
		mods: Modifiers,
		fallback: Option<&OpenTarget>,
	) -> bool {
		lsp::on_cmd_click(self, id, byte, mods, fallback)
	}

	fn lsp_hover(&mut self, id: u64, point: Option<stencil_ui::gfx::Vec2>) {
		lsp::hover::moved(self, id, point);
	}

	fn lsp_blur(&mut self, id: u64) {
		lsp::dismiss_completion_for(self, id);
	}

	fn lsp_typed(&mut self, id: u64, text: &str) {
		lsp::on_typed(self, id, text);
	}

	fn vim_ex(&mut self, id: u64, cmd: stencil_vim::ExCommand) {
		use stencil_vim::ExCommand;
		match cmd {
			ExCommand::Write { path: None } => save(self, id),
			ExCommand::Write { path: Some(path) } => {
				if let Some(doc) = self.files.doc_of_block(id).map(|d| d.id) {
					let resolved = linked_file(self, id, &path)
						.map(|f| f.path)
						.unwrap_or_else(|| PathBuf::from(path));
					let version = self
						.files
						.doc(doc)
						.and_then(|d| d.text.as_ref())
						.map_or_default(|t| t.borrow().version);
					EditorHost::save(self, id, SaveRequest {
						version,
						as_path: Some(resolved),
						ask: false,
					});
				}
			},
			ExCommand::Quit { force: true } => {
				close_now(self, id);
			},
			ExCommand::Quit { force: false } => {
				crate::view::guard::close(self, crate::view::guard::Target::Pane(id));
			},
			ExCommand::WriteQuit => {
				save(self, id);
				crate::view::guard::close(self, crate::view::guard::Target::Pane(id));
			},
			ExCommand::Edit(path) => {
				if let Some(file) = linked_file(self, id, &path) {
					open_from(self, Open::new(file, Where::Replace(id)), plugins::Origin::Link);
				}
			},
			ExCommand::Split { vertical, path } => {
				let target = path
					.as_deref()
					.and_then(|p| linked_file(self, id, p))
					.or_else(|| {
						self
							.session
							.pane(id)
							.and_then(Pane::file)
							.map(|b| b.file.clone())
					});
				if let Some(file) = target {
					let how = if vertical {
						Where::Beside
					} else {
						Where::Below
					};
					open(self, Open::new(file, how));
				}
			},
			ExCommand::SetOption(_) | ExCommand::NoHlSearch => {},
		}
		self.render();
	}

	fn jump_record(&mut self, id: u64, offset: usize) {
		nav::record_offset(self, id, offset);
	}

	fn jump_nav(&mut self, _id: u64, forward: bool) -> bool {
		nav::step(self, forward)
	}
}
