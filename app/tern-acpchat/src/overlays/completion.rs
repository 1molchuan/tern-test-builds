//! Completions for the composer (← Hermes `completion.tsx`): `/` at the
//! start of the draft lists local and agent commands (`omp.autocomplete`, a
//! list at the caret); an `@token` lists the working directory's files and
//! folders in omp's mention bar (`omp.mention-picker`), whose scopes are all
//! files and those changed in git. ↑/↓ move, Enter accepts a row that changes
//! the token (else the draft is sent), Esc closes. Tab accepts a command and
//! switches the files' scope; outside a repository, without scopes, it accepts
//! there too. An accepted folder lists what is in it. Once the draft reads
//! `/command `, what can follow it shows as ghost text; as an argument is
//! typed, the words it can be are listed.

use std::path::Path;

use serde_json::{Value, json};
use stencil_textbuf::{
	fuzzy,
	trigger::{self, Start},
};
use tern_sdk::{Key, Node, ui};

use crate::{
	composer::Composer,
	files::Files,
	msg::Msg,
	overlay::{Action, item_key, moved},
};

/// The completion list's key in `layer` (its events arrive as
/// `Msg::Overlay(KEY, …)`).
pub const KEY: &str = "complete";
/// The most rows offered.
const LIMIT: usize = 50;

/// A command `/` offers.
#[derive(Clone, Debug, Default)]
pub struct Command {
	/// What is typed after the `/`.
	pub name:   String,
	/// What it does.
	pub detail: String,
	/// What it is set to now (the model, the mode).
	pub value:  Option<String>,
	/// What can follow it, as its documentation writes it (`[on|off]`).
	pub args:   String,
	/// The words its first argument can be.
	pub words:  Vec<String>,
}

/// The icon of command `name`, for the names agents share.
fn icon(name: &str) -> &'static str {
	let name = name.trim_start_matches('/');
	match name.rsplit(':').next().unwrap_or(name) {
		"model" | "models" | "modelpreset" => "model",
		"mode" | "approvals" | "permissions" | "allowed-tools" | "security" | "security-review" => {
			"shield"
		},
		"secrets" => "lock",
		"setup" => "gear",
		"config" | "settings" | "statusline" => "settings",
		"effort" | "cost" | "usage" | "status" => "gauge",
		"fast" => "bolt",
		"ultrafast" => "rocket",
		"ultracode" | "workflows" => "workflow",
		"thinking" | "memory" => "brain",
		"rename" => "pencil",
		"agent" => "user",
		"agents" | "hub" | "tasks" | "fleet" => "users",
		"sessions" | "resume" | "history" => "history",
		"new" => "plus",
		"clear" => "eraser",
		"fork" | "branch" => "branch",
		"rewind" | "undo" => "undo",
		"copy" => "copy",
		"log" => "list",
		"changelog" | "release-notes" => "newspaper",
		"login" => "log-in",
		"logout" => "log-out",
		"quit" | "exit" => "power",
		"help" => "help",
		"review" | "pr-comments" => "eye",
		"mcp" => "mcp",
		"init" => "file-plus",
		"add-dir" => "folderPlus",
		"remove-dir" => "folderMinus",
		"stats" => "stats",
		"context" => "context",
		"compact" => "compress",
		"retry" => "redo",
		"jobs" => "jobs",
		"session" => "info",
		"export" => "download",
		"move" => "folderMove",
		"dirs" => "folder-go",
		"delete" => "trash",
		"plan" | "plan-review" | "todo" | "todos" => "list-checks",
		"goal" | "pause_goal" | "resume_goal" => "goal",
		"guided-goal" => "compass",
		"precise" => "precise",
		"git" => "git",
		"restart" => "restart",
		"doctor" => "stethoscope",
		"bug" | "debug" => "bug",
		"terminal-setup" | "bashes" | "ps" => "terminal",
		"btw" | "feedback" => "message",
		"theme" | "output-style" => "palette",
		"browser" | "web" => "globe",
		"simplify" => "shrink",
		"reload-skills" => "refresh",
		"skills" | "run-skill-generator" => "skill",
		"plugins" | "extensions" => "extension",
		_ if name.contains(':') => "skill",
		_ => "action",
	}
}

