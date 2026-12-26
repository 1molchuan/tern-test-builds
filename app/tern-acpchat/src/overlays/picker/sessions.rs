//! The stored sessions (`/sessions`, `--sessions`): pages of `session/list`
//! under their day, the chat's folder or every folder's (Tab), with what the
//! user marked on them ([`marks`]) and which run in Tern's panes.

use std::{
	borrow::Cow,
	path::{Path, PathBuf},
};

use jiff::Timestamp;
use serde_json::{Value, json};
use stencil_acp::acp;
use stencil_hash::HashMap;
use tern_sdk::{Key, Node, ui};

use super::{Kind, Pick, Picker, Row, SESSIONS, action, ago, day, fact, stamp};
use crate::{
	msg::Msg,
	overlay::{Effect, Feed, Scope, Step},
	overlays::rename::Rename,
	sessions::marks::{self, Change, Mark, Pinned},
};

/// The sessions' own actions.
pub(super) const ACTS: &[&str] =
	&["delete", "delete-confirm", "cancel", "rename", "pin", "archive", "archived", "scope"];

/// What the agent does with a session it is told to delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
	/// Deletes it.
	Delete,
	/// Archives it (Codex): it can bring it back itself.
	Archive,
}

/// The sessions picker's state.
#[derive(Default)]
pub(super) struct Sessions {
	/// The next page's cursor.
	next:               Option<String>,
	/// A page was asked for.
	pub(super) loading: bool,
	/// Opened by `--sessions`: Esc means a new session.
	pub(super) start:   bool,
	/// The sessions listed so far, page by page, newest first in each.
	infos:              Vec<acp::SessionInfo>,
	/// What the user marked on the agent's sessions.
	marks:              marks::Map,
	/// The sessions open in Tern's panes; whether each works on a turn.
	open:               HashMap<String, bool>,
	/// The archived sessions show instead of the others.
	archived:           bool,
	/// What the agent's delete does, when it has one.
	removal:            Option<Removal>,
	/// What follows the delete's question.
	note:               String,
	/// The row whose delete awaits confirmation.
	pub(super) confirm: Option<String>,
	/// The row whose confirmed delete awaits `Feed::Deleted` or
	/// `Feed::Failed`: it can't be picked or deleted again meanwhile.
	deleting:           Option<String>,
	/// The sessions listed, when Tab flips it (`None`: no scope action).
	scope:              Option<Scope>,
	/// The chat's folder: in [`Scope::All`] rows elsewhere show theirs.
	folder:             Option<PathBuf>,
}

impl Sessions {
	/// Whether row `id` is being deleted.
	pub(super) fn leaving(&self, id: &str) -> bool {
		self.deleting.as_deref() == Some(id)
	}

