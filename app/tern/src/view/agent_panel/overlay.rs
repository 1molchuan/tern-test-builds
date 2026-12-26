//! Anchored glass popovers (desktop) and bottom action sheets (phone) for
//! subtask results, approval review, and follow-up instructions.

#[cfg(native)]
use stencil_i18n::tr;
#[cfg(native)]
use stencil_kit::{FieldAction, FieldHandle, TextField, ToastLevel};
#[cfg(native)]
use stencil_markdown_view::MarkdownView;
#[cfg(native)]
use stencil_ui::{
	Document, EventKind, Key, NodeId, Tag,
	placement::{Overflow, Side},
	top_layer::{Anchor, AnchorPlacement, AnchorSizing, InputTrap, LayerTier},
	ui,
};
#[cfg(native)]
use tern_icons::Icon;
#[cfg(native)]
use tern_surface::tray::Switch;

#[cfg(not(native))]
use super::Tern;
#[cfg(native)]
use super::{
	ItemKey, Tern, delegates, phone,
	state::{PREVIEW_CHARS, SubtaskState, TaskOps, reason_note, truncate_preview},
};
#[cfg(native)]
use crate::view::phone_sheet;
#[cfg(native)]
use crate::{
	attention::{self, broken},
	program::Program,
	session::orchestration::api::{self, Caller, Delivery, Reading, Reply, State},
};

/// Which anchored desktop popover is open.
#[cfg(native)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PopoverKind {
	Result,
	Approval,
	FollowUp,
}

/// Overlay state owned by [`super::Panel`].
#[derive(Default)]
pub(super) struct Overlay {
	#[cfg(native)]
	root:       Option<NodeId>,
	#[cfg(native)]
	kind:       Option<PopoverKind>,
	#[cfg(native)]
	task_id:    Option<String>,
	#[cfg(native)]
	anchor_key: Option<ItemKey>,
	#[cfg(native)]
	field:      Option<FieldHandle>,
	#[cfg(native)]
	interrupt:  bool,
	#[cfg(native)]
	snapshot:   Option<Snapshot>,
	/// The request an approval popover shows ([`api::Question::request`]).
	#[cfg(native)]
	asked:      Option<String>,
	/// Another request took its place since: its answers are not offered
	/// where the old one's were until the user asks to see it.
	#[cfg(native)]
	replaced:   bool,
	/// It stands over the tray of the chat that started the task, and has
	/// nothing to do with the sidebar being open.
	#[cfg(native)]
	from_tray:  bool,
	/// Whether the keys were in the sidebar's list when it opened, which gets
	/// them back. Otherwise the pane does: what is typed to it next must not
	/// run a row's shortcuts.
	#[cfg(native)]
	from_list:  bool,
}

#[cfg(native)]
#[derive(Clone, PartialEq, Eq)]
struct Snapshot {
	state:     State,
	title:     String,
	reply:     Option<String>,
	truncated: bool,
	question:  Option<api::Question>,
	has_pane:  bool,
}

#[cfg(native)]
#[derive(Clone)]
enum PopAction {
	OpenPane(u64),
	Copy(String),
	SwitchTo(PopoverKind),
	Answer { request: String, option: String },
	Renew,
	ToggleInterrupt,
	SubmitFollowUp,
}

impl Overlay {
	/// Whether a desktop anchored popover is currently open for `task_id`.
	#[cfg(native)]
	pub(super) fn is_open_for(&self, task_id: &str) -> bool {
		self.root.is_some() && self.task_id.as_deref() == Some(task_id)
	}

	#[cfg(not(native))]
	pub(super) const fn is_open_for(&self, _task_id: &str) -> bool {
		false
	}

	/// Which popover mode is open for `task_id`, if any.
	#[cfg(native)]
	pub(super) fn open_kind_for(&self, task_id: &str) -> Option<PopoverKind> {
		self.is_open_for(task_id).then_some(self.kind).flatten()
	}

	/// Whether any desktop anchored popover is currently open.
	#[cfg(native)]
	pub(super) const fn is_open(&self) -> bool {
		self.root.is_some()
	}

	#[cfg(not(native))]
	pub(super) const fn is_open(&self) -> bool {
		false
	}
}

/// Closes any open desktop anchored popover, optionally restoring keyboard
/// focus to its originating subtask row.
#[cfg(native)]
pub(super) fn close(app: &mut Tern, restore_focus: bool) {
	let Some(root) = app.agent_panel.overlay.root.take() else {
		return;
	};
	let anchor_key = app.agent_panel.overlay.anchor_key.take();
	let task_id = app.agent_panel.overlay.task_id.take();
	let from_list = app.agent_panel.overlay.from_list;
	let from_tray = std::mem::take(&mut app.agent_panel.overlay.from_tray);
	app.agent_panel.overlay.kind = None;
	app.agent_panel.overlay.field = None;
	app.agent_panel.overlay.interrupt = false;
	app.agent_panel.overlay.snapshot = None;
	app.agent_panel.overlay.asked = None;
	app.agent_panel.overlay.replaced = false;
	if app.ui.contains(root) {
		// Drop the singleton id before retiring so any immediately opened popover
		// owns `#tn-ap-pop` while the old card plays its `.pop.closing` glass
		// exit.
		app.ui.remove_attr(root, "id");
		app.ui.retire_top_layer(root);
		app.ui.set_attr(root, "inert", true);
		stencil_kit::motion::leave(&mut app.ui, root, move |ui| {
			if ui.contains(root) {
				ui.remove(root);
			}
		});
	}
	app.render();
	if restore_focus && (app.agent_panel.open || from_tray) && !phone::on(app) {
		if from_list {
			super::focus_row_after_overlay(app, anchor_key.as_ref(), task_id.as_deref());
		} else {
			app.ui.blur();
			crate::view::stage::focus_grid(app);
		}
	}
}