/// One row.
struct Row {
	/// What replaces the token.
	text:   String,
	/// What the row shows: a command, a file's or folder's name.
	label:  String,
	/// End of the matching command prefix in bytes. Other hits are unmarked.
	prefix: usize,
	/// A dim second column: what a command does, where a file lies.
	detail: Option<String>,
	/// What a command is set to.
	value:  Option<String>,
	/// Its icon.
	icon:   &'static str,
}

/// Match names first, then commands whose description contains the query.
/// Like omp, mark only the characters typed from the start of the name.
fn command_rows(commands: &[Command], query: &str) -> Vec<Row> {
	let mut ranked = fuzzy::rank(commands.iter(), query, |c| c.name.as_str());
	// Enter runs what is typed: `/session` is not `/sessions`.
	ranked.sort_by_key(|hit| hit.item.name != query);
	if ranked.len() < LIMIT && !query.is_empty() && !query.starts_with('/') {
		let names: stencil_hash::HashSet<_> = ranked.iter().map(|hit| &hit.item.name).collect();
		let needle = stencil_i18n::search_key(query);
		let details = commands.iter().filter(|c| {
			!names.contains(&c.name) && stencil_i18n::search_key(&c.detail).contains(&needle)
		});
		let remaining = LIMIT - ranked.len();
		ranked.extend(
			details
				.take(remaining)
				.map(|item| fuzzy::Ranked { item, hits: Vec::new() }),
		);
	}
	ranked
		.into_iter()
		.take(LIMIT)
		.map(|hit| {
			let command = hit.item;
			let prefix = if hit.hits.iter().copied().eq(0..hit.hits.len()) {
				command
					.name
					.char_indices()
					.nth(hit.hits.len())
					.map_or(command.name.len(), |(at, _)| at)
			} else {
				0
			};
			Row {
				text: format!("/{} ", command.name),
				label: command.name.clone(),
				prefix,
				detail: (!command.detail.is_empty()).then(|| command.detail.clone()),
				value: command.value.clone(),
				icon: icon(&command.name),
			}
		})
		.collect()
}

/// The composer's completion list.
#[derive(Default)]
pub struct Completion {
	/// The rows; empty while closed.
	rows:     Vec<Row>,
	/// The highlighted row.
	selected: usize,
	/// The text before the caret the rows answer.
	before:   String,
	/// Where an accepted row replaces the text before the caret (bytes).
	from:     usize,
	/// What was typed to find the rows.
	query:    String,
	/// The rows are files, not commands.
	files:    bool,
	/// The files changed in git are listed, not all; `None` outside a
	/// repository.
	changed:  Option<bool>,
	/// The text before the caret last looked at; `None` before the first.
	asked:    Option<String>,
	/// What can follow the command the draft names, while no argument is
	/// typed.
	hint:     Option<String>,
}

/// The byte index of UTF-16 offset `at` in `text`.
fn byte_at(text: &str, at: usize) -> usize {
	let mut units = 0;
	for (i, c) in text.char_indices() {
		if units >= at {
			return i;
		}
		units += c.len_utf16();
	}
	text.len()
}

/// The UTF-16 length of `text`.
fn len16(text: &str) -> usize {
	text.encode_utf16().count()
}

/// The command `before` names and what is typed of its first argument, once a
/// space follows the name and none the argument.
fn argument<'a>(before: &'a str, commands: &'a [Command]) -> Option<(&'a Command, &'a str)> {
	let (name, typed) = before.strip_prefix('/')?.split_once(' ')?;
	let command = commands.iter().find(|command| command.name == name)?;
	(!typed.contains(char::is_whitespace)).then_some((command, typed))
}

/// The rows of the words that `typed` starts, unless it is one of them.
fn word_rows(words: &[String], typed: &str) -> Vec<Row> {
	if typed.is_empty() || words.iter().any(|word| word == typed) {
		return Vec::new();
	}
	let starts = |word: &&String| {
		let head = word.get(..typed.len());
		head.is_some_and(|head| head.eq_ignore_ascii_case(typed))
	};
	let words = words.iter().filter(starts);
	words
		.map(|word| Row {
			text:   word.clone(),
			label:  word.clone(),
			prefix: typed.len(),
			detail: None,
			value:  None,
			icon:   "action",
		})
		.collect()
}

