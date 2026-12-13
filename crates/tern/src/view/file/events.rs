//! The file service's events drained into the documents.

use std::borrow::Cow;

use super::*;

/// Drains the file service's events into the documents and hands landed
/// web images to their views; re-renders what changed.
pub fn poll(app: &mut Tern) {
	let _span = tracing::trace_span!("file_poll").entered();
	web::land(app);
	let now = app.ui.now;
	let events: Vec<FileEvent> = app.files.client.poll().collect();
	if events.is_empty() {
		return;
	}
	let mut render = false;
	for event in events {
		if app.files.hold && held_back(&app.files, &event) {
			app.files.held.push(event);
			continue;
		}
		render |= apply(app, event, now);
	}
	// Loads that ended let the handles' waiting text and saves go.
	render |= flush_handles(app);
	// Saves that ended let a tab or session waiting on them close.
	render |= poll_close(app);
	if render {
		app.render();
	}
}

/// Holds every load after its document's first chunk (`file hold`), or
/// lets what was held land (`file release`): a load shot mid-way shows the
/// same progress in every run, however fast the disk reads.
pub fn hold_loads(app: &mut Tern, hold: bool) {
	app.files.hold = hold;
	if hold {
		return;
	}
	let now = app.ui.now;
	let mut render = false;
	for event in std::mem::take(&mut app.files.held) {
		render |= apply(app, event, now);
	}
	render |= flush_handles(app);
	if render {
		app.render();
	}
}

/// Whether `event` waits while loads are held: what reaches a document
/// after its first chunk, and anything behind an event held already.
pub(super) fn held_back(files: &Files, event: &FileEvent) -> bool {
	let Some(doc) = held_doc(event) else {
		return false;
	};
	files.held.iter().any(|e| held_doc(e) == Some(doc))
		|| files
			.doc(doc)
			.is_some_and(|d| matches!(d.load, Load::Loading { done, .. } if done > 0))
}

/// The document a load's event is for (its metadata, a chunk, its end).
pub(super) const fn held_doc(event: &FileEvent) -> Option<u64> {
	match event {
		FileEvent::Meta { doc, .. } | FileEvent::Chunk { doc, .. } | FileEvent::Loaded { doc } => {
			Some(*doc)
		},
		_ => None,
	}
}