#[cfg(not(native))]
pub(super) fn close(_app: &mut Tern, _restore_focus: bool) {}

/// Synchronizes an open desktop popover with live session updates.
#[cfg(native)]
pub(super) fn sync(app: &mut Tern) {
	if !app.agent_panel.overlay.is_open() {
		return;
	}
	if !(app.agent_panel.open || app.agent_panel.overlay.from_tray) || phone::on(app) {
		close(app, false);
		return;
	}
	let Some(root) = app.agent_panel.overlay.root else {
		return;
	};
	if !app.ui.contains(root) {
		app.agent_panel.overlay.root = None;
		app.agent_panel.overlay.kind = None;
		app.agent_panel.overlay.task_id = None;
		app.agent_panel.overlay.anchor_key = None;
		app.agent_panel.overlay.field = None;
		app.agent_panel.overlay.snapshot = None;
		return;
	}
	let Some(kind) = app.agent_panel.overlay.kind else {
		return;
	};
	if kind == PopoverKind::FollowUp {
		return;
	}
	let Some(task_id) = app.agent_panel.overlay.task_id.clone() else {
		return;
	};
	let Ok(reading) = api::read(&app.session, &task_id) else {
		close(app, false);
		return;
	};
	let pane_id = pane_for_task(app, &reading.task);
	let snap = snapshot_of(&reading, pane_id.is_some());
	if app.agent_panel.overlay.snapshot.as_ref() != Some(&snap) {
		let now = request_of(&reading);
		let replaced = now.is_some() && now != app.agent_panel.overlay.asked;
		if kind == PopoverKind::Approval && replaced {
			app.agent_panel.overlay.replaced = true;
		}
		app.agent_panel.overlay.snapshot = Some(snap);
		paint_popover(app, root, kind, &reading, pane_id);
	}
}

#[cfg(not(native))]
pub(super) fn sync(_app: &mut Tern) {}

/// Opens an anchored desktop popover for `task_id` beside its row.
#[cfg(native)]
pub(super) fn open_desktop(
	app: &mut Tern,
	kind: PopoverKind,
	task_id: String,
	anchor_key: Option<ItemKey>,
) {
	open_at(app, kind, task_id, anchor_key, None);
}

/// [`open_desktop`] over element `at` of a chat's tray.
#[cfg(native)]
pub(super) fn open_from_tray(
	app: &mut Tern,
	kind: PopoverKind,
	task_id: String,
	at: Option<NodeId>,
) {
	open_at(app, kind, task_id, None, at);
}

#[cfg(native)]
fn open_at(
	app: &mut Tern,
	kind: PopoverKind,
	task_id: String,
	anchor_key: Option<ItemKey>,
	at: Option<NodeId>,
) {
	if phone::on(app) {
		open_phone_sheet(app, task_id, Some(kind));
		return;
	}
	// Clicking the same action button toggles the popover closed.
	if app.agent_panel.overlay.open_kind_for(&task_id) == Some(kind) {
		close(app, true);
		return;
	}
	let reading = match api::read(&app.session, &task_id) {
		Ok(reading) => reading,
		Err(err) => {
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &err.to_string(), "");
			return;
		},
	};
	let from_list = if app.agent_panel.overlay.is_open() {
		app.agent_panel.overlay.from_list
	} else {
		super::list_has_focus(app)
	};
	close(app, false);
	let anchor_node = at.or_else(|| super::subline_node_for(app, anchor_key.as_ref(), &task_id));
	let pane_id = pane_for_task(app, &reading.task);
	let snap = snapshot_of(&reading, pane_id.is_some());
	let doc = &mut app.ui;
	let body = doc.body();
	// Mount a fresh root per open so listeners never stack and an exiting card
	// finishing its `.pop.closing` animation can never collide with a new one.
	let root = doc.create(Tag::Div);
	doc.set_attr(root, "id", "tn-ap-pop");
	doc.set_attr(root, "class", "pop ap-pop");
	doc.set_attr(root, "role", "dialog");
	doc.set_attr(root, "aria-modal", "false");
	doc.set_attr(root, "aria-label", reading.task.title.clone());
	doc.set_attr(root, "tabindex", "-1");
	doc.append(body, root);
	doc.on_action::<PopAction>(root, move |doc, action| {
		let action = action.clone();
		super::super::defer(doc, move |app| handle_pop_action(app, action));
		true
	});
	doc.on_event(root, EventKind::KeyDown, move |doc, ev| {
		if ev.key == Some(Key::Escape) {
			ev.stop();
			ev.prevent();
			super::super::defer(doc, |app| close(app, true));
			return;
		}
		if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
			return;
		}
		let in_input = matches!(doc.node(ev.target).tag(), Some(Tag::Input | Tag::Textarea));
		if in_input {
			return;
		}
		match ev.key {
			Some(Key::Left | Key::Up) => {
				ev.stop();
				ev.prevent();
				cycle_pop_focus(doc, root, -1);
			},
			Some(Key::Right | Key::Down) => {
				ev.stop();
				ev.prevent();
				cycle_pop_focus(doc, root, 1);
			},
			_ => {},
		}
	});
	doc.show_top_layer(root, LayerTier::Popover, InputTrap::None);
	doc.set_layer_light_dismiss(root, anchor_node);
	doc.on_layer_dismiss(root, move |doc| {
		super::super::defer(doc, move |app| {
			if app.agent_panel.overlay.root == Some(root) {
				close(app, true);
			}
		});
	});
	if let Some(anchor) = anchor_node {
		doc.set_layer_anchor_sizing(
			root,
			Some(AnchorPlacement {
				anchor: Anchor::Node(anchor),
				prefer: if at.is_some() {
					Side::Above
				} else {
					Side::Right
				},
				gap:    8.0,
				margin: 10.0,
			}),
			AnchorSizing::Fixed(Overflow::Flip),
		);
	}
	app.agent_panel.overlay = Overlay {
		root: Some(root),
		kind: Some(kind),
		task_id: Some(task_id),
		anchor_key,
		field: None,
		interrupt: false,
		snapshot: Some(snap),
		asked: request_of(&reading),
		replaced: false,
		from_tray: at.is_some(),
		from_list,
	};
	paint_popover(app, root, kind, &reading, pane_id);
	focus_popover(app, root, kind);
	app.render();
}