impl Completion {
	/// Whether the list shows: over files it stays, empty, while another
	/// scope may have some.
	pub const fn is_open(&self) -> bool {
		!self.rows.is_empty() || self.files && matches!(self.changed, Some(true))
	}

	/// Whether the text before `composer`'s caret changed since it was looked
	/// at.
	pub fn stale(&self, composer: &Composer) -> bool {
		let before = &composer.text[..byte_at(&composer.text, composer.cursor)];
		self.asked.as_deref() != Some(before)
	}

	/// Looks at the text before `composer`'s caret, once it is
	/// [`Self::stale`]: `commands` for a leading `/`, and what can follow the
	/// one a draft names; the files of `cwd` for an `@token`.
	pub fn update(
		&mut self,
		composer: &Composer,
		commands: &[Command],
		files: &mut Files,
		cwd: &Path,
	) {
		if !self.stale(composer) {
			return;
		}
		let before = &composer.text[..byte_at(&composer.text, composer.cursor)];
		self.asked = Some(before.to_owned());
		self.rows.clear();
		self.selected = 0;
		let listed = std::mem::take(&mut self.files);
		self.hint = None;
		if let Some((command, typed)) = argument(before, commands) {
			if typed.is_empty() {
				self.hint = Some(command.args.clone()).filter(|args| !args.is_empty());
			}
			self.rows = word_rows(&command.words, typed);
			if !self.rows.is_empty() {
				self.from = before.len() - typed.len();
				before.clone_into(&mut self.before);
				return;
			}
		}
		if let Some(found) = trigger::find(before, before.len(), "/", Start::Line, None)
			&& found.range.start == 0
		{
			let mut query = found.query;
			let canonical;
			if let Some(skill) = query.strip_prefix("ck-")
				&& !commands.iter().any(|c| c.name.starts_with(query))
				&& commands.iter().any(|c| {
					c.name
						.strip_prefix("ck:")
						.is_some_and(|s| s.starts_with(skill))
				}) {
				canonical = format!("ck:{skill}");
				query = &canonical;
			}
			self.rows = command_rows(commands, query);
			self.from = 0;
		} else {
			let Some(found) = trigger::find(before, before.len(), "@", Start::Token, None) else {
				return;
			};
			// A quoted name with spaces is one the list wrote.
			let query = found.query;
			let whole = files.list(cwd).len();
			// Each mention starts over all files.
			let changed = listed && self.changed == Some(true);
			self.changed = files.in_git().then_some(changed && files.in_git());
			let paths = if self.changed == Some(true) {
				files.changed(cwd)
			} else {
				files.list(cwd)
			};
			self.rows = matches(paths, query, whole).map(file_row).collect();
			self.files = true;
			self.from = found.range.start;
			query.clone_into(&mut self.query);
		}
		before.clone_into(&mut self.before);
	}

	/// Agents may advertise commands after the user has already typed `/`.
	pub fn commands_changed(&mut self) {
		if self.asked.as_deref().is_some_and(|s| s.starts_with('/')) {
			self.asked = None;
		}
	}

	/// Hides the list until the text before the caret changes.
	pub fn dismiss(&mut self) {
		self.rows.clear();
		self.files = false;
	}

	/// Lists the files of the other scope: all, or those changed in git.
	fn rescope(&mut self, changed: bool) {
		self.changed = Some(changed);
		self.asked = None;
	}

	/// The list previews command names. Only an argument hint goes in the
	/// editor.
	pub fn ghost(&self, composer: &Composer) -> &str {
		if self.asked.as_deref() == Some(composer.text.as_str())
			&& composer.cursor == len16(&composer.text)
		{
			self.hint.as_deref().unwrap_or_default()
		} else {
			""
		}
	}