	/// What the row being deleted says.
	pub(super) fn removing(&self) -> Cow<'static, str> {
		if self.removal == Some(Removal::Archive) {
			stencil_i18n::tr!("overlays_picker.archiving")
		} else {
			stencil_i18n::tr!("overlays_picker.deleting")
		}
	}

	/// The name of the agent's delete.
	fn removal_label(&self) -> Cow<'static, str> {
		if self.removal == Some(Removal::Archive) {
			stencil_i18n::tr!("overlays_picker.archive")
		} else {
			stencil_i18n::tr!("overlays_picker.delete")
		}
	}

	/// The mark on session `id`.
	fn mark(&self, id: &str) -> Option<&Mark> {
		self.marks.get(id)
	}

	/// The actions besides opening `selected` and Close. Tern's own archive
	/// is offered beside an agent that deletes, not one that archives.
	pub(super) fn actions(&self, selected: Option<&str>) -> Vec<Value> {
		let mut actions = Vec::with_capacity(6);
		if self.removal.is_some() {
			actions.push(action("delete", &["backspace"], &self.removal_label()));
		}
		let tr = |key: &'static str| stencil_i18n::tr!(key);
		actions.push(action("rename", &["f2"], &tr("overlays_picker.rename")));
		let pinned = selected
			.and_then(|id| self.mark(id))
			.is_some_and(|mark| mark.pinned.is_some());
		actions.push(if pinned {
			action("pin", &["alt", "shift", "k"], &tr("overlays_picker.unpin"))
		} else {
			action("pin", &["alt", "k"], &tr("overlays_picker.pin"))
		});
		if self.removal != Some(Removal::Archive) {
			let label = if self.archived {
				tr("overlays_picker.restore")
			} else {
				tr("overlays_picker.archive")
			};
			actions.push(action("archive", &["alt", "a"], &label));
		}
		if self.archived || self.marks.values().any(|mark| mark.archived) {
			let mut archived =
				action("archived", &["alt", "shift", "a"], &tr("overlays_picker.archived"));
			archived["on"] = json!(self.archived);
			actions.push(archived);
		}
		if let Some(scope) = self.scope {
			let label = match scope.other() {
				Scope::All => tr("overlays_picker.all_folders"),
				Scope::Here => tr("overlays_picker.this_folder"),
			};
			actions.push(action("scope", &["tab"], &label));
		}
		actions
	}

	/// The line in place of rows.
	pub(super) fn empty(&self, noun: &str) -> String {
		if self.archived {
			stencil_i18n::tr!("overlays_picker.no_archived").into_owned()
		} else if self.scope == Some(Scope::Here) {
			stencil_i18n::tr!("overlays_picker.empty_folder", noun = noun)
		} else {
			stencil_i18n::tr!("overlays_picker.empty", noun = noun)
		}
	}

	/// The `confirm` prop: the question over the row to delete.
	pub(super) fn confirmation(&self, rows: &[Row]) -> Value {
		let Some(row) = self
			.confirm
			.as_ref()
			.and_then(|id| rows.iter().find(|r| r.id == *id))
		else {
			return Value::Null;
		};
		let (label, note) = (row.label.as_str(), self.note.as_str());
		let text = if self.removal == Some(Removal::Archive) {
			stencil_i18n::tr!("overlays_picker.confirm_archive", label = label, note = note)
		} else {
			stencil_i18n::tr!("overlays_picker.confirm_delete", label = label, note = note)
		};
		json!({
			"text": text.trim_end(),
			"act": "delete-confirm",
			"label": self.removal_label(),
		})
	}

	/// The card beside the list: what is known of the session in `row`.
	pub(super) fn about(&self, row: &Row) -> Vec<Node<Msg>> {
		let Pick::Session(info) = &row.pick else {
			return Vec::new();
		};
		let mut facts = Vec::with_capacity(4);
		if !info.cwd.is_empty() {
			let folder = home_relative(&info.cwd, stencil_os::user::home().as_deref());
			facts.push(fact("overlays_picker.folder", json!([{"t": folder, "s": "path"}])));
		}
		if let Some(used) = &row.title {
			facts.push(fact("overlays_picker.last_used", used.as_str()));
		}
		if let Some(working) = self.open.get(&row.id) {
			let status = if *working {
				json!([{"t": stencil_i18n::tr!("overlays_picker.running"), "s": "accent"}])
			} else {
				json!([{"t": stencil_i18n::tr!("overlays_picker.open")}])
			};
			facts.push(fact("overlays_picker.status", status));
		}
		if self.mark(&row.id).is_some_and(|mark| mark.name.is_some())
			&& let Some(title) = &info.title
		{
			facts.push(fact("overlays_picker.agents_title", title.as_str()));
		}
		vec![
			ui::text(row.label.as_str())
				.key("name")
				.role("omp.picker.title")
				.into(),
			ui::kv().key("facts").prop("items", facts).into(),
		]
	}

	/// The rows: the pinned sessions, then the others, those archived or not.
	/// A pinned one leads before the page holding it loads; once every page
	/// did, one no page had is gone.
	fn rows(&self, now: Timestamp) -> Vec<Row> {
		let home = stencil_os::user::home();
		let all = self.scope == Some(Scope::All);
		let chat = self.folder.as_deref().map(canonical);
		let more = self.loading || self.next.is_some();
		let unlisted = self
			.marks
			.iter()
			.filter(|(id, _)| more && !self.infos.iter().any(|info| *info.session_id.0 == ***id))
			.filter_map(|(id, mark)| {
				let pinned = mark.pinned.as_ref()?;
				let here = all
					|| chat
						.as_deref()
						.is_none_or(|chat| *canonical(&pinned.cwd) == *chat);
				here.then(|| Cow::Owned(pinned.info(id)))
			});
		let mut rows: Vec<Row> = unlisted
			.chain(self.infos.iter().map(Cow::Borrowed))
			.filter_map(|info| {
				let mark = self.mark(&info.session_id.0);
				if mark.is_some_and(|mark| mark.archived) != self.archived {
					return None;
				}
				let folder = all
					.then(|| folder_label(&info.cwd, chat.as_deref(), home.as_deref()))
					.flatten();
				let open = self.open.get(&*info.session_id.0).copied();
				Some(row(info.into_owned(), mark, open, folder, now))
			})
			.collect();
		rows.sort_by_key(|row| !row.top);
		rows
	}
}