/// Cancels a task as [`Caller::User`] via [`api::cancel`].
#[cfg(native)]
pub(super) fn cancel_task(app: &mut Tern, task_id: &str) {
	match api::cancel(&mut app.session, &Caller::User, task_id) {
		Ok(_) => {
			if app.agent_panel.overlay.is_open_for(task_id) {
				close(app, true);
			}
			app.render();
		},
		Err(err) => {
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &err.to_string(), "");
		},
	}
}

/// Archives a finished task as [`Caller::User`] via [`api::archive`].
#[cfg(native)]
pub(super) fn archive_task(app: &mut Tern, task_id: &str) {
	match api::archive(&mut app.session, &Caller::User, task_id) {
		Ok(_) => {
			if app.agent_panel.overlay.is_open_for(task_id) {
				close(app, true);
			}
			app.render();
		},
		Err(err) => {
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &err.to_string(), "");
		},
	}
}

/// Opens the phone bottom action sheet (`phone_sheet::open`, `Detent::Medium`)
/// for `task_id`. If `push_kind` is given, opens directly to that detail page
/// after the main sheet mounts.
#[cfg(native)]
pub(super) fn open_phone_sheet(app: &mut Tern, task_id: String, push_kind: Option<PopoverKind>) {
	let reading = match api::read(&app.session, &task_id) {
		Ok(reading) => reading,
		Err(err) => {
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &err.to_string(), "");
			return;
		},
	};
	let pane_id = pane_for_task(app, &reading.task);
	let state = SubtaskState::Task(reading.task.state);
	let now_ms = now_unix_ms();
	let status = state.popover_status(
		reading.task.reason,
		Some(reading.task.updated_ms),
		reading.task.ended_ms,
		now_ms,
	);
	let title = reading.task.title.clone();
	let machine = super::node_display_name(&app.session, &reading.task.node);
	let ops = TaskOps::compute(state, reading.task.reason, true, pane_id.is_some());
	let switch = pane_id.map_or_default(|pane| delegates::switch_of(app, pane, &reading.task.agent));
	let later = matches!(reading.task.state, State::Running | State::AwaitingApproval)
		&& pane_id
			.and_then(|id| app.session.pane(id))
			.is_some_and(|p| Program::of(p) != Program::Omp);
	let spec = phone_sheet::Spec::new(title)
		.sub(format!("{machine} · {status}"))
		.at(phone_sheet::Detent::Medium)
		.class("ap-ps");
	let tid_sheet = task_id.clone();
	phone_sheet::open(app, spec, move |app, parts| {
		let group = phone_sheet::group(&mut app.ui, parts.page, &tr!("stage.tasks.action_more"));
		if ops.approve {
			let tid = tid_sheet.clone();
			phone_sheet::Row::new(tr!("stage.tasks.action_review_approval"))
				.icon(Icon::ShieldAlert)
				.chevron()
				.key("ap-ps-approve")
				.on_click(move |doc| {
					let tid = tid.clone();
					super::super::defer(doc, move |app| push_phone_approval(app, &tid));
				})
				.mount(&mut app.ui, group);
		}
		if ops.follow_up {
			let tid = tid_sheet.clone();
			phone_sheet::Row::new(tr!("stage.tasks.action_follow_up"))
				.icon(Icon::Send)
				.chevron()
				.key("ap-ps-followup")
				.on_click(move |doc| {
					let tid = tid.clone();
					super::super::defer(doc, move |app| push_phone_followup(app, &tid));
				})
				.mount(&mut app.ui, group);
		}
		if ops.view_result {
			let tid = tid_sheet.clone();
			phone_sheet::Row::new(tr!("stage.tasks.action_view_result"))
				.icon(Icon::Doc)
				.chevron()
				.key("ap-ps-result")
				.on_click(move |doc| {
					let tid = tid.clone();
					super::super::defer(doc, move |app| push_phone_result(app, &tid));
				})
				.mount(&mut app.ui, group);
		}
		if let Some(pid) = pane_id {
			phone_sheet::Row::new(tr!("stage.tasks.action_open_pane"))
				.icon(Icon::Open)
				.key("ap-ps-open")
				.on_click(move |doc| {
					super::super::defer(doc, move |app| {
						phone_sheet::close(app);
						super::act(app, super::Action::Open(pid, None));
					});
				})
				.mount(&mut app.ui, group);
		}
		if let Some(pid) = pane_id.filter(|_| switch != Switch::No) {
			let tid = tid_sheet.clone();
			let mut row = phone_sheet::Row::new(delegates::switch_label(later))
				.icon(Icon::Asterisk)
				.key("ap-ps-model");
			if matches!(switch, Switch::To(_)) {
				row = row.chevron();
			}
			row.on_click(move |doc| {
				let (tid, switch) = (tid.clone(), switch.clone());
				super::super::defer(doc, move |app| push_phone_models(app, tid, pid, switch));
			})
			.mount(&mut app.ui, group);
		}
		if ops.archive {
			let tid = tid_sheet.clone();
			phone_sheet::Row::new(tr!("stage.tasks.action_archive"))
				.icon(Icon::Stash)
				.key("ap-ps-archive")
				.on_click(move |doc| {
					let tid = tid.clone();
					super::super::defer(doc, move |app| {
						phone_sheet::close(app);
						archive_task(app, &tid);
					});
				})
				.mount(&mut app.ui, group);
		}
		if ops.cancel {
			let tid = tid_sheet;
			phone_sheet::Row::new(tr!("stage.tasks.action_cancel"))
				.icon(Icon::X)
				.destructive()
				.key("ap-ps-cancel")
				.on_click(move |doc| {
					let tid = tid.clone();
					super::super::defer(doc, move |app| {
						phone_sheet::close(app);
						cancel_task(app, &tid);
					});
				})
				.mount(&mut app.ui, group);
		}
	});
	match push_kind {
		Some(PopoverKind::Approval) => push_phone_approval(app, &task_id),
		Some(PopoverKind::Result) => push_phone_result(app, &task_id),
		Some(PopoverKind::FollowUp) => push_phone_followup(app, &task_id),
		None => {},
	}
}