	/// Keys while the list is open; whether the key was used.
	pub fn key_press(&mut self, key: &Key, composer: &mut Composer) -> bool {
		if !self.is_open() {
			return false;
		}
		if let Some(changed) = self.changed.filter(|_| self.files)
			&& (key.is("tab") || key.is("shift+tab"))
		{
			self.rescope(!changed);
			return true;
		}
		if self.rows.is_empty() {
			let esc = key.is("escape");
			if esc {
				self.dismiss();
			}
			return esc;
		}
		if let Some(at) = moved(key, self.selected, self.rows.len()) {
			self.selected = at;
			true
		} else if key.is("escape") {
			self.dismiss();
			true
		} else if key.is("tab") {
			self.accept(self.selected, composer)
		} else if key.is("enter") {
			// Enter runs a complete command.
			let typed = self.before[self.from..].trim_end();
			let row = self.rows.get(self.selected);
			if row.is_some_and(|row| row.text.trim_end() != typed) {
				self.accept(self.selected, composer)
			} else {
				self.dismiss();
				false
			}
		} else {
			false
		}
	}

	/// A click on a command or its phone fill arrow completes the name.
	/// In the mention picker a selection moves the file preview.
	pub fn action(&mut self, action: &Action, composer: &mut Composer) {
		match action {
			Action::Act(scope) => self.rescope(scope == GIT),
			Action::Select(item) | Action::Activate(item) => {
				let Ok(i) = item_key(item).parse::<usize>() else {
					return;
				};
				if self.files && matches!(action, Action::Select(_)) {
					self.selected = i;
				} else {
					self.accept(i, composer);
				}
			},
			_ => {},
		}
	}

	/// Replaces the text before the caret with row `i` accepted; false when
	/// the rows answer older text than the draft's.
	fn accept(&mut self, i: usize, composer: &mut Composer) -> bool {
		let before = &composer.text[..byte_at(&composer.text, composer.cursor)];
		if before != self.before {
			return false;
		}
		let Some(row) = self.rows.get(i) else {
			return false;
		};
		let from = len16(&self.before[..self.from]);
		composer.splice(from, composer.cursor, &row.text);
		self.dismiss();
		true
	}

	/// The list's overlay for `layer`, anchored at `input`'s caret (none
	/// while closed).
	pub fn node(&self, input: &str) -> Option<Node<Msg>> {
		if !self.is_open() {
			return None;
		}
		let msg = |action: Action| Msg::Overlay(KEY.to_owned(), action);
		if self.files {
			return Some(self.mentions(input));
		}
		let list_id = format!("layer.{KEY}.select.list");
		let rows = self.rows.iter().enumerate().map(|(i, r)| {
			let (prefix, rest) = r.label.split_at(r.prefix);
			let label = match (prefix, rest) {
				("", _) => ui::Text::from(rest),
				(_, "") => ui::span(prefix).style("mark").into(),
				_ => [ui::span(prefix).style("mark"), ui::span(rest)].into(),
			};
			let mut item = ui::item(label).key(i).icon(r.icon);
			if let Some(detail) = &r.detail {
				item = item.detail(ui::span(detail.as_str()).style("muted"));
			}
			if let Some(value) = &r.value {
				item = item.value(ui::span(value.as_str()).style("muted"));
			}
			item
		});
		Some(
			ui::overlay()
				.anchor(ui::Anchor::Caret(input.to_owned()))
				.key(KEY)
				.role("omp.autocomplete")
				.child(
					ui::col().key("select").role("omp.select").child(
						ui::list()
							.key("list")
							.max_lines(10)
							.empty(stencil_i18n::tr!("overlays_completion.no_commands").into_owned())
							.selected(format!("{list_id}.{}", self.selected))
							.on_select(move |item| msg(Action::Select(item.to_owned())))
							.on_activate(move |item| msg(Action::Activate(item.to_owned())))
							.children(rows),
					),
				)
				.into(),
		)
	}