/// Applies one file service event; whether the blocks need a render.
pub(super) fn apply(app: &mut Tern, event: FileEvent, now: f64) -> bool {
	let waker = app.files.waker.clone();
	match event {
		FileEvent::Meta { doc, meta, size, first, .. } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			// The disk holds the text now: no conflict is left to resolve.
			let clean = meta.clean && !first;
			if clean && d.bar == Bar::Conflict {
				d.bar = Bar::None;
			}
			d.size = size;
			d.new_file = meta.disk.is_none() && first;
			d.disk = meta.disk;
			d.mtime = meta.disk.map(|disk| disk.mtime);
			let tier = stencil_code::limits::Tier::of(size);
			d.read_only = if tier.editable() {
				meta.read_only.then(|| {
					stencil_i18n::tr!(
						"files_carly.file_events.you_don_t_have_permission_to_change_this_file"
					)
					.into_owned()
				})
			} else {
				tier.reason().map(Cow::into_owned)
			};
			d.restored = meta.restored;
			let kind = if matches!(
				d.kind,
				Kind::Markdown
					| Kind::Vector
					| Kind::Model
					| Kind::Document
					| Kind::Markup
					| Kind::Diagram
					| Kind::Data
					| Kind::Manifest
					| Kind::Lockfile
					| Kind::Tasks
					| Kind::Rules
					| Kind::Unsupported
			) {
				d.kind
			} else {
				Kind::Code
			};
			d.kind = kind;
			if first || d.text.is_none() {
				let mut file_meta = FileMeta::new(meta.path.clone(), kind, size, meta.text, meta.lossy);
				file_meta.read_only.clone_from(&d.read_only);
				d.text = Some(Rc::new(RefCell::new(Document::new(Rope::new(), file_meta, &waker))));
				d.load = Load::Loading { done: 0, total: size };
			} else if let Some(text) = &d.text {
				let mut text = text.borrow_mut();
				text.meta.stored = meta.text;
				text.meta.lossy = meta.lossy;
				text.meta.read_only.clone_from(&d.read_only);
				text.meta.size = size;
			}
			if clean {
				let dirty = app.files.client.dirty(doc);
				mark_dirty(app, doc, dirty);
			}
			true
		},
		FileEvent::Chunk { doc, offset, text, done, total } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			if let Some(buffer) = &d.text {
				let mut buffer = buffer.borrow_mut();
				if offset == 0 && !buffer.text.is_empty() {
					buffer.reset(text);
				} else {
					buffer.append(text);
				}
			}
			d.load = Load::Loading { done, total };
			true
		},
		FileEvent::Loaded { doc } => {
			let Files { docs, doc_index, seeds, client: files, .. } = &mut app.files;
			let Some(d) = doc_index.get(&doc).copied().and_then(|i| docs.get_mut(i)) else {
				return false;
			};
			d.load = Load::Ready;
			let mine = d.mine.take();
			tracing::debug!(id = doc, path = %d.file.path.display(), "file loaded");
			let seed = seeds
				.iter()
				.position(|(file, _)| *file == d.file)
				.map(|at| seeds.swap_remove(at).1);
			if let Some(text) = &d.text {
				let mut text = text.borrow_mut();
				// The seed is not the user's edit: undo never takes it out.
				if let Some(seed) = seed.filter(|_| text.text.is_empty()) {
					let changes = ChangeSet::insert(0, 0, seed);
					text.apply_remote(&changes);
					files.edit(doc, &changes);
				}
				let detected = stencil_textbuf::encoding::Indent::detect(&text.text);
				if let Some(indent) = detected {
					text.meta.indent = indent;
				}
				// A text model, markup document, or text-based Card file is
				// settled by its content: a PLY header makes any file a model,
				// a `.ply` without it is text, and a markup file without a
				// matching converter falls back to code.
				if matches!(
					d.kind,
					Kind::Code | Kind::Model | Kind::Document | Kind::Markup | Kind::Unsupported
				) {
					let len = text.text.len();
					let head = text
						.text
						.text(0..text.text.floor_char(len.min(stencil_editor::SNIFF_LEN)));
					let kind = stencil_editor::sniff(&d.file.path, head.as_bytes());
					if matches!(
						kind,
						Kind::Code
							| Kind::Model
							| Kind::Document
							| Kind::Markup
							| Kind::Unsupported
							| Kind::Archive
					) && kind != d.kind
					{
						d.kind = kind;
						text.meta.kind = kind;
					}
				}
			}
			if let Some(mine) = mine {
				reopened(app, doc, mine, now);
			}
			true
		},
		FileEvent::Reopened { doc, meta, version, size, dirty } => {
			// The hub lost the buffer (a restart without its journal, a clean
			// one let go while the link was down): the fresh text follows as
			// chunks over this window's, kept until it has loaded.
			if let Some(d) = app.files.doc_mut(doc) {
				if d.mine.is_none()
					&& let Some(text) = &d.text
				{
					d.mine = Some(Mine {
						text: text.borrow().text.snapshot(),
						dirty,
						disk: d.disk,
						conflict: d.bar == Bar::Conflict,
					});
				}
				d.disk_seq += 1;
			}
			apply(app, FileEvent::Meta { doc, meta, version, size, first: false }, now)
		},
		FileEvent::Bytes { ticket, offset, bytes, size, last } => {
			if let Some(at) = app.files.fetches.iter().position(|f| f.ticket == ticket) {
				let fetch = &mut app.files.fetches[at];
				fetch.size = size;
				// A profile parses each piece as it comes.
				if let Fetching::Profile(block) = fetch.what {
					if last {
						app.files.fetches.remove(at);
					}
					return crate::view::profiler::piece(app, block, ticket, &bytes, size, last);
				}
				// A download writes each piece as it comes.
				#[cfg(desktop)]
				if let Fetching::Download(job) = fetch.what {
					if last {
						app.files.fetches.remove(at);
					}
					return crate::view::transfer::piece(app, job, ticket, &bytes, size, last);
				}
				// A page's file goes to the page as it comes.
				#[cfg(native)]
				if let Fetching::Page(ask) = &fetch.what {
					ask.piece(bytes, size, last);
					if last {
						app.files.fetches.remove(at);
					}
					return false;
				}
				if let Fetching::Copy(doc, file, _) = &mut fetch.what {
					let doc = *doc;
					if let Err(error) = std::io::Write::write_all(file, &bytes) {
						tracing::warn!(id = doc, error = %error, "cannot write fetched file");
						app.files.fetches.remove(at);
						let error = wire::Error::Io(error.to_string());
						if crate::view::surface_media::owns(doc) {
							crate::view::surface_media::unread(app, doc, &error);
						} else if let Some(d) = app.files.doc_mut(doc) {
							d.load = Load::Failed(failure(&error));
						}
						return true;
					}
					if !last {
						if let Some(d) = app.files.doc_mut(doc) {
							d.load = Load::Loading { done: offset + bytes.len() as u64, total: size };
						}
						return true;
					}
				} else {
					fetch.bytes.extend_from_slice(&bytes);
				}
				if last {
					let fetch = app.files.fetches.remove(at);
					// A block reads its bytes when it next renders.
					let block = matches!(fetch.what, Fetching::Block(..));
					fetched(app, fetch);
					return block;
				}
				return false;
			}
			let Some(d) = app
				.files
				.docs
				.iter_mut()
				.find(|d| d.fetch.as_ref().is_some_and(|f| f.0 == ticket))
			else {
				return false;
			};
			let Some((_, buffer)) = d.fetch.as_mut() else {
				return false;
			};
			if buffer.capacity() == 0 {
				buffer.reserve_exact(usize::try_from(size).unwrap_or(0));
			}
			let at = usize::try_from(offset).unwrap_or(usize::MAX);
			if buffer.len() == at {
				buffer.extend_from_slice(&bytes);
			}
			d.size = size;
			if last {
				let (_, buffer) = d.fetch.take().unwrap_or_default();
				let head = &buffer[..buffer.len().min(stencil_editor::SNIFF_LEN)];
				// The hub found it binary: content that sniffs as text
				// (NULs past the window) still shows as hex, except compressed
				// markup (e.g. gzipped man pages) which MarkupView reads from
				// bytes.
				let kind = stencil_editor::sniff(&d.file.path, head);
				d.kind = if kind.is_text() && kind != Kind::Markup {
					Kind::Hex
				} else {
					kind
				};
				d.bytes = Some(Arc::from(buffer));
				d.load = Load::Ready;
			} else {
				d.load = Load::Loading { done: offset + bytes.len() as u64, total: size };
			}
			true
		},
		FileEvent::Watched { doc, stat } => {
			watched(app, doc, stat);
			false
		},
		FileEvent::Found { ticket, root, files, done, capped } => {
			if !crate::view::search::found(app, ticket, &root, &files, done, capped) {
				crate::view::palette::found(app, ticket, &root, files, done, capped);
			}
			false
		},
		FileEvent::Replaced { ticket, files_changed, replacements, open_buffers_updated, errors } => {
			crate::view::search::replaced(
				app,
				ticket,
				files_changed,
				replacements,
				open_buffers_updated,
				errors,
			);
			false
		},
		FileEvent::Formatted { ticket, text, formatter, error } => {
			format::formatted(app, ticket, text, formatter, error)
		},
		FileEvent::WorkspaceSymbols { ticket, root, symbols, done } => {
			crate::view::palette::workspace_symbols_found(app, ticket, &root, symbols, done);
			false
		},
		FileEvent::Stat { ticket, stat, .. } => {
			if let Some(at) = app.files.stats.iter().position(|(t, _)| *t == ticket) {
				let (_, reply) = app.files.stats.swap_remove(at);
				reply(app, stat);
				return true;
			}
			crate::view::termlinks::answer(app, ticket, stat.ok().map(|s| s.kind))
		},
		FileEvent::Edited { doc, changes, origin, ack } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			if !ack && let Some(text) = &d.text {
				let mut text = text.borrow_mut();
				// The text here and the one the replica's changes track parted:
				// read it again rather than apply a change made against another.
				if changes.base_len() != text.text.len() {
					drop(text);
					app.files.client.resync(doc);
					return false;
				}
				if origin == Origin::Replace {
					let before = stencil_textbuf::Selections::caret(0);
					let after = before.mapped(&changes);
					let tx = Transaction {
						changes: changes.clone(),
						before,
						after,
						kind: stencil_textbuf::EditKind::Replace,
						at_ms: now,
					};
					text.apply(&tx);
				} else {
					text.apply_remote(&changes);
				}
			}
			if origin == Origin::Disk {
				d.updated = Some(now);
				d.disk_seq += 1;
			}
			let dirty = app.files.client.dirty(doc);
			mark_dirty(app, doc, dirty);
			if ack {
				lsp::sync_queries(app);
			}
			!ack
		},
		FileEvent::Saved { doc, disk, clean } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			// Whose save it is: a clean one wrote what every save asked so
			// far would have.
			let savers: Vec<Option<(DocHandle, bool)>> = if clean {
				d.savers.drain(..).collect()
			} else {
				d.savers.pop_front().into_iter().collect()
			};
			let handles: Vec<(DocHandle, bool)> = savers.into_iter().flatten().collect();
			if handles.is_empty() {
				d.disk_seq += 1;
			}
			d.saving = None;
			d.save_failed = None;
			if clean {
				d.saved = Some(app.ui.now);
				d.saved_undo = d.text.as_ref().map_or(0, |t| t.borrow().history.undo_len());
			}
			tracing::debug!(id = doc, path = %d.file.path.display(), clean, "file saved");
			d.disk = Some(disk);
			d.mtime = Some(disk.mtime);
			d.new_file = false;
			d.bar = Bar::None;
			d.restored = false;
			d.auto = false;
			// Typed while it saved: that text is still this window's to write.
			d.edited &= !clean;
			let later = d.edited && d.auto_at.is_none();
			let leaving = std::mem::take(&mut d.leaving);
			mark_dirty(app, doc, !clean);
			for (id, leave) in leaving {
				match leave {
					Leave::Close => app.session.close_pane(id),
					Leave::Table => swap_to_table(app, id),
					Leave::Stage => disk::staged(app, id),
				}
			}
			if later && let AutoSave::AfterDelay(ms) = app.session.settings.files.auto_save {
				auto_save_later(app, doc, ms);
			}
			if clean {
				phone::saved(app);
			}
			for (handle, created) in handles {
				if let Some(b) = app.files.handle_mut(handle) {
					b.save = SaveState::Saved { created };
				}
			}
			app.files.blame.invalidate(doc);
			true
		},
		FileEvent::SaveFailed { doc, failure } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			// A handle's save tells its handle only: no box, no bar.
			if let Some((handle, _)) = d.savers.pop_front().flatten() {
				let state = match failure {
					wire::SaveFailure::Changed(disk) => SaveState::Changed(disk),
					wire::SaveFailure::Error(error) => {
						tracing::warn!(
							id = doc, path = %d.file.path.display(), error = %error,
							"cannot save block document"
						);
						SaveState::Failed(error.to_string())
					},
				};
				if let Some(b) = app.files.handle_mut(handle) {
					b.save = state;
				}
				return true;
			}
			d.saving = None;
			d.leaving.clear();
			let auto = std::mem::take(&mut d.auto);
			let name = d.file.name().to_owned();
			match failure {
				// An auto-save never writes over a change it did not see, and
				// never asks: the conflict bar offers Compare / Keep mine.
				wire::SaveFailure::Changed(disk) if auto => {
					d.disk = Some(disk);
					d.mtime = Some(disk.mtime);
					d.bar = Bar::Conflict;
				},
				wire::SaveFailure::Changed(disk) => {
					let hash = disk.hash;
					let block = app.files.blocks.iter().find(|s| s.doc == doc).map(|s| s.id);
					if let Some(block) = block {
						let message = MessageBox {
							kind:     MessageKind::Warning,
							title:    Some(stencil_i18n::tr!("files_carly.file_events.save").into_owned()),
							message:  stencil_i18n::tr!(
								"files_carly.file_events.\
								 name_changed_on_disk_since_you_opened_it_overwrite",
								name = stencil_i18n::Arg::display(&name)
							),
							detail:   Some(
								stencil_i18n::tr!(
									"files_carly.file_events.compare_shows_the_disk_version_beside_yours"
								)
								.into_owned(),
							),
							buttons:  vec![
								stencil_i18n::tr!("files_carly.file_events.overwrite").into_owned(),
								stencil_i18n::tr!("files_carly.file_events.compare").into_owned(),
								stencil_i18n::tr!("files_carly.file_events.cancel").into_owned(),
							],
							default:  0,
							cancel:   Some(2),
							checkbox: None,
						};
						ask_message(app, message, Ask::Overwrite(block, hash));
					}
				},
				wire::SaveFailure::Error(error) => {
					tracing::warn!(
						id = doc, path = %d.file.path.display(), error = %error, "cannot save file"
					);
					// The block shows the failure inline with the fix
					// (Retry, Save As…, or Create folders).
					d.save_failed = Some(SaveFailed {
						message:        error.to_string(),
						missing_parent: matches!(error, wire::Error::MissingParent),
					});
				},
			}
			cancel_close(app, doc);
			true
		},
		FileEvent::Changed { doc, kind: wire::DiskChange::Binary, .. } => {
			// The hub let go of the text: the blocks start over on the file
			// as a binary opens (an image decodes, the rest shows as hex).
			let Some(file) = app.files.doc_mut(doc).map(|d| d.file.clone()) else {
				return false;
			};
			tracing::debug!(id = doc, path = %file.path.display(), "file turned binary");
			app.session.reset_file(&file);
			app.files.reopen(doc);
			true
		},
		FileEvent::Changed { doc, disk, kind, clean } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			d.disk = disk;
			d.mtime = disk.map(|d| d.mtime);
			d.bar = match kind {
				wire::DiskChange::Deleted => Bar::Deleted { dirty: !clean },
				wire::DiskChange::Modified if !clean => Bar::Conflict,
				wire::DiskChange::Modified | wire::DiskChange::Reloaded | wire::DiskChange::Binary => {
					Bar::None
				},
			};
			if kind == wire::DiskChange::Reloaded {
				d.updated = Some(now);
			}
			true
		},
		FileEvent::Refused { doc, reason } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			d.read_only = Some(reason.clone());
			// The client dropped the saves it held: the handles' end here.
			let savers: Vec<(DocHandle, bool)> = d.savers.drain(..).flatten().collect();
			if let Some(text) = &d.text {
				text.borrow_mut().meta.read_only = Some(reason.clone());
			}
			for (handle, _) in savers {
				if let Some(b) = app.files.handle_mut(handle) {
					b.save = SaveState::Failed(reason.clone());
				}
			}
			true
		},
		FileEvent::Git { doc, bases, staged } => {
			let Some(d) = app.files.doc_mut(doc) else {
				return false;
			};
			let bases = bases.map(|b| stencil_code::git::Bases {
				index: b.index.map(|s| Rope::from(s.as_str())),
				head:  b.head.map(|s| Rope::from(s.as_str())),
				stage: b.stage,
			});
			d.git.clone_from(&bases);
			d.git_known = true;
			if staged.is_some() {
				d.staging = d.staging.saturating_sub(1);
			}
			let name = d.file.name().to_owned();
			let Tern { ui, stage, files, .. } = app;
			let text = files.doc(doc).and_then(|d| d.text.clone());
			for shown in files.blocks.iter().filter(|s| s.doc == doc) {
				if let Some(view) = stage.file_mut(shown.id) {
					view.set_git_bases(ui, text.as_ref().map(|t| t.borrow()).as_deref(), bases.clone());
				}
			}
			match staged {
				Some(Ok(())) => stencil_kit::toast(
					&mut app.ui,
					&stencil_i18n::tr!("files_carly.file_events.staged_change"),
					&name,
				),
				Some(Err(why)) => {
					tracing::warn!(id = doc, error = %why, "cannot stage file change");
					stencil_kit::toast(
						&mut app.ui,
						&stencil_i18n::tr!("files_carly.file_events.couldn_t_stage_the_change"),
						&why,
					);
				},
				None => {},
			}
			true
		},
		FileEvent::Failed { ticket, error } => {
			if crate::view::search::failed(app, ticket, &error) {
				return false;
			}
			if format::format_failed(app, ticket, &error) {
				return true;
			}
			if crate::view::palette::workspace_symbols_failed(app, ticket, &error) {
				return false;
			}
			if crate::view::palette::search_failed(app, ticket, &error) {
				return false;
			}
			if let Some(at) = app.files.stats.iter().position(|(t, _)| *t == ticket) {
				let (_, reply) = app.files.stats.swap_remove(at);
				reply(app, Err(error));
				return true;
			}
			if crate::view::termlinks::answer(app, ticket, None) {
				return true;
			}
			if let Some(at) = app.files.fetches.iter().position(|f| f.ticket == ticket) {
				// A page asking for a file that is not there (its icon) is
				// the page's business.
				#[cfg(native)]
				let page = matches!(app.files.fetches[at].what, Fetching::Page(_));
				#[cfg(not(native))]
				let page = false;
				if page {
					tracing::debug!(id = ticket, error = %error, "page file unread");
				} else {
					tracing::warn!(id = ticket, error = %error, "cannot fetch file bytes");
				}
				let fetch = app.files.fetches.remove(at);
				match fetch.what {
					Fetching::Asset(block, path) => {
						answer_asset(app, block, &path, Err(error.to_string()));
					},
					Fetching::Copy(doc, ..) if crate::view::surface_media::owns(doc) => {
						crate::view::surface_media::unread(app, doc, &error);
					},
					Fetching::Copy(doc, ..) => {
						if let Some(d) = app.files.doc_mut(doc) {
							d.load = Load::Failed(failure(&error));
						}
					},
					Fetching::Media(id) => crate::view::surface_media::unread(app, id, &error),
					Fetching::Peek(n) => crate::view::quicklook::failed(app, n, failure(&error)),
					Fetching::Disk(_) | Fetching::Note(_) => {},
					Fetching::Block(block, key) => {
						app.files.arrived.push((block, key, Err(error.to_string())));
					},
					Fetching::Profile(block) => {
						crate::view::profiler::unread(app, block, ticket, &error);
					},
					#[cfg(desktop)]
					Fetching::Download(job) => crate::view::transfer::unread(app, job, ticket, &error),
					#[cfg(native)]
					Fetching::Page(ask) => {
						ask.fail(error);
						return false;
					},
				}
				return true;
			}
			let Some(at) = app.files.doc_index.get(&ticket).copied().or_else(|| {
				app.files
					.docs
					.iter()
					.position(|d| d.fetch.as_ref().is_some_and(|f| f.0 == ticket))
			}) else {
				return false;
			};
			let d = &mut app.files.docs[at];
			d.error = Some(error.clone());
			// A binary its blocks show (from disk, read whole, paged) follows
			// its file there as a text does ([`watched`]).
			let shown = match error {
				wire::Error::Binary(_) => true,
				wire::Error::TooLarge(_) => crate::session::hosts::on_this_machine(d.file.host),
				_ => false,
			};
			if shown && d.id == ticket {
				app.files.client.watch(d.id, &d.file);
			}
			match error {
				wire::Error::Binary(size) if d.kind == Kind::External => {
					// The platform's reader or player shows it from disk:
					// no bytes to hold here (hex fetches them on demand).
					// A remote file streams to a local copy first.
					d.size = size;
					let (id, file) = (d.id, d.file.clone());
					match ReadFrom::here(file.host, false) {
						ReadFrom::Disk => {
							// The card's Modified row (the hub sent only the size).
							d.mtime = local_mtime(&file.path);
							d.load = Load::Ready;
						},
						// The External card, without a Modified row: the
						// browser has no disk to look the file up on.
						ReadFrom::Nowhere => {
							d.mtime = None;
							d.load = Load::Ready;
						},
						ReadFrom::Copy => copy_external(app, id, &file),
					}
				},
				wire::Error::Binary(size) if crate::session::hosts::on_this_machine(d.file.host) => {
					// A binary on this machine pages from disk into the hex
					// view; only images, models, Word documents, PDFs, archives,
					// slides, fonts and binary data (BSON, MessagePack, CBOR)
					// are read whole (to decode). Audio and
					// video stream from disk while keeping `pages` for hex mode.
					d.size = size;
					let (id, file) = (d.id, d.file.clone());
					match open_pages(&file) {
						Ok((pages, head)) => {
							let kind = stencil_editor::sniff(&file.path, &head);
							if matches!(
								kind,
								Kind::Image
									| Kind::Vector
									| Kind::Model
									| Kind::Document
									| Kind::Pdf
									| Kind::Markup
									| Kind::Archive
									| Kind::Slides
									| Kind::Font
									| Kind::BinaryData
							) {
								fetch_whole(app, &file, size);
							} else if let Some(d) = app.files.doc_mut(id) {
								d.kind = if kind.is_text() { Kind::Hex } else { kind };
								if matches!(d.kind, Kind::Unsupported | Kind::Audio | Kind::Video) {
									// The card's / player's Modified row, as for
									// External.
									d.mtime = local_mtime(&file.path);
								}
								d.pages = Some(pages);
								d.load = Load::Ready;
							}
						},
						Err(error) => {
							tracing::warn!(
								path = %file.path.display(), error = %error, "cannot open file pages"
							);
							d.load = Load::Failed(failure(&wire::Error::Io(error.to_string())));
						},
					}
				},
				wire::Error::TooLarge(size) if crate::session::hosts::on_this_machine(d.file.host) => {
					// Text past the text limit: hex, paged from disk; local audio
					// and video past the text limit still stream natively from disk.
					d.size = size;
					let file = d.file.clone();
					match open_pages(&file) {
						Ok((pages, head)) => {
							let kind = stencil_editor::sniff(&file.path, &head);
							if matches!(kind, Kind::Audio | Kind::Video) {
								d.kind = kind;
								d.mtime = local_mtime(&file.path);
							} else {
								d.kind = Kind::Hex;
								d.read_only = stencil_code::limits::Tier::of(size)
									.reason()
									.map(Cow::into_owned);
							}
							d.pages = Some(pages);
							d.load = Load::Ready;
						},
						Err(error) => {
							tracing::warn!(
								path = %file.path.display(), error = %error, "cannot open file pages"
							);
							d.load = Load::Failed(failure(&wire::Error::Io(error.to_string())));
						},
					}
				},
				wire::Error::Binary(size) => {
					// A remote binary: fetched whole as bytes.
					d.size = size;
					let file = d.file.clone();
					let ticket = app.files.client.bytes(&file, 0..size);
					if let Some(d) = app.files.doc_mut(ticket_owner(&app.files.docs, &file)) {
						d.fetch = Some((ticket, Vec::new()));
						d.load = Load::Loading { done: 0, total: size };
					}
				},
				error => {
					d.fetch = None;
					tracing::warn!(
						id = d.id, path = %d.file.path.display(), error = %error, "cannot load file"
					);
					d.load = Load::Failed(failure(&error));
				},
			}
			true
		},
		FileEvent::LspResponse { ticket, ok, payload_json } => {
			lsp::on_response(app, ticket, ok, payload_json)
		},
		FileEvent::LspDiagnostics { doc, diagnostics } => lsp::on_diagnostics(app, doc, diagnostics),
		FileEvent::LspDisconnected { host } => {
			for doc in app.files.docs.iter().filter(|d| d.file.host == host) {
				app.files.lsp.forget_doc(doc.id);
			}
			true
		},
		FileEvent::LspStatus { doc, server, language, workspace, status, capabilities } => {
			lsp::on_status(app, doc, server, language, workspace, status, capabilities)
		},
	}
}