/// The models to choose from for a task's agent, or its own chat's picker.
#[cfg(native)]
fn push_phone_models(app: &mut Tern, task_id: String, pane: u64, switch: Switch) {
	let Switch::To(models) = switch else {
		phone_sheet::close(app);
		super::act(app, super::Action::Open(pane, None));
		delegates::pick_model(app, pane);
		return;
	};
	phone_sheet::push(app, tr!("stage.tasks.action_model"), move |app, page| {
		let group = phone_sheet::group(&mut app.ui, page, &tr!("stage.tasks.action_model"));
		for model in models {
			let tid = task_id.clone();
			let mut row = phone_sheet::Row::new(model.name).key("ap-ps-model-to");
			if model.on {
				row = row.icon(Icon::Check);
			}
			row.on_click(move |doc| {
				let (tid, id) = (tid.clone(), model.id.clone());
				super::super::defer(doc, move |app| {
					phone_sheet::close(app);
					delegates::set_model(app, &tid, &id);
				});
			})
			.mount(&mut app.ui, group);
		}
	});
}

#[cfg(native)]
fn push_phone_approval(app: &mut Tern, task_id: &str) {
	let Ok(reading) = api::read(&app.session, task_id) else {
		return;
	};
	let pane_id = pane_for_task(app, &reading.task);
	let tid = task_id.to_owned();
	phone_sheet::push(app, tr!("stage.tasks.sheet_approval"), move |app, page| {
		let doc = &mut app.ui;
		if let Some(q) = &reading.question {
			let _ = ui!(retain doc, page =>
				<div class="ap-ps-card">
					if let Some(text) = headline(q) {
						<div class="ap-pop-qtext">{broken(text)}</div>
					}
					if let Some(detail) = q.detail.as_deref() {
						<pre class="ap-pop-detail">{broken(detail)}</pre>
					}
					if !q.known {
						<div class="ap-pop-hint warn">{tr!("stage.tasks.approval_incomplete")}</div>
					}
				</div>
			);
			if !q.options.is_empty() {
				let group = phone_sheet::group(doc, page, &tr!("stage.tasks.sheet_approval"));
				for opt in &q.options {
					let tid = tid.clone();
					let opt_id = opt.id.clone();
					let request = q.request.clone();
					let deny = opt.effect == api::Effect::Deny;
					let mut row = phone_sheet::Row::new(broken(&opt.label)).key(if deny {
						"ap-ps-opt-deny"
					} else {
						"ap-ps-opt"
					});
					if deny {
						row = row.destructive();
					}
					row.on_click(move |doc| {
						let tid = tid.clone();
						let opt_id = opt_id.clone();
						let request = request.clone();
						super::super::defer(doc, move |app| {
							match api::answer(
								&mut app.session,
								&Caller::User,
								&tid,
								&request,
								&Reply::Option(opt_id),
							) {
								Ok(_) => {
									phone_sheet::close(app);
									app.render();
								},
								Err(err) => {
									if err == api::Error::Replaced {
										phone_sheet::close(app);
									}
									stencil_kit::toast_level(
										&mut app.ui,
										ToastLevel::Error,
										&err.to_string(),
										"",
									);
								},
							}
						});
					})
					.mount(doc, group);
				}
			} else {
				let _ = ui!(retain doc, page =>
					<div class="ap-ps-note">{tr!("stage.tasks.approval_open_pane")}</div>
				);
			}
		} else {
			let _ = ui!(retain doc, page =>
				<div class="ap-ps-note">{tr!("stage.tasks.approval_open_pane")}</div>
			);
		}
		if let Some(pid) = pane_id {
			let group = phone_sheet::group(doc, page, &tr!("stage.tasks.action_open_pane"));
			phone_sheet::Row::new(tr!("stage.tasks.action_open_pane"))
				.icon(Icon::Open)
				.key("ap-ps-approval-open")
				.on_click(move |doc| {
					super::super::defer(doc, move |app| {
						phone_sheet::close(app);
						super::act(app, super::Action::Open(pid, None));
					});
				})
				.mount(doc, group);
		}
	});
}