	/// omp's mention bar over `input`: the files, what is typed after the `@`
	/// in a field under them and the scopes beside it.
	fn mentions(&self, input: &str) -> Node<Msg> {
		let msg = |action: Action| Msg::Overlay(KEY.to_owned(), action);
		let items: Vec<Value> = self
			.rows
			.iter()
			.enumerate()
			.map(|(i, r)| {
				let mut item =
					json!({"id": i.to_string(), "label": r.label, "icon": r.icon, "mono": true});
				if let Some(detail) = &r.detail {
					item["facts"] = json!({"right": detail});
				}
				item
			})
			.collect();
		let order: Vec<String> = (0..self.rows.len()).map(|i| i.to_string()).collect();
		// The query is the draft's after the `@`.
		let from = len16(&self.before[..self.from]) + 1;
		let to = len16(&self.before);
		let all = stencil_i18n::tr!("overlays_completion.files");
		let git = stencil_i18n::tr!("overlays_completion.changed");
		let mut picker = ui::picker()
			.key(KEY)
			.role("omp.mention-picker")
			.prop("modal", false)
			.prop("size", "md")
			.prop("density", "snug")
			.prop("layout", "rows")
			.prop("search", "bar")
			.prop("preview", "none")
			.prop("anchor", json!({"caret": input, "query": [from, to]}))
			.prop("columns", json!([{"id": "right", "format": "text", "priority": 2, "min": 6}]))
			.prop("items", items)
			.prop("order", order)
			.prop("query", &self.query)
			.prop("empty", stencil_i18n::tr!("overlays_completion.no_files").into_owned())
			.on_select(move |item| msg(Action::Select(item.to_owned())))
			.on_activate(move |item| msg(Action::Activate(item.to_owned())));
		if !self.rows.is_empty() {
			picker = picker.prop("selected", self.selected.to_string());
		}
		if let Some(changed) = self.changed {
			picker = picker
				.prop(
					"scopes",
					json!([
						{"id": ALL, "label": all, "icon": "file"},
						{"id": GIT, "label": git, "icon": "git-branch"},
					]),
				)
				.prop("scope", if changed { GIT } else { ALL })
				.prop("placeholder", if changed { git } else { all })
				.on_action_with("scope", move |a| {
					let scope = a.value.as_ref().and_then(Value::as_str).unwrap_or(ALL);
					msg(Action::Act(scope.to_owned()))
				});
		} else {
			picker = picker.prop("placeholder", all);
		}
		picker.into()
	}
}

/// The mention bar's scopes: all files, and those changed in git.
const ALL: &str = "files";
const GIT: &str = "git";

/// The `paths` a mention's `query` finds, at most [`LIMIT`]: nothing typed, or
/// a folder with its `/`, lists what lies right there, folders first; anything
/// else ranks them all. `whole`: how many files there are, so the changed ones
/// (a list of their own) are never cut down to a folder's.
fn matches<'a>(
	paths: &'a [String],
	query: &str,
	whole: usize,
) -> impl Iterator<Item = &'a str> + use<'a> {
	let direct = paths.len() == whole && (query.is_empty() || query.ends_with('/'));
	let found: Vec<&str> = if direct {
		paths
			.iter()
			.map(String::as_str)
			.filter(|path| {
				path
					.strip_prefix(query)
					.is_some_and(|rest| !rest.is_empty() && !rest.trim_end_matches('/').contains('/'))
			})
			.take(LIMIT)
			.collect()
	} else {
		stencil_textbuf::fuzzy::rank(paths.iter(), query, |path| path.as_str())
			.into_iter()
			.take(LIMIT)
			.map(|hit| hit.item.as_str())
			.collect()
	};
	found.into_iter()
}