/// The row of a stored session; `folder` is the folder it shows (another
/// folder's session while every folder is listed), `open` whether the pane
/// that has it open works.
fn row(
	info: acp::SessionInfo,
	mark: Option<&Mark>,
	open: Option<bool>,
	folder: Option<String>,
	now: Timestamp,
) -> Row {
	let at = info
		.updated_at
		.as_deref()
		.and_then(|s| s.parse::<Timestamp>().ok());
	let title = info
		.title
		.clone()
		.filter(|title| !title.trim().is_empty())
		.unwrap_or_else(|| stencil_i18n::tr!("overlays_picker.untitled_session").into_owned());
	let id = info.session_id.0.to_string();
	let name = mark.and_then(|mark| mark.name.clone());
	let mut row = match name {
		// Still found by the title it has at the agent.
		Some(name) => {
			let mut row = Row::new(id, name, Pick::Session(Box::new(info)));
			row.search = title;
			row
		},
		None => Row::new(id, title, Pick::Session(Box::new(info))),
	};
	row.detail = folder;
	row.top = mark.is_some_and(|mark| mark.pinned.is_some());
	row.group = Some(
		if row.top {
			stencil_i18n::tr!("overlays_picker.pinned")
		} else {
			at.map_or_else(|| stencil_i18n::tr!("overlays_picker.day_earlier"), |at| day(at, now))
		}
		.into_owned(),
	);
	row.facts
		.insert("when".into(), Value::String(at.map_or_default(|at| ago(at, now))));
	row.badges.extend(open.map(|working| {
		if working {
			json!({"text": stencil_i18n::tr!("overlays_picker.running"), "tone": "accent"})
		} else {
			json!({"text": stencil_i18n::tr!("overlays_picker.open")})
		}
	}));
	row.title = at.map(stamp);
	row
}

/// The folder a session row shows: `cwd` home relative (`~/…`), or `None`
/// when it is the chat's folder `chat` (or unknown). `chat` is
/// [`canonical`]; `cwd` is compared canonicalized, so paths differing only
/// by symlinks (`/tmp/x`, `/private/tmp/x`) are the same folder.
pub(super) fn folder_label(cwd: &Path, chat: Option<&Path>, home: Option<&Path>) -> Option<String> {
	if cwd.is_empty() || chat.is_some_and(|chat| *canonical(cwd) == *chat) {
		return None;
	}
	Some(home_relative(cwd, home))
}

/// `path` from the home folder on (`~/…`) when it is in it.
pub(super) fn home_relative(path: &Path, home: Option<&Path>) -> String {
	match home.and_then(|home| path.strip_prefix(home).ok()) {
		Some(rel) if rel.is_empty() => "~".to_owned(),
		Some(rel) => format!("~/{}", rel.display()),
		None => path.display().to_string(),
	}
}