#[cfg(native)]
fn push_phone_result(app: &mut Tern, task_id: &str) {
	let Ok(reading) = api::read(&app.session, task_id) else {
		return;
	};
	let pane_id = pane_for_task(app, &reading.task);
	let state = SubtaskState::Task(reading.task.state);
	let ops = TaskOps::compute(state, reading.task.reason, true, pane_id.is_some());
	let tid = task_id.to_owned();
	phone_sheet::push(app, tr!("stage.tasks.sheet_result"), move |app, page| {
		let doc = &mut app.ui;
		let (preview, cut_local) = reading
			.reply
			.as_deref()
			.filter(|s| !s.trim().is_empty())
			.map(|r| truncate_preview(r, PREVIEW_CHARS))
			.unzip();
		let is_truncated = reading.truncated || cut_local.unwrap_or(false);
		let empty_note = empty_result_note(&reading);
		let mut md_slot = None;
		let _ = ui!(retain doc, page =>
			<div class="ap-ps-card">
				if preview.is_some() {
					<div ref={&mut md_slot} class="ap-pop-md"/>
					if is_truncated {
						<div class="ap-pop-note">{tr!("stage.tasks.result_truncated")}</div>
					}
				} else {
					<div class="ap-pop-note">{empty_note.as_str()}</div>
				}
			</div>
		);
		if let (Some(text), Some(slot)) = (preview, md_slot) {
			let _ =
				crate::view::lightbox::hooked(MarkdownView::default().code_icons(true).source(text))
					.mount(doc, slot);
		}
		let group = phone_sheet::group(doc, page, &tr!("stage.tasks.action_more"));
		if let Some(full) = reading.reply.filter(|s| !s.trim().is_empty()) {
			phone_sheet::Row::new(tr!("stage.tasks.action_copy"))
				.icon(Icon::Copy)
				.key("ap-ps-copy")
				.on_click(move |doc| {
					let text = full.clone();
					super::super::defer(doc, move |app| {
						app.ui.copy(text);
						stencil_kit::toast(&mut app.ui, &tr!("stage.tasks.copied"), "");
					});
				})
				.mount(doc, group);
		}
		if ops.follow_up {
			let tid = tid.clone();
			phone_sheet::Row::new(tr!("stage.tasks.action_follow_up"))
				.icon(Icon::Send)
				.chevron()
				.key("ap-ps-result-followup")
				.on_click(move |doc| {
					let tid = tid.clone();
					super::super::defer(doc, move |app| push_phone_followup(app, &tid));
				})
				.mount(doc, group);
		}
		if let Some(pid) = pane_id {
			phone_sheet::Row::new(tr!("stage.tasks.action_open_pane"))
				.icon(Icon::Open)
				.key("ap-ps-result-open")
				.on_click(move |doc| {
					super::super::defer(doc, move |app| {
						phone_sheet::close(app);
						super::act(app, super::Action::Open(pid, None));
					});
				})
				.mount(doc, group);
		}
	});
}

#[cfg(native)]
fn push_phone_followup(app: &mut Tern, task_id: &str) {
	let Ok(reading) = api::read(&app.session, task_id) else {
		return;
	};
	let active = !reading.task.state.ended();
	let tid = task_id.to_owned();
	app.agent_panel.overlay.interrupt = false;
	phone_sheet::push(app, tr!("stage.tasks.action_follow_up"), move |app, page| {
		let doc = &mut app.ui;
		let mut slot = None;
		let _ = ui!(retain doc, page =>
			<div class="ap-ps-card">
				<div ref={&mut slot} class="ap-pop-field"/>
			</div>
		);
		let field_root = doc.mount_component::<TextField>(
			slot.expect("phone follow-up field slot"),
			TextField::default()
				.label(tr!("stage.tasks.action_follow_up"))
				.placeholder(tr!("stage.tasks.follow_up_placeholder")),
		);
		let field = doc
			.component_state::<TextField>(field_root)
			.expect("phone follow-up field")
			.field();
		let tid_submit = tid.clone();
		doc.on_action::<FieldAction>(field.root, move |doc, act| {
			if matches!(act, FieldAction::Submit(_)) {
				let tid = tid_submit.clone();
				let input = field.input;
				super::super::defer(doc, move |app| submit_phone_followup(app, &tid, input));
				return true;
			}
			false
		});
		if active {
			let group = phone_sheet::group(doc, page, &tr!("stage.tasks.follow_up_interrupt"));
			phone_sheet::Row::new(tr!("stage.tasks.follow_up_interrupt"))
				.key("ap-ps-interrupt")
				.switch(false, |doc, on| {
					super::super::defer(doc, move |app| {
						app.agent_panel.overlay.interrupt = on;
					});
				})
				.mount(doc, group);
		}
		let group = phone_sheet::group(doc, page, &tr!("stage.tasks.action_send"));
		let tid_btn = tid;
		let input = field.input;
		phone_sheet::Row::new(tr!("stage.tasks.action_send"))
			.icon(Icon::Send)
			.key("ap-ps-send")
			.on_click(move |doc| {
				let tid = tid_btn.clone();
				super::super::defer(doc, move |app| submit_phone_followup(app, &tid, input));
			})
			.mount(doc, group);
		doc.focus(field.input);
	});
}