/// The row of file or folder `path`. A folder's token stays open, for what is
/// in it.
fn file_row(path: &str) -> Row {
	let folder = path.ends_with('/');
	let (dir, name) = match path.trim_end_matches('/').rfind('/') {
		Some(at) => (&path[..at], &path[at + 1..]),
		None => ("", path),
	};
	let end = if folder { "" } else { " " };
	Row {
		text:   if path.contains(char::is_whitespace) || path.contains(['\\', '\'', '"']) {
			// A quote closes the token either way.
			format!("@'{}' ", path.replace('\'', "'\\''"))
		} else {
			format!("@{path}{end}")
		},
		label:  name.to_owned(),
		prefix: 0,
		detail: (!dir.is_empty()).then(|| dir.to_owned()),
		value:  None,
		icon:   if folder { "folder" } else { "file" },
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::history::History;

	/// A composer reading `text`, the caret at its end.
	fn composer(text: &str) -> Composer {
		let mut composer = Composer::new(History::default());
		composer.set(text, None);
		composer
	}

	fn command(name: &str, detail: &str) -> Command {
		Command { name: name.to_owned(), detail: detail.to_owned(), ..Command::default() }
	}

	/// `/goal`, which takes some words and any others, and plain `/compact`.
	fn commands() -> [Command; 2] {
		let goal = Command {
			args: "[<objective>|pause|resume|clear]".into(),
			words: ["pause", "resume", "clear"].map(str::to_owned).to_vec(),
			..command("goal", "Work towards an end")
		};
		[goal, command("compact", "Compact the context")]
	}

	/// What is offered once `text` is typed.
	fn typing(text: &str) -> (Completion, Composer) {
		let mut completion = Completion::default();
		let composer = composer(text);
		completion.update(&composer, &commands(), &mut Files::default(), Path::new("/"));
		(completion, composer)
	}

	#[test]
	fn a_chosen_command_ghosts_what_can_follow_until_an_argument_is_typed() {
		let ghost = |text: &str| {
			let (completion, composer) = typing(text);
			completion.ghost(&composer).to_owned()
		};
		assert_eq!(ghost("/goal "), "[<objective>|pause|resume|clear]");
		assert_eq!(ghost("/goal a"), "");
		assert_eq!(ghost("/compact "), "", "nothing follows it");
		assert_eq!(ghost("/go"), "");
		assert_eq!(ghost("/goal"), "");
	}

	#[test]
	fn the_words_an_argument_can_be_are_listed_until_it_is_one() {
		let words = |text: &str| -> Vec<String> {
			let (completion, _) = typing(text);
			completion
				.rows
				.iter()
				.map(|row| row.label.clone())
				.collect()
		};
		assert_eq!(words("/goal "), [""; 0], "Enter still sends the command alone");
		assert_eq!(words("/goal cle"), ["clear"]);
		assert_eq!(words("/goal RE"), ["resume"]);
		assert_eq!(words("/goal clear"), [""; 0]);
		assert_eq!(words("/goal re-run it"), [""; 0]);
		let (mut completion, mut composer) = typing("/goal cle");
		assert!(completion.key_press(&Key::named("enter"), &mut composer));
		assert_eq!(composer.text, "/goal clear");
	}

	#[test]
	fn slash_marks_only_name_prefixes_and_keeps_the_draft_literal_until_accepted() {
		let mut completion = Completion::default();
		let mut composer = composer("/se");
		let commands = [
			command("sessions", "Open a session"),
			command("session", "Details"),
			Command { value: Some("off".into()), ..command("precise", "Check work") },
			command("config", "Settings"),
		];
		let mut files = Files::default();
		completion.update(&composer, &commands, &mut files, Path::new("/"));
		let overlay = completion.node("input").unwrap();
		let list = &overlay.child_nodes()[0].child_nodes()[0];
		let rows = list.child_nodes();
		assert_eq!(rows.len(), 4);
		assert_eq!(rows[0].props()["label"], json!([{"t":"se", "s":"mark"}, {"t":"ssions"}]));
		assert_eq!(rows[2].props()["label"], "precise");
		assert_eq!(rows[2].props()["value"][0]["t"], "off");
		assert_eq!(rows[3].props()["label"], "config");
		assert!(completion.key_press(&Key::named("down"), &mut composer));
		assert_eq!(completion.ghost(&composer), "");
		assert!(completion.key_press(&Key::named("tab"), &mut composer));
		assert_eq!(composer.text, "/session ");

		composer.set("/session", None);
		completion.update(&composer, &commands, &mut files, Path::new("/"));
		assert!(!completion.key_press(&Key::named("enter"), &mut composer));
		assert_eq!(composer.text, "/session");

		composer.set("/se", None);
		completion.update(&composer, &commands, &mut files, Path::new("/"));
		completion.action(&Action::Select("layer.complete.select.list.0".into()), &mut composer);
		assert_eq!(composer.text, "/sessions ");
	}

	#[test]
	fn a_dashed_skill_name_finds_its_namespaced_command_and_late_commands_reopen_the_list() {
		let mut completion = Completion::default();
		let composer = composer("/ck-co");
		completion.update(&composer, &[], &mut Files::default(), Path::new("/"));
		assert!(!completion.is_open(), "the agent listed nothing yet");
		let commands = [command("ck:cook", "Cook"), command("cost", "")];
		completion.commands_changed();
		completion.update(&composer, &commands, &mut Files::default(), Path::new("/"));
		assert_eq!(completion.rows.first().map(|r| r.label.as_str()), Some("ck:cook"));
	}

	#[test]
	fn accepting_a_file_with_spaces_mentions_only_the_selected_file() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		std::fs::write(root.join("a.mp3"), b"audio").unwrap();
		std::fs::write(root.join("a.mp3 notes.pdf"), b"%PDF").unwrap();
		let mut composer = composer("see @notes");
		let mut completion = Completion::default();
		completion.update(&composer, &[], &mut Files::default(), root);
		assert!(completion.key_press(&Key::named("tab"), &mut composer));
		let none = stencil_acp::acp::PromptCapabilities::new();
		let prompt = crate::prompt::build(&composer.text, root, &[], &none);
		assert!(matches!(prompt.media.as_slice(), [file] if file.name == "a.mp3 notes.pdf"));
	}

	#[test]
	fn accepting_the_row_leads_to_the_hint() {
		let (mut completion, mut composer) = typing("/go");
		assert!(completion.key_press(&Key::named("tab"), &mut composer));
		assert_eq!(composer.text, "/goal ");
		completion.update(&composer, &commands(), &mut Files::default(), Path::new("/"));
		assert_eq!(completion.ghost(&composer), "[<objective>|pause|resume|clear]");
	}

	#[test]
	fn folders_open_and_tab_lists_only_what_changed_in_git() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		std::fs::create_dir_all(root.join("src/view")).unwrap();
		for file in ["src/main.rs", "src/view/dock.rs", "README.md"] {
			std::fs::write(root.join(file), "x").unwrap();
		}
		let git = |args: &[&str]| {
			let run = std::process::Command::new("git")
				.arg("-C")
				.arg(root)
				.args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
				.args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"])
				.args(args)
				.output()
				.unwrap();
			assert!(run.status.success(), "{run:?}");
		};
		git(&["init", "-q"]);
		git(&["add", "."]);
		git(&["commit", "-qm", "one"]);
		std::fs::write(root.join("src/view/dock.rs"), "y").unwrap();
		std::fs::write(root.join("new.txt"), "n").unwrap();
		let mut files = Files::default();
		let mut completion = Completion::default();
		let mut composer = composer("first line\nsee @");
		let mut look = |completion: &mut Completion, composer: &Composer| {
			completion.update(composer, &[], &mut files, root);
			let rows = completion.rows.iter();
			rows
				.map(|r| (r.label.clone(), r.detail.clone().unwrap_or_default()))
				.collect::<Vec<_>>()
		};
		let row = |name: &str, dir: &str| (name.to_owned(), dir.to_owned());
		assert_eq!(look(&mut completion, &composer), [
			row("src/", ""),
			row("README.md", ""),
			row("new.txt", "")
		]);
		assert!(completion.key_press(&Key::named("enter"), &mut composer));
		assert_eq!(composer.text, "first line\nsee @src/", "a folder stays open");
		assert_eq!(look(&mut completion, &composer), [row("view/", "src"), row("main.rs", "src")]);
		composer.set("see @", None);
		look(&mut completion, &composer);
		assert!(completion.key_press(&Key::named("tab"), &mut composer));
		assert_eq!(look(&mut completion, &composer), [
			row("dock.rs", "src/view"),
			row("new.txt", "")
		]);
		composer.set("see @new.txt and @", None);
		assert_eq!(look(&mut completion, &composer).len(), 2, "the scope stays while the list does");
	}
}