/// `path` with symlinks resolved, or as given when that fails (gone, or not
/// on this machine).
pub(super) fn canonical(path: &Path) -> Cow<'_, Path> {
	std::fs::canonicalize(path).map_or(Cow::Borrowed(path), Cow::Owned)
}

impl Picker {
	/// The stored sessions, filled by [`Feed::Sessions`]; `current` is the
	/// open one.
	pub fn sessions(current: Option<&str>) -> Self {
		let mut picker = Self::new(
			SESSIONS,
			stencil_i18n::tr!("overlays_picker.title_sessions").into_owned(),
			"history",
			"overlays_picker.noun_sessions",
		);
		picker.layout = "cards";
		picker.verb = "overlays_picker.verb_resume";
		picker.columns = vec![json!({"format": "time", "id": "when"})];
		picker.current = current.map(str::to_owned);
		picker.kind = Kind::Sessions(Box::new(Sessions { loading: true, ..Sessions::default() }));
		picker
	}

	/// The sessions picker the chat opens on (`--sessions`): Esc starts a
	/// new session.
	pub fn startup() -> Self {
		let mut picker = Self::sessions(None);
		if let Some(sessions) = picker.listed() {
			sessions.start = true;
		}
		picker
	}

	/// Lists `scope`'s sessions for a chat in folder `cwd`, and offers the
	/// other scope on Tab ([`Effect::SessionScope`]). Rows of other folders
	/// show theirs while every folder is listed.
	pub fn scoped(mut self, scope: Scope, cwd: impl Into<PathBuf>) -> Self {
		if let Some(sessions) = self.listed() {
			sessions.scope = Some(scope);
			sessions.folder = Some(cwd.into());
		}
		self
	}

	/// Sessions can be deleted, or whatever `removal` says that does
	/// (Backspace or Delete on an empty query, with a confirm); `note`
	/// follows the question.
	pub fn removable(mut self, removal: Removal, note: impl Into<String>) -> Self {
		if let Some(sessions) = self.listed() {
			sessions.removal = Some(removal);
			sessions.note = note.into();
		}
		self
	}

	/// Shows what the user marked on the sessions.
	pub fn marked(mut self, marks: marks::Map) -> Self {
		if let Some(sessions) = self.listed() {
			sessions.marks = marks;
		}
		self.relist();
		self
	}

	/// The sessions picker's state.
	pub(super) fn listed(&mut self) -> Option<&mut Sessions> {
		match &mut self.kind {
			Kind::Sessions(sessions) => Some(sessions),
			_ => None,
		}
	}

	/// Builds the rows again, the selection staying on its session or where
	/// that was.
	fn relist(&mut self) {
		let Kind::Sessions(sessions) = &self.kind else {
			return;
		};
		let rows = sessions.rows(Timestamp::now());
		let at = self
			.selected
			.as_ref()
			.and_then(|id| self.rows.iter().position(|r| r.id == *id));
		self.rows = rows;
		if self
			.selected
			.as_ref()
			.is_some_and(|id| self.rows.iter().any(|r| r.id == *id))
		{
			return;
		}
		self.selected = match at {
			Some(at) => self.rows.get(at).or_else(|| self.rows.last()),
			None => self
				.rows
				.iter()
				.find(|r| Some(&r.id) != self.current.as_ref())
				.or_else(|| self.rows.first()),
		}
		.map(|r| r.id.clone());
	}

	/// Tab: lists the other scope, starting over from its first page.
	fn flip_scope(&mut self) -> Step {
		let Some(sessions) = self.listed() else {
			return Step::Stay;
		};
		let Some(scope) = sessions.scope.map(Scope::other) else {
			return Step::Stay;
		};
		sessions.next = None;
		sessions.loading = true;
		sessions.scope = Some(scope);
		sessions.infos.clear();
		sessions.confirm = None;
		sessions.deleting = None;
		self.rows.clear();
		self.selected = None;
		self.error = None;
		self.notice = None;
		self.relist();
		Step::Run(Effect::SessionScope(scope))
	}