#[cfg(native)]
fn submit_phone_followup(app: &mut Tern, task_id: &str, input: NodeId) {
	let prompt = app.ui.input_value(input).trim().to_owned();
	let delivery = if app.agent_panel.overlay.interrupt {
		Delivery::Interrupt
	} else {
		Delivery::Queue
	};
	match api::send(&mut app.session, &Caller::User, task_id, prompt, delivery, false) {
		Ok(_) => {
			app.agent_panel.overlay.interrupt = false;
			phone_sheet::close(app);
			app.render();
		},
		Err(err) => {
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &err.to_string(), "");
		},
	}
}

#[cfg(native)]
fn handle_pop_action(app: &mut Tern, action: PopAction) {
	let Some(task_id) = app.agent_panel.overlay.task_id.clone() else {
		return;
	};
	match action {
		PopAction::OpenPane(pane_id) => {
			close(app, false);
			super::act(app, super::Action::Open(pane_id, None));
		},
		PopAction::Copy(text) => {
			app.ui.copy(text);
			stencil_kit::toast(&mut app.ui, &tr!("stage.tasks.copied"), "");
		},
		PopAction::SwitchTo(kind) => {
			let anchor_key = app.agent_panel.overlay.anchor_key.clone();
			let Ok(reading) = api::read(&app.session, &task_id) else {
				close(app, true);
				return;
			};
			let Some(root) = app.agent_panel.overlay.root else {
				return;
			};
			let pane_id = pane_for_task(app, &reading.task);
			app.agent_panel.overlay.kind = Some(kind);
			app.agent_panel.overlay.anchor_key = anchor_key;
			app.agent_panel.overlay.field = None;
			app.agent_panel.overlay.interrupt = false;
			app.agent_panel.overlay.snapshot = Some(snapshot_of(&reading, pane_id.is_some()));
			app.agent_panel.overlay.asked = request_of(&reading);
			app.agent_panel.overlay.replaced = false;
			paint_popover(app, root, kind, &reading, pane_id);
			focus_popover(app, root, kind);
			app.render();
		},
		PopAction::Renew => {
			handle_pop_action(app, PopAction::SwitchTo(PopoverKind::Approval));
		},
		PopAction::Answer { request, option } => {
			let reply = Reply::Option(option);
			match api::answer(&mut app.session, &Caller::User, &task_id, &request, &reply) {
				Ok(_) => {
					close(app, true);
				},
				Err(err) => {
					stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &err.to_string(), "");
					sync(app);
				},
			}
		},
		PopAction::ToggleInterrupt => {
			app.agent_panel.overlay.interrupt = !app.agent_panel.overlay.interrupt;
			if let Some(root) = app.agent_panel.overlay.root
				&& let Ok(nodes) = app.ui.query_all_in(root, ".ap-pop-toggle")
				&& let Some(&btn) = nodes.first()
			{
				let pressed = if app.agent_panel.overlay.interrupt {
					"true"
				} else {
					"false"
				};
				app.ui.patch_attr(btn, "aria-pressed", pressed);
			}
		},
		PopAction::SubmitFollowUp => {
			let Some(field) = app.agent_panel.overlay.field else {
				return;
			};
			let prompt = app.ui.input_value(field.input).trim().to_owned();
			let delivery = if app.agent_panel.overlay.interrupt {
				Delivery::Interrupt
			} else {
				Delivery::Queue
			};
			match api::send(&mut app.session, &Caller::User, &task_id, prompt, delivery, false) {
				Ok(_) => close(app, true),
				Err(err) => {
					stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &err.to_string(), "");
				},
			}
		},
	}
}

#[cfg(native)]
fn paint_popover(
	app: &mut Tern,
	root: NodeId,
	kind: PopoverKind,
	reading: &Reading,
	pane_id: Option<u64>,
) {
	let state = SubtaskState::Task(reading.task.state);
	let now_ms = now_unix_ms();
	let status = state.popover_status(
		reading.task.reason,
		Some(reading.task.updated_ms),
		reading.task.ended_ms,
		now_ms,
	);
	let ops = TaskOps::compute(state, reading.task.reason, true, pane_id.is_some());
	let doc = &mut app.ui;
	let want_kind = match kind {
		PopoverKind::Result => "result",
		PopoverKind::Approval => "approval",
		PopoverKind::FollowUp => "followup",
	};
	if doc
		.attr(root, "data-pop-kind")
		.and_then(|v| v.text())
		.as_deref()
		!= Some(want_kind)
	{
		let old_children: Vec<NodeId> = doc.children(root).to_vec();
		for child in old_children {
			doc.remove(child);
		}
	}
	match kind {
		PopoverKind::Result => {
			let full_reply = reading.reply.clone().filter(|s| !s.trim().is_empty());
			let (preview, cut_local) = full_reply
				.as_deref()
				.map(|r| truncate_preview(r, PREVIEW_CHARS))
				.unzip();
			let is_truncated = reading.truncated || cut_local.unwrap_or(false);
			let empty_note = empty_result_note(reading);
			let mut md_slot = None;
			ui!(patch doc, root =>
				<div id="tn-ap-pop" class="pop ap-pop ap-pop-result" role="dialog" aria-modal="false"
					aria-label={reading.task.title.as_str()} data-pop-kind="result"
					data-task-state={state.key()} tabindex="-1">
					<div class="ap-pop-head">
						<span class="ap-pop-title">{reading.task.title.as_str()}</span>
						<span class="ap-pop-status" data-task-state={state.key()}>{status.as_str()}</span>
					</div>
					<div class="ap-pop-body">
						if preview.is_some() {
							<div ref={&mut md_slot} class="ap-pop-md"/>
							if is_truncated {
								<div class="ap-pop-note">{tr!("stage.tasks.result_truncated")}</div>
							}
						} else {
							<div class="ap-pop-note">{empty_note.as_str()}</div>
						}
					</div>
					<div class="ap-pop-foot">
						if ops.approve {
							<button class="btn sm" data-ap-pop-act="approve"
								on:click={PopAction::SwitchTo(PopoverKind::Approval)}>
								<span>{tr!("stage.tasks.action_review_approval")}</span>
							</button>
						}
						if ops.follow_up {
							<button class="btn sm" data-ap-pop-act="followup"
								on:click={PopAction::SwitchTo(PopoverKind::FollowUp)}>
								<span>{tr!("stage.tasks.action_follow_up")}</span>
							</button>
						}
						if let Some(pid) = pane_id {
							<button class="btn sm quiet" data-ap-pop-act="open"
								on:click={PopAction::OpenPane(pid)}>
								<span>{tr!("stage.tasks.action_open_pane")}</span>
							</button>
						}
						if let Some(full) = full_reply.as_ref() {
							<button class="btn sm quiet ap-pop-end" data-ap-pop-act="copy"
								on:click={PopAction::Copy(full.clone())}>
								<span>{tr!("stage.tasks.action_copy")}</span>
							</button>
						}
					</div>
				</div>
			);
			if let (Some(text), Some(slot)) = (preview, md_slot) {
				let children: Vec<NodeId> = doc.children(slot).to_vec();
				for child in children {
					doc.remove(child);
				}
				let _ =
					crate::view::lightbox::hooked(MarkdownView::default().code_icons(true).source(text))
						.mount(doc, slot);
			}
		},
		PopoverKind::Approval => {
			let replaced = app.agent_panel.overlay.replaced;
			let question = reading.question.as_ref().filter(|_| !replaced);
			let has_opts = question.is_some_and(|q| !q.options.is_empty());
			ui!(patch doc, root =>
				<div id="tn-ap-pop" class="pop ap-pop ap-pop-approval" role="dialog" aria-modal="false"
					aria-label={reading.task.title.as_str()} data-pop-kind="approval"
					data-task-state={state.key()} tabindex="-1">
					<div class="ap-pop-head">
						<span class="ap-pop-title">{reading.task.title.as_str()}</span>
						<span class="ap-pop-status" data-task-state={state.key()}>{status.as_str()}</span>
					</div>
					<div class="ap-pop-body">
						if replaced {
							<div class="ap-pop-note">{tr!("stage.tasks.approval_replaced")}</div>
						} else if let Some(q) = question {
							if let Some(text) = headline(q) {
								<div class="ap-pop-qtext">{broken(text)}</div>
							}
							if let Some(detail) = q.detail.as_deref() {
								<pre class="ap-pop-detail">{broken(detail)}</pre>
							}
							if q.options.is_empty() {
								<div class="ap-pop-note">{tr!("stage.tasks.approval_open_pane")}</div>
							}
						} else {
							<div class="ap-pop-note">{tr!("stage.tasks.approval_open_pane")}</div>
						}
					</div>
					<div class="ap-pop-hint scroll">{tr!("stage.tasks.approval_scroll")}</div>
					if question.is_some_and(|q| !q.known) {
						<div class="ap-pop-hint warn">{tr!("stage.tasks.approval_incomplete")}</div>
					}
					if replaced || has_opts || pane_id.is_some() {
						<div class="ap-pop-menu">
							if replaced {
								<button class="ap-pop-row" data-ap-pop-act="renew" on:click={PopAction::Renew}>
									<span class="lbl">{tr!("stage.tasks.approval_renew")}</span>
								</button>
							}
							if let Some(q) = question {
								for opt in &q.options, key = opt.id.clone() {
									<button class="ap-pop-row"
										class:allow={opt.effect == api::Effect::Once}
										class:danger={opt.effect == api::Effect::Deny}
										data-ap-option={opt.id.as_str()}
										on:click={PopAction::Answer {
											request: q.request.clone(),
											option:  opt.id.clone(),
										}}>
										<span class="lbl">{broken(&opt.label)}</span>
									</button>
								}
							}
							if (replaced || has_opts) && pane_id.is_some() {
								<div class="sep"/>
							}
							if let Some(pid) = pane_id {
								<button class="ap-pop-row quiet" data-ap-pop-act="open"
									on:click={PopAction::OpenPane(pid)}>
									<i:open/>
									<span class="lbl">{tr!("stage.tasks.action_open_pane")}</span>
								</button>
							}
						</div>
					}
				</div>
			);
			mark_overflow(doc, root);
		},
		PopoverKind::FollowUp => {
			let active = !reading.task.state.ended();
			let interrupt = app.agent_panel.overlay.interrupt;
			let mut slot = None;
			ui!(patch doc, root =>
				<div id="tn-ap-pop" class="pop ap-pop ap-pop-followup" role="dialog" aria-modal="false"
					aria-label={reading.task.title.as_str()} data-pop-kind="followup"
					data-task-state={state.key()} tabindex="-1">
					<div class="ap-pop-head">
						<span class="ap-pop-title">{reading.task.title.as_str()}</span>
						<span class="ap-pop-status" data-task-state={state.key()}>{status.as_str()}</span>
					</div>
					<div class="ap-pop-body">
						<div ref={&mut slot} class="ap-pop-field"/>
						if active {
							<button class="ap-pop-toggle" aria-pressed={if interrupt { "true" } else { "false" }}
								on:click={PopAction::ToggleInterrupt}>
								<span class="ap-pop-check" aria-hidden="true"><i:check/></span>
								<span>{tr!("stage.tasks.follow_up_interrupt")}</span>
							</button>
						}
					</div>
					<div class="ap-pop-foot">
						<button class="btn sm accent ap-pop-end" data-ap-pop-act="send"
							on:click={PopAction::SubmitFollowUp}>
							<span>{tr!("stage.tasks.action_send")}</span>
						</button>
					</div>
				</div>
			);
			let field_root = doc.mount_component::<TextField>(
				slot.expect("follow-up field slot"),
				TextField::default()
					.label(tr!("stage.tasks.action_follow_up"))
					.placeholder(tr!("stage.tasks.follow_up_placeholder")),
			);
			let field = doc
				.component_state::<TextField>(field_root)
				.expect("follow-up field")
				.field();
			doc.on_action::<FieldAction>(field.root, |doc, act| {
				if matches!(act, FieldAction::Submit(_)) {
					super::super::defer(doc, |app| handle_pop_action(app, PopAction::SubmitFollowUp));
					return true;
				}
				false
			});
			app.agent_panel.overlay.field = Some(field);
		},
	}
}