	/// Backspace on the highlighted row: asks to confirm its delete, or
	/// refuses the open session.
	fn ask_delete(&mut self) -> Step {
		let Some(id) = self.row(self.selected.as_deref()).map(|r| r.id.clone()) else {
			return Step::Stay;
		};
		let open = self.current.as_ref() == Some(&id);
		let Some(sessions) = self.listed() else {
			return Step::Stay;
		};
		let Some(removal) = sessions.removal.filter(|_| !sessions.leaving(&id)) else {
			return Step::Stay;
		};
		if !open {
			sessions.confirm = Some(id);
			return Step::Stay;
		}
		let refusal = match removal {
			Removal::Delete => stencil_i18n::tr!(
				"overlays_picker.the_open_session_can_t_be_deleted_start_a_new_one_first"
			),
			Removal::Archive => {
				stencil_i18n::tr!("overlays_picker.the_open_session_can_t_be_archived")
			},
		};
		self.notice = Some(refusal.into_owned());
		Step::Stay
	}

	/// The confirmed delete.
	fn delete(&mut self) -> Step {
		let Some(sessions) = self.listed() else {
			return Step::Stay;
		};
		let Some(id) = sessions.confirm.take() else {
			return Step::Stay;
		};
		sessions.deleting = Some(id.clone());
		Step::Run(Effect::DeleteSession(acp::SessionId::new(id)))
	}

	/// The highlighted session and its label.
	fn highlighted(&self) -> Option<(&acp::SessionInfo, &str)> {
		let row = self.row(self.selected.as_deref())?;
		match &row.pick {
			Pick::Session(info) => Some((info, &row.label)),
			_ => None,
		}
	}

	/// F2: asks for the highlighted session's new name.
	fn rename(&self) -> Step {
		match self.highlighted() {
			Some((info, label)) => {
				Step::Run(Effect::Open(Box::new(Rename::new(info.session_id.clone(), label))))
			},
			None => Step::Stay,
		}
	}

	/// Pins or unpins the highlighted session (`None`: the other way round).
	fn pin(&self, on: Option<bool>) -> Step {
		let (Some((info, _)), Kind::Sessions(sessions)) = (self.highlighted(), &self.kind) else {
			return Step::Stay;
		};
		let pinned = sessions
			.mark(&info.session_id.0)
			.is_some_and(|mark| mark.pinned.is_some());
		let on = on.unwrap_or(!pinned);
		if on == pinned {
			return Step::Stay;
		}
		Step::Run(Effect::MarkSession {
			id:     info.session_id.clone(),
			change: Change::Pin(on.then(|| Pinned::of(info))),
		})
	}

	/// Puts the highlighted session away, or back. An agent whose delete
	/// archives does it itself.
	fn archive(&mut self) -> Step {
		let Kind::Sessions(sessions) = &self.kind else {
			return Step::Stay;
		};
		if sessions.removal == Some(Removal::Archive) {
			return self.ask_delete();
		}
		match self.highlighted() {
			Some((info, _)) => Step::Run(Effect::MarkSession {
				id:     info.session_id.clone(),
				change: Change::Archive(!sessions.archived),
			}),
			None => Step::Stay,
		}
	}

	/// Shows the archived sessions, or the others again.
	fn flip_archived(&mut self) -> Step {
		if let Some(sessions) = self.listed() {
			sessions.archived =
				!sessions.archived && sessions.marks.values().any(|mark| mark.archived);
		}
		self.selected = None;
		self.relist();
		Step::Stay
	}

	/// The next page when the selection reached the last loaded row.
	pub(super) fn more(&mut self, shown: &[String]) -> Step {
		if self.selected.is_none() || shown.last() != self.selected.as_ref() {
			return Step::Stay;
		}
		if let Some(sessions) = self.listed()
			&& !sessions.loading
			&& let Some(cursor) = sessions.next.clone()
		{
			sessions.loading = true;
			return Step::Run(Effect::MoreSessions(cursor));
		}
		Step::Stay
	}