#[cfg(native)]
fn focus_popover(app: &mut Tern, root: NodeId, kind: PopoverKind) {
	if kind == PopoverKind::FollowUp
		&& let Some(field) = app.agent_panel.overlay.field
	{
		app.ui.focus(field.input);
		return;
	}
	// An approval is given by choosing it, never by the key that happens to
	// come next: the keys start on none of its answers.
	if kind == PopoverKind::Approval {
		app.ui.focus(root);
		return;
	}
	if let Ok(buttons) = app.ui.query_all_in(root, ".ap-pop-row, .btn")
		&& let Some(&first) = buttons.first()
	{
		app.ui.focus(first);
		return;
	}
	app.ui.focus(root);
}

#[cfg(native)]
fn cycle_pop_focus(doc: &mut Document, root: NodeId, delta: isize) {
	let Ok(buttons) = doc.query_all_in(root, ".ap-pop-row, .btn, .ap-pop-toggle") else {
		return;
	};
	if buttons.is_empty() {
		return;
	}
	let cur = doc
		.focused()
		.and_then(|f| buttons.iter().position(|&b| b == f));
	let len = buttons.len();
	let next = match cur {
		Some(cur) if delta < 0 => (cur + len - 1) % len,
		Some(cur) => (cur + 1) % len,
		None if delta < 0 => len - 1,
		None => 0,
	};
	doc.focus(buttons[next]);
}

#[cfg(native)]
pub(super) fn pane_for_task(app: &Tern, task: &api::Task) -> Option<u64> {
	app.session
		.panes
		.iter()
		.find(|p| {
			p.agent
				.thread
				.as_ref()
				.is_some_and(|t| t.id == task.chat.as_str())
		})
		.map(|p| p.id)
}

#[cfg(native)]
fn snapshot_of(reading: &Reading, has_pane: bool) -> Snapshot {
	Snapshot {
		state: reading.task.state,
		title: reading.task.title.clone(),
		reply: reading.reply.clone(),
		truncated: reading.truncated,
		question: reading.question.clone(),
		has_pane,
	}
}

/// The request `reading`'s chat waits on.
#[cfg(native)]
fn request_of(reading: &Reading) -> Option<String> {
	reading.question.as_ref().map(|q| q.request.clone())
}

/// What `question` asks, unless its detail opens with the same words.
#[cfg(native)]
fn headline(question: &api::Question) -> Option<&str> {
	attention::headline(&question.text, question.detail.as_deref())
}

/// Marks the body of the approval popover `root` while some of it is out of
/// view, which shows the hint under it that says so.
#[cfg(native)]
fn mark_overflow(doc: &mut Document, root: NodeId) {
	let bodies = doc.query_all_in(root, ".ap-pop-body").unwrap_or_default();
	if let Some(&body) = bodies.first() {
		doc.observe_size(body, |doc, body, _| {
			let more = doc.max_scroll(body)[1] > 0.5;
			doc.toggle_class(body, "more", more);
		});
	}
}

#[cfg(native)]
fn empty_result_note(reading: &Reading) -> String {
	match reading.task.state {
		State::Offline => tr!("stage.tasks.result_offline").into_owned(),
		State::Failed => reading.task.reason.map_or_else(
			|| tr!("stage.tasks.result_empty").into_owned(),
			|r| reason_note(r).into_owned(),
		),
		_ => tr!("stage.tasks.result_empty").into_owned(),
	}
}

#[cfg(native)]
fn now_unix_ms() -> u64 {
	u64::try_from(stencil_time::clock::now().as_millisecond()).unwrap_or_default()
}