	/// A key only the sessions picker has; `None` passes it on.
	pub(super) fn session_key(&mut self, key: &Key) -> Option<Step> {
		let empty = self.query.is_empty();
		let sessions = self.listed()?;
		if sessions.confirm.is_some() {
			if key.is("enter") || key.is("y") {
				return Some(self.delete());
			}
			if key.is("escape") || key.is("n") {
				sessions.confirm = None;
			}
			return Some(Step::Stay);
		}
		let step = if (key.is("backspace") || key.is("delete")) && empty {
			self.ask_delete()
		} else if key.is("f2") || key.is("ctrl+r") {
			self.rename()
		} else if key.is("alt+k") {
			self.pin(Some(true))
		} else if key.is("alt+shift+k") {
			self.pin(Some(false))
		} else if key.is("alt+a") {
			self.archive()
		} else if key.is("alt+shift+a") {
			self.flip_archived()
		} else if key.is("tab") && sessions.scope.is_some() {
			self.flip_scope()
		} else {
			return None;
		};
		Some(step)
	}

	/// An action only the sessions picker has.
	pub(super) fn session_act(&mut self, act: &str) -> Step {
		match act {
			"delete" => self.ask_delete(),
			"delete-confirm" => self.delete(),
			"rename" => self.rename(),
			"pin" => self.pin(None),
			"archive" => self.archive(),
			"archived" => self.flip_archived(),
			"scope" => self.flip_scope(),
			"cancel" => {
				if let Some(sessions) = self.listed() {
					sessions.confirm = None;
				}
				Step::Stay
			},
			"retry" => {
				let Some(sessions) = self.listed() else {
					return Step::Stay;
				};
				sessions.loading = true;
				self.error = None;
				Step::Run(Effect::MoreSessions(String::new()))
			},
			_ => Step::Stay,
		}
	}

	/// What the sessions picker waited for.
	pub(super) fn session_feed(&mut self, feed: Feed) {
		if let Feed::Refused(err) = feed {
			self.notice = Some(err);
			return;
		}
		if let Feed::Failed(err) = feed {
			if let Some(sessions) = self.listed() {
				sessions.deleting = None;
				sessions.loading = false;
			}
			self.error = Some(err);
			return;
		}
		let Some(sessions) = self.listed() else {
			return;
		};
		match feed {
			Feed::Sessions { mut list, next } => {
				// Newest first; ACP doesn't promise an order.
				list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
				let last = list.is_empty();
				for info in list {
					if !sessions
						.infos
						.iter()
						.any(|known| known.session_id == info.session_id)
					{
						sessions.infos.push(info);
					}
				}
				// OpenCode gives a cursor with every page: an empty one is the
				// last.
				sessions.next = next.filter(|cursor| !cursor.is_empty() && !last);
				sessions.loading = false;
			},
			Feed::Deleted(id) => {
				sessions.deleting.take_if(|deleting| **deleting == *id.0);
				sessions.confirm.take_if(|confirm| **confirm == *id.0);
				sessions.infos.retain(|info| info.session_id != id);
				sessions.marks.remove(&*id.0);
			},
			Feed::Renamed { id, title } => {
				if let Some(info) = sessions.infos.iter_mut().find(|info| info.session_id == id) {
					info.title = Some(title);
				}
			},
			Feed::Marks(marks) => {
				sessions.marks = marks;
				sessions.archived &= sessions.marks.values().any(|mark| mark.archived);
			},
			Feed::Open(open) => {
				sessions.open = open;
				// The check says it of the chat's own.
				if let Some(current) = &self.current
					&& let Kind::Sessions(sessions) = &mut self.kind
				{
					sessions.open.remove(current);
				}
			},
			_ => return,
		}
		self.relist();
	}
}
