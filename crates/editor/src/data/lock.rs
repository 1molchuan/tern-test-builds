//! A lockfile's packages: what changed since `HEAD`, why each is there,
//! the ones locked at several versions.
//!
//! The left column filters and lists the packages of a scope (All, Since
//! HEAD when the lockfile changed since its last commit, Duplicates,
//! Workspace when it locks several members) with a summary line; the right
//! column details the selected one: its versions (old → new), source and
//! step, the chains from a workspace member that pull it in, what it
//! depends on and what depends on it, and its source and checksum. When the
//! registry may be asked, its description, release notes and the Rust
//! version it needs join in. A member's detail tells the members it uses
//! apart from its other dependencies, how many outside packages it pulls
//! in, and opens its manifest beside. Lockfiles record no features, so
//! none are shown.
//!
//! Parses run off the UI thread; they read the workspace the lockfile is
//! the root of, so `[patch]` and other path packages stop reading as
//! members and pnpm importers carry their package names.

pub(super) mod model;

use std::{
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};

use stencil_data::net::Fetch;
use stencil_deps::{
	Ecosystem,
	lock::{self, Change, Lock},
	registry::{self, Info},
	semver::Jump,
	workspace::Workspace,
};
use stencil_hash::HashMap;
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_thread::Wake;
use stencil_ui::{Event, EventKind, Items, Key, NodeId, ScrollBlock, Tag, Ui, ui};

use self::model::{Delta, Entry, Scope};
use super::{
	Net, Show,
	form::{Job, Poll},
};
use crate::{EditorHost, EditorMut};

/// A list row's height (px).
const ROW: f32 = 28.0;
/// How many chains "Why it's here" shows before "+ N more paths".
const PATHS: usize = 3;
/// How many chains are counted at most.
const MAX_PATHS: usize = 99;
/// How long registry answers stay fresh in the cache.
const REGISTRY_AGE: Duration = Duration::from_hours(1);

/// A parsed lockfile with what `HEAD` had.
struct Parsed {
	/// The packages.
	lock:    Lock,
	/// `HEAD`'s packages, when the file changed since.
	head:    Option<Lock>,
	/// What changed since `HEAD`.
	changes: Vec<Change>,
	/// Names locked at several versions.
	dups:    Vec<Vec<usize>>,
	/// The workspace's `rust-version` (Cargo).
	rust:    Option<String>,
	/// The workspace the lockfile is the root of.
	ws:      Option<Workspace>,
	/// How many members the lock has.
	members: usize,
}

impl Parsed {
	/// Member `p`'s manifest, when its folder is known.
	fn manifest(&self, p: &lock::Package) -> Option<PathBuf> {
		let ws = self.ws.as_ref()?;
		let dir = p.dir.as_deref()?;
		ws.members
			.iter()
			.find(|m| m.dir == dir)
			.map(|m| ws.manifest_of(m))
	}
}

/// A lockfile's package explorer (see the module docs).
pub struct LockView {
	/// The host's block id.
	id:       u64,
	/// `.ed-dl`.
	root:     NodeId,
	/// The filter field.
	filter:   NodeId,
	/// `.ed-dl-scopes`.
	scopes:   NodeId,
	/// `.ed-dl-sum`.
	summary:  NodeId,
	/// `.ed-dl-list`, the virtual container.
	list:     NodeId,
	/// `.ed-dl-detail`.
	detail:   NodeId,
	/// Wakes the window when background work answers.
	waker:    Wake,
	/// The document version shown.
	seen:     Option<u64>,
	/// The parse out.
	job:      Option<Job<Result<Parsed, String>>>,
	/// The packages.
	data:     Option<Arc<Parsed>>,
	/// Why the lockfile didn't parse.
	error:    Option<String>,
	/// The scope listed.
	scope:    Scope,
	/// The filter.
	query:    String,
	/// The rows listed.
	entries:  Vec<Entry>,
	/// The selected row.
	sel:      Option<usize>,
	/// "+ N more paths" was opened.
	all_why:  bool,
	/// What may be fetched.
	net:      Net,
	/// Registry answers by package (`None`: no answer).
	infos:    HashMap<String, Option<Arc<Info>>>,
	/// Registry fetches out.
	fetching: Vec<(String, Job<Option<Info>>)>,
}

impl LockView {
	/// Mounts block `id`'s explorer under `parent`; `waker` wakes the window
	/// when off-thread parses and registry answers finish.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, waker: &Wake) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-dl" role="region" aria-label={tr!("data_lock.region")}>
				<div class="ed-dl-side">
					<div class="ed-dl-find">
						<i:search/>
						<input ref=filter class="ed-dl-filter" type="search" autocomplete="off" spellcheck="false"
							aria-label={tr!("data_lock.filter_label")}
							on:input={move |app: &mut A, _| filtered(app, id)}
							on:keydown={move |app: &mut A, ev| filter_key(app, id, ev)}/>
					</div>
					<div ref=scopes class="ed-dl-scopes" role="tablist"/>
					<div ref=summary class="ed-dl-sum"/>
					<div class="ed-dl-scroll" tabindex="0" role="listbox" aria-label={tr!("data_lock.region")}
						on:keydown={move |app: &mut A, ev| list_key(app, id, ev)}>
						<div ref=list class="ed-dl-list"/>
					</div>
				</div>
				<div ref=detail class="ed-dl-detail" on:keydown={move |app: &mut A, ev| detail_key(app, id, ev)}/>
			</div>
		);
		ui.observe_size(r.root, move |app: &mut A, _, size| {
			with(app, id, |ui, v| ui.toggle_class(v.root, "narrow", size.w < 600.0));
		});
		Self {
			id,
			root: r.root,
			filter: r.filter,
			scopes: r.scopes,
			summary: r.summary,
			list: r.list,
			detail: r.detail,
			waker: waker.clone(),
			seen: None,
			job: None,
			data: None,
			error: None,
			scope: Scope::All,
			query: String::new(),
			entries: Vec::new(),
			sel: None,
			all_why: false,
			net: Net::default(),
			infos: HashMap::default(),
			fetching: Vec::new(),
		}
	}

	/// The root element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Shows the lockfile `text` at document `version` (its kind by
	/// `show.path`, "Since HEAD" against `show.head`); cheap when `version`
	/// is the one shown.
	pub fn show<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		text: &str,
		version: u64,
		show: &Show<'_>,
	) {
		if *show.net != self.net {
			self.net = show.net.clone();
			self.infos.retain(|_, i| i.is_some());
			self.ask_registry();
		}
		if self.seen == Some(version) {
			return;
		}
		self.seen = Some(version);
		let path = Path::new(show.path);
		let name = path
			.file_name()
			.and_then(|n| n.to_str())
			.unwrap_or_default()
			.to_owned();
		let dir = path.parent().map(Path::to_path_buf);
		let text = text.to_owned();
		let head = show
			.head
			.map(|h| h.text(0..h.len()).into_owned())
			.filter(|h| *h != text);
		tracing::debug!(bytes = text.len(), name = name.as_str(), "lockfile read");
		ui.add_class(self.root, "loading");
		self.job = Some(Job::spawn(&self.waker, move || {
			parse(&name, &text, head.as_deref(), dir.as_deref())
		}));
	}

	/// Applies finished parses and registry answers; true when anything
	/// changed.
	pub fn refresh<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let parsed = self.took_parse(ui);
		let answered = self.took_infos();
		if answered {
			self.render_detail(ui);
		}
		parsed || answered
	}

	/// Applies a finished parse.
	fn took_parse<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let Some(Poll::Done(out)) = self.job.as_ref().map(Job::poll) else {
			return false;
		};
		self.job = None;
		ui.remove_class(self.root, "loading");
		match out {
			Some(Ok(parsed)) => {
				let keep = self.selected_name();
				if self.data.is_none() {
					self.scope = if parsed.head.is_some() && !parsed.changes.is_empty() {
						Scope::Head
					} else {
						Scope::All
					};
				}
				if self.scope == Scope::Workspace && parsed.members < 2 {
					self.scope = Scope::All;
				}
				self.error = None;
				self.data = Some(Arc::new(parsed));
				self.relist(ui, keep.as_deref());
			},
			Some(Err(error)) => {
				self.error = Some(error);
				self.data = None;
				self.relist(ui, None);
			},
			None => {},
		}
		true
	}

	/// Applies registry answers.
	fn took_infos(&mut self) -> bool {
		let before = self.fetching.len();
		let mut i = 0;
		while i < self.fetching.len() {
			if let Poll::Done(info) = self.fetching[i].1.poll() {
				let (name, _) = self.fetching.remove(i);
				self.infos.insert(name, info.flatten().map(Arc::new));
			} else {
				i += 1;
			}
		}
		self.fetching.len() != before
	}

	/// Whether no background work is out.
	pub const fn settled(&self) -> bool {
		self.job.is_none() && self.fetching.is_empty()
	}

	/// Gives the explorer the keyboard.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		if let Some(scroll) = ui.parent(self.list) {
			ui.focus(scroll);
		}
	}

	/// The selected package (`tokio`): the toolbar's crumb.
	pub fn crumbs(&self) -> Vec<String> {
		self.selected_name().into_iter().collect()
	}

	/// Opens the package filter (⌘F).
	pub fn open_find<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		ui.focus(self.filter);
		ui.select_input(self.filter);
	}

	/// The selected package's name.
	fn selected_name(&self) -> Option<String> {
		let data = self.data.as_ref()?;
		let e = self.entries.get(self.sel?)?;
		Some(e.name(&data.lock, data.head.as_ref()).to_owned())
	}

	/// Lists the scope again, keeping the package named `keep` selected
	/// when it is still listed.
	fn relist<A: EditorHost>(&mut self, ui: &mut Ui<A>, keep: Option<&str>) {
		self.render_scopes(ui);
		let Some(data) = self.data.clone() else {
			self.entries.clear();
			self.sel = None;
			self.fill(ui);
			self.render_detail(ui);
			return;
		};
		self.entries = model::entries(
			&data.lock,
			data.head.as_ref(),
			&data.changes,
			&data.dups,
			self.scope,
			&self.query,
		);
		self.sel = keep
			.and_then(|k| {
				self
					.entries
					.iter()
					.position(|e| e.name(&data.lock, data.head.as_ref()) == k)
			})
			// Else the first that isn't a member: members tell no story.
			.or_else(|| {
				self
					.entries
					.iter()
					.position(|e| e.new.is_none_or(|n| !data.lock.packages[n].member))
			})
			.or_else(|| (!self.entries.is_empty()).then_some(0));
		let placeholder = tr!("data_lock.filter", n = data.lock.packages.len());
		ui.set_attr(self.filter, "placeholder", placeholder);
		self.fill(ui);
		self.select(ui, self.sel);
	}

	/// The scope tabs and the summary line.
	fn render_scopes<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let id = self.id;
		ui.clear_children(self.scopes);
		ui.clear_children(self.summary);
		let Some(data) = &self.data else {
			if let Some(error) = &self.error {
				let s = el(ui, self.summary, Tag::Span, "bad");
				ui.set_text(s, &tr!("data_lock.failed", error = error.as_str()));
			}
			return;
		};
		let mut tabs = vec![(Scope::All, tr!("data_lock.all"), data.lock.packages.len())];
		if data.head.is_some() {
			tabs.push((Scope::Head, tr!("data_lock.since_head"), data.changes.len()));
		}
		tabs.push((Scope::Dups, tr!("data_lock.duplicates"), data.dups.len()));
		if data.members >= 2 {
			tabs.push((Scope::Workspace, tr!("data_lock.workspace"), data.members));
		}
		for (scope, label, n) in tabs {
			let b = el(ui, self.scopes, Tag::Button, "ed-dl-scope tp-press");
			ui.set_attr(b, "type", "button");
			ui.set_attr(b, "role", "tab");
			ui.toggle_class(b, "on", scope == self.scope);
			ui.set_attr(b, "aria-selected", scope == self.scope);
			let l = el(ui, b, Tag::Span, "");
			ui.set_text(l, &label);
			let c = el(ui, b, Tag::Span, "n");
			ui.set_text(c, &n.to_string());
			ui.on(b, EventKind::Click, move |app: &mut A, _| {
				with(app, id, |ui, v| {
					if v.scope != scope {
						let keep = v.selected_name();
						v.scope = scope;
						v.relist(ui, keep.as_deref());
					}
				});
			});
		}
		let sum = self.summary;
		match self.scope {
			Scope::Head => {
				let count = |f: fn(&Change) -> bool| data.changes.iter().filter(|c| f(c)).count();
				let updated = count(|c| matches!(c, Change::Updated(..)));
				let added = count(|c| matches!(c, Change::Added(_)));
				let removed = count(|c| matches!(c, Change::Removed(_)));
				let mut first = true;
				for (n, key, class) in [
					(updated, "data_lock.updated", "up"),
					(added, "data_lock.added", "ok"),
					(removed, "data_lock.removed", "bad"),
				] {
					if n == 0 {
						continue;
					}
					if !first {
						let s = el(ui, sum, Tag::Span, "sep");
						ui.set_text(s, " · ");
					}
					first = false;
					let s = el(ui, sum, Tag::Span, class);
					ui.set_text(s, &tr!(key, n = n));
				}
			},
			Scope::All => {
				let s = el(ui, sum, Tag::Span, "");
				ui.set_text(
					s,
					&tr!("data_lock.summary_all", n = data.lock.packages.len(), members = data.members),
				);
			},
			Scope::Workspace => {
				let s = el(ui, sum, Tag::Span, "");
				let outside = data.lock.packages.len() - data.members;
				ui.set_text(s, &tr!("data_lock.summary_members", n = data.members, outside = outside));
			},
			Scope::Dups => {
				let s = el(ui, sum, Tag::Span, "");
				ui.set_text(s, &tr!("data_lock.summary_dups", n = data.dups.len()));
			},
		}
	}

	/// Remounts the list's rows.
	fn fill<A: EditorHost>(&self, ui: &mut Ui<A>) {
		ui.take_items(self.list);
		ui.clear_items(self.list);
		ui.clear_children(self.list);
		let zoom = ui.zoom_of(self.list);
		let rev = self.seen.unwrap_or(0) ^ (self.scope as u64) << 48;
		ui.sync_items(self.list, (0..self.entries.len()).map(|i| (i as u64, rev)), |_, _| {
			zoom.window(ROW)
		});
		let id = self.id;
		ui.set_items(self.list, Items {
			mount:   Box::new(move |app: &mut A, i| mount_row(app, id, i)),
			unmount: Box::new(|app: &mut A, _, node| app.ui().remove(node)),
		});
		if self.entries.is_empty() && self.data.is_some() {
			let e = el(ui, self.list, Tag::Div, "ed-dl-empty");
			ui.set_text(e, &tr!("data_lock.empty"));
		}
	}

	/// Builds list row `i` (detached).
	fn row<A: EditorHost>(&self, ui: &mut Ui<A>, i: usize) -> NodeId {
		let row = ui.create(Tag::Div);
		ui.add_class(row, "ed-dl-row");
		ui.set_attr(row, "role", "option");
		let (Some(data), Some(e)) = (&self.data, self.entries.get(i)) else {
			return row;
		};
		ui.toggle_class(row, "sel", self.sel == Some(i));
		let id = self.id;
		ui.on(row, EventKind::Click, move |app: &mut A, _| {
			with(app, id, |ui, v| {
				v.select(ui, Some(i));
				v.focus(ui);
			});
		});
		let glyph = el(ui, row, Tag::Span, "ed-dl-glyph");
		match e.delta {
			Delta::Up => {
				ui!(ui, glyph => <i:arrow-up/>);
			},
			Delta::Down => {
				ui!(ui, glyph => <i:arrow-down/>);
			},
			Delta::Added => {
				ui!(ui, glyph => <i:plus/>);
			},
			Delta::Removed => {
				ui!(ui, glyph => <i:minus/>);
			},
			Delta::Same => {},
		}
		ui.add_class(row, match e.delta {
			Delta::Up | Delta::Down => "up",
			Delta::Added => "added",
			Delta::Removed => "removed",
			Delta::Same => "same",
		});
		let new = e.new.map(|n| &data.lock.packages[n]);
		let old = e
			.old
			.and_then(|o| data.head.as_ref().map(|h| &h.packages[o]));
		let name = el(ui, row, Tag::Span, "ed-dl-name");
		ui.set_text(name, e.name(&data.lock, data.head.as_ref()));
		if new.is_some_and(|p| p.member) {
			ui.add_class(name, "member");
		}
		if self.scope == Scope::Workspace
			&& let Some(p) = new
			&& let Some(dir) = p
				.dir
				.as_deref()
				.and_then(|d| model::folder_hint(&p.name, d))
		{
			ui.add_class(row, "dir");
			let f = el(ui, row, Tag::Span, "ed-dl-dir");
			ui.set_text(f, dir);
			ui.set_attr(f, "title", dir.to_owned());
		}
		let vers = el(ui, row, Tag::Span, "ed-dl-vers mono");
		match (old, new) {
			(Some(o), Some(n)) => {
				let a = el(ui, vers, Tag::Span, "old");
				ui.set_text(a, &o.version);
				ui!(ui, vers => <i:arrow-right/>);
				let b = el(ui, vers, Tag::Span, "new");
				ui.set_text(b, &n.version);
			},
			(Some(p), None) | (None, Some(p)) => ui.set_text(vers, &p.version),
			(None, None) => {},
		}
		row
	}

	/// Selects row `i`, marking it and showing its detail.
	fn select<A: EditorHost>(&mut self, ui: &mut Ui<A>, i: Option<usize>) {
		let old = self.sel;
		self.sel = i.filter(|&i| i < self.entries.len());
		if old != self.sel {
			self.all_why = false;
		}
		if let Some(el) = old.and_then(|i| ui.item_element(self.list, i)) {
			ui.remove_class(el, "sel");
		}
		if let Some(i) = self.sel {
			if let Some(el) = ui.item_element(self.list, i) {
				ui.add_class(el, "sel");
			}
			ui.reveal_item(self.list, i, ScrollBlock::Nearest);
		}
		self.ask_registry();
		self.render_detail(ui);
	}

	/// The selected package: its lock, its index there, and the other
	/// side of an update.
	fn current(&self) -> Option<(&Lock, usize, Option<&str>, &Entry)> {
		let data = self.data.as_deref()?;
		let e = self.entries.get(self.sel?)?;
		match (e.new, e.old) {
			(Some(n), o) => Some((
				&data.lock,
				n,
				o.and_then(|o| Some(data.head.as_ref()?.packages[o].version.as_str())),
				e,
			)),
			(None, Some(o)) => Some((data.head.as_ref()?, o, None, e)),
			(None, None) => None,
		}
	}

	/// Asks the registry about the selected package.
	fn ask_registry(&mut self) {
		let Some(cache) = self.net.cache.clone() else {
			return;
		};
		let Some((lock, pkg, ..)) = self.current() else {
			return;
		};
		let p = &lock.packages[pkg];
		let eco = lock.ecosystem;
		let registry = matches!(
			model::source_label(p.source.as_deref(), p.member, eco).as_str(),
			"crates.io" | "npm"
		);
		let name = p.name.clone();
		if !registry
			|| self.infos.contains_key(&name)
			|| self.fetching.iter().any(|(n, _)| *n == name)
		{
			return;
		}
		let (online, n) = (self.net.online, name.clone());
		let job = Job::spawn(&self.waker, move || {
			let fetch = Fetch { cache: &cache, max_age: REGISTRY_AGE, online };
			registry::info(eco, &n, fetch)
				.map_err(|e| tracing::debug!(%e, package = n.as_str(), "registry unanswered"))
				.ok()
		});
		self.fetching.push((name, job));
	}

	/// The selected package's detail.
	fn render_detail<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let id = self.id;
		let d = self.detail;
		ui.clear_children(d);
		let Some((lock, pkg, from, entry)) = self.current() else {
			if self.data.is_some() || self.error.is_some() {
				return;
			}
			let s = el(ui, d, Tag::Div, "ed-dl-wait");
			ui.set_text(s, &tr!("data_lock.reading"));
			return;
		};
		let data = self.data.as_deref();
		let p = &lock.packages[pkg];
		let info = self.infos.get(&p.name).and_then(Option::as_ref);
		// Head: name, versions, chips, release notes.
		let head = el(ui, d, Tag::Div, "ed-dl-dhead");
		let title = el(ui, head, Tag::H2, "ed-dl-title");
		ui.set_text(title, &p.name);
		let vers = el(ui, head, Tag::Span, "ed-dl-dvers mono");
		if let Some(from) = from {
			let a = el(ui, vers, Tag::Span, "old");
			ui.set_text(a, from);
			ui!(ui, vers => <i:arrow-right/>);
		}
		let b = el(ui, vers, Tag::Span, "new");
		ui.set_text(b, &p.version);
		let chip = el(ui, head, Tag::Span, "ed-dl-chip");
		ui.set_text(chip, &model::source_label(p.source.as_deref(), p.member, lock.ecosystem));
		match entry.delta {
			Delta::Up | Delta::Down => {
				let step = from.and_then(|f| model::step(f, &p.version));
				let label = match (entry.delta, step) {
					(Delta::Down, _) => Some(tr!("data_lock.downgrade")),
					(_, Some(Jump::Major)) => Some(tr!("data_form.jump_major")),
					(_, Some(Jump::Minor)) => Some(tr!("data_form.jump_minor")),
					(_, Some(Jump::Patch)) => Some(tr!("data_form.jump_patch")),
					_ => None,
				};
				if let Some(label) = label {
					let c = el(ui, head, Tag::Span, "ed-dl-chip step");
					ui.toggle_class(c, "major", step == Some(Jump::Major) || entry.delta == Delta::Down);
					ui.set_text(c, &label);
				}
			},
			Delta::Added => {
				let c = el(ui, head, Tag::Span, "ed-dl-chip added");
				ui.set_text(c, &tr!("data_lock.added_chip"));
			},
			Delta::Removed => {
				let c = el(ui, head, Tag::Span, "ed-dl-chip removed");
				ui.set_text(c, &tr!("data_lock.removed_chip"));
			},
			Delta::Same => {},
		}
		el(ui, head, Tag::Span, "ed-dl-gap");
		let manifest = data.filter(|_| p.member).and_then(|d| d.manifest(p));
		if let Some(open) = manifest.clone() {
			let file = open
				.file_name()
				.map_or_else(String::new, |f| f.to_string_lossy().into_owned());
			let b = button(ui, head, "ed-dl-notes", move |app: &mut A| {
				app.open_beside(id, &open, &[]);
			});
			ui.set_attr(b, "title", tr!("data_just.open_beside"));
			ui!(ui, b => <i:split/>);
			let l = el(ui, b, Tag::Span, "");
			ui.set_text(l, &tr!("data_lock.open_manifest", file = file.as_str()));
		}
		let notes = info.and_then(|i| i.notes(&stencil_deps::semver::Version::parse(&p.version)?));
		if let Some(url) = notes {
			let b = button(ui, head, "ed-dl-notes", move |app: &mut A| app.open_url(&url));
			let l = el(ui, b, Tag::Span, "");
			ui.set_text(l, &tr!("data_lock.release_notes"));
			ui!(ui, b => <i:arrow-diag/>);
		}
		if let Some(desc) = info.and_then(|i| i.description.as_deref()) {
			let p = el(ui, d, Tag::P, "ed-dl-desc");
			ui.set_text(p, desc);
		} else if p.member {
			let line = el(ui, d, Tag::P, "ed-dl-desc");
			ui.set_text(line, &tr!("data_lock.pulls_in", n = model::pulls_in(lock, pkg)));
		}
		// Why it's here.
		if !p.member {
			let total = lock.why(pkg, MAX_PATHS);
			let sec = section(ui, d, &tr!("data_lock.why"), &tr!("data_lock.paths", n = total.len()));
			let shown = if self.all_why {
				total.len()
			} else {
				PATHS.min(total.len())
			};
			for chain in &total[..shown] {
				let line = el(ui, sec, Tag::Div, "ed-dl-chain");
				for (i, &step) in chain.iter().enumerate() {
					if i > 0 {
						ui!(ui, line => <i:arrow-right/>);
					}
					let q = &lock.packages[step];
					let c = self.jump_chip(ui, line, &q.name);
					ui.toggle_class(c, "member", q.member);
					ui.toggle_class(c, "here", step == pkg);
				}
			}
			if total.len() > shown {
				let more = total.len() - shown;
				let b = button(ui, sec, "ed-dl-more", move |app: &mut A| {
					with(app, id, |ui, v| {
						v.all_why = true;
						v.render_detail(ui);
					});
				});
				ui.set_text(b, &tr!("data_lock.more_paths", n = more));
			}
		}
		// Depends on (a member's fellow members apart), Required by.
		let names = |ids: &[usize]| -> Vec<String> {
			let mut v: Vec<String> = ids.iter().map(|&i| lock.packages[i].name.clone()).collect();
			v.sort();
			v.dedup();
			v
		};
		let users = lock.dependents(pkg);
		let several = lock.packages.iter().filter(|q| q.member).count() >= 2;
		if p.member && several {
			let (members, others) = model::member_deps(lock, pkg);
			let n = members.len().to_string();
			let sec = section(ui, d, &tr!("data_lock.workspace_deps"), &n);
			self.chips(ui, sec, lock, &members);
			let others = names(&others);
			let sec = section(ui, d, &tr!("data_lock.other_deps"), &others.len().to_string());
			self.links(ui, sec, &others);
			let sec = section(ui, d, &tr!("data_lock.required_by"), &users.len().to_string());
			self.chips(ui, sec, lock, &users);
		} else {
			let deps = names(&p.deps);
			let users = names(&users);
			for (title, list) in
				[(tr!("data_lock.depends_on"), deps), (tr!("data_lock.required_by"), users)]
			{
				let sec = section(ui, d, &title, &list.len().to_string());
				self.links(ui, sec, &list);
			}
		}
		// Facts.
		let needs = info
			.and_then(|i| {
				i.releases
					.iter()
					.find(|r| r.version.to_string() == p.version)
			})
			.and_then(|r| r.rust_version.clone());
		if p.source.is_none() && p.checksum.is_none() && needs.is_none() && manifest.is_none() {
			return;
		}
		let facts = el(ui, d, Tag::Div, "ed-dl-facts");
		let fact = |ui: &mut Ui<A>, label: &str, value: &str, title: &str| {
			let k = el(ui, facts, Tag::Span, "k");
			ui.set_text(k, label);
			let v = el(ui, facts, Tag::Span, "v");
			ui.set_text(v, value);
			ui.set_attr(v, "title", title.to_owned());
			v
		};
		if let Some(path) = &manifest {
			let root = data.and_then(|d| d.ws.as_ref()).map(|ws| ws.root.as_path());
			let shown = root
				.and_then(|r| path.strip_prefix(r).ok())
				.unwrap_or(path)
				.to_string_lossy();
			fact(ui, &tr!("data_lock.manifest"), &shown, &path.to_string_lossy());
		}
		if let Some(s) = &p.source {
			fact(ui, &tr!("data_lock.source"), &model::middle(s, 64), s);
		}
		if let Some(c) = &p.checksum {
			let v = fact(ui, &tr!("data_lock.checksum"), &model::middle(c, 27), c);
			ui.add_class(v, "mono");
		}
		if let Some(need) = needs {
			let have = data.and_then(|d| d.rust.clone());
			let line = match have
				.as_deref()
				.and_then(|h| Some((h, model::fits(&need, h)?)))
			{
				Some((h, true)) => tr!("data_lock.fits", need = need.as_str(), have = h),
				Some((h, false)) => tr!("data_lock.too_new", need = need.as_str(), have = h),
				None => tr!("data_lock.needs_rust", need = need.as_str()),
			};
			fact(ui, &tr!("data_lock.needs"), &line, "");
		}
	}

	/// Packages `ids` of `lock` as chips that select them, members marked
	/// ("Nothing" for none).
	fn chips<A: EditorHost>(&self, ui: &mut Ui<A>, sec: NodeId, lock: &Lock, ids: &[usize]) {
		let line = el(ui, sec, Tag::Div, "ed-dl-chips");
		if ids.is_empty() {
			let s = el(ui, line, Tag::Span, "none");
			ui.set_text(s, &tr!("data_lock.nothing"));
		}
		for &i in ids {
			let q = &lock.packages[i];
			let c = self.jump_chip(ui, line, &q.name);
			ui.toggle_class(c, "member", q.member);
		}
	}

	/// Package names as a ` · `-separated line of links that select them
	/// ("Nothing" for none).
	fn links<A: EditorHost>(&self, ui: &mut Ui<A>, sec: NodeId, names: &[String]) {
		let line = el(ui, sec, Tag::Div, "ed-dl-names");
		if names.is_empty() {
			let s = el(ui, line, Tag::Span, "none");
			ui.set_text(s, &tr!("data_lock.nothing"));
		}
		for (i, n) in names.iter().enumerate() {
			if i > 0 {
				let s = el(ui, line, Tag::Span, "sep");
				ui.set_text(s, " · ");
			}
			let b = self.jump_link(ui, line, n);
			ui.add_class(b, "ed-dl-link");
		}
	}

	/// A chip naming package `name` that selects it.
	fn jump_chip<A: EditorHost>(&self, ui: &mut Ui<A>, parent: NodeId, name: &str) -> NodeId {
		let b = self.jump_link(ui, parent, name);
		ui.add_class(b, "ed-dl-pchip");
		b
	}

	/// A button naming package `name` that selects it (in All when this
	/// scope doesn't list it).
	fn jump_link<A: EditorHost>(&self, ui: &mut Ui<A>, parent: NodeId, name: &str) -> NodeId {
		let id = self.id;
		let target = name.to_owned();
		let b = button(ui, parent, "", move |app: &mut A| {
			with(app, id, |ui, v| v.go_to(ui, &target));
		});
		ui.set_text(b, name);
		b
	}

	/// Selects package `name`, switching to All when needed.
	fn go_to<A: EditorHost>(&mut self, ui: &mut Ui<A>, name: &str) {
		let Some(data) = self.data.clone() else {
			return;
		};
		let found = |v: &Self| {
			v.entries
				.iter()
				.position(|e| e.name(&data.lock, data.head.as_ref()) == name)
		};
		if found(self).is_none() {
			self.scope = Scope::All;
			self.query.clear();
			ui.set_input_value(self.filter, "");
			self.relist(ui, Some(name));
		}
		let i = found(self);
		self.select(ui, i);
	}
}

/// Reads lockfile `text` named `name` and, when given, `HEAD`'s `head`,
/// both fitted to the workspace `dir` (the lockfile's folder) is the root
/// of; the workspace's Rust version comes from the `Cargo.toml` in `dir`.
fn parse(name: &str, text: &str, head: Option<&str>, dir: Option<&Path>) -> Result<Parsed, String> {
	let mut lock = Lock::parse(name, text).map_err(|e| e.to_string())?;
	let mut head = head.and_then(|h| Lock::parse(name, h).ok());
	let ws = dir
		.and_then(|dir| match lock.ecosystem {
			Ecosystem::Cargo => Workspace::cargo(dir),
			Ecosystem::Npm => Workspace::npm(dir),
		})
		.filter(|ws| Some(ws.root.as_path()) == dir);
	if let Some(ws) = &ws {
		lock.fit(ws);
		if let Some(head) = &mut head {
			head.fit(ws);
		}
	}
	let members = lock.packages.iter().filter(|p| p.member).count();
	let changes = head
		.as_ref()
		.map_or_else(Vec::new, |h| lock::diff(h, &lock));
	let dups = lock.duplicates();
	let rust = (lock.ecosystem == Ecosystem::Cargo)
		.then(|| {
			let text = std::fs::read_to_string(dir?.join("Cargo.toml")).ok()?;
			let m = stencil_deps::cargo::Manifest::parse(&text).ok()?;
			match m.package.map(|p| p.rust_version) {
				Some(stencil_deps::cargo::Field::Set(v)) => Some(v),
				_ => m
					.workspace?
					.package
					.into_iter()
					.find(|(k, _)| k == "rust-version")
					.map(|(_, v)| v),
			}
		})
		.flatten();
	Ok(Parsed { lock, head, changes, dups, rust, ws, members })
}

/// An element of `tag` with `class` appended to `parent`.
fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let node = ui.create(tag);
	for c in class.split_whitespace() {
		ui.add_class(node, c);
	}
	ui.append(parent, node);
	node
}

/// A button of `class` running `f` on a click.
fn button<A: EditorHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	class: &str,
	f: impl Fn(&mut A) + 'static,
) -> NodeId {
	let b = el(ui, parent, Tag::Button, class);
	ui.add_class(b, "tp-press");
	ui.set_attr(b, "type", "button");
	ui.on(b, EventKind::Click, move |app: &mut A, ev| {
		ev.stop();
		f(app);
	});
	b
}

/// A detail section headed `title` with `aside` on the right.
fn section<A: 'static>(ui: &mut Ui<A>, parent: NodeId, title: &str, aside: &str) -> NodeId {
	let sec = el(ui, parent, Tag::Section, "ed-dl-sec");
	let head = el(ui, sec, Tag::Div, "ed-dl-sec-head");
	let t = el(ui, head, Tag::H3, "");
	ui.set_text(t, title);
	let a = el(ui, head, Tag::Span, "aside");
	ui.set_text(a, aside);
	sec
}

/// The explorer of block `id` with its UI, if it shows one.
fn with<A: EditorHost, R>(
	app: &mut A,
	id: u64,
	f: impl FnOnce(&mut Ui<A>, &mut LockView) -> R,
) -> Option<R> {
	let EditorMut { ui, view, .. } = app.editor(id)?;
	let lock = view.data_mut()?.lock_mut()?;
	Some(f(ui, lock))
}

/// Mounts list row `i` of block `id` (the virtual container's builder).
fn mount_row<A: EditorHost>(app: &mut A, id: u64, i: usize) -> NodeId {
	if let Some(EditorMut { ui, view, .. }) = app.editor(id)
		&& let Some(lock) = view.data_mut().and_then(|d| d.lock_mut())
	{
		return lock.row(ui, i);
	}
	app.ui().create(Tag::Div)
}

/// The filter changed: the list follows.
fn filtered<A: EditorHost>(app: &mut A, id: u64) {
	with(app, id, |ui, v| {
		let query = ui.input_value(v.filter).to_owned();
		if query != v.query {
			let keep = v.selected_name();
			v.query = query;
			v.relist(ui, keep.as_deref());
		}
	});
}

/// The filter's keys: ↓ and ⏎ go to the list, Esc clears it.
fn filter_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let handled = match ev.key {
		Some(Key::Down | Key::Enter) => with(app, id, |ui, v| v.focus(ui)).is_some(),
		Some(Key::Escape) => with(app, id, |ui, v| {
			ui.set_input_value(v.filter, "");
			if !v.query.is_empty() {
				let keep = v.selected_name();
				v.query.clear();
				v.relist(ui, keep.as_deref());
			}
			v.focus(ui);
		})
		.is_some(),
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// The list's keys: ↑↓ Home End move, ⏎ and → go into the detail.
fn list_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.mods.primary || ev.mods.alt {
		return;
	}
	let handled = with(app, id, |ui, v| {
		let n = v.entries.len();
		if n == 0 {
			return false;
		}
		let at = v.sel.unwrap_or(0);
		let next = match ev.key {
			Some(Key::Up) => at.saturating_sub(1),
			Some(Key::Down) => (at + 1).min(n - 1),
			Some(Key::Home) => 0,
			Some(Key::End) => n - 1,
			Some(Key::PageUp) => at.saturating_sub(10),
			Some(Key::PageDown) => (at + 10).min(n - 1),
			Some(Key::Enter | Key::Right) => {
				let first = first_button(ui, v.detail);
				if let Some(b) = first {
					ui.focus(b);
				}
				return first.is_some();
			},
			_ => return false,
		};
		v.select(ui, Some(next));
		true
	})
	.unwrap_or(false);
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// The detail's keys: ← and Esc go back to the list.
fn detail_key<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if matches!(ev.key, Some(Key::Left | Key::Escape))
		&& with(app, id, |ui, v| v.focus(ui)).is_some()
	{
		ev.prevent();
		ev.stop();
	}
}

/// The first button under `node`, depth first.
fn first_button<A: 'static>(ui: &Ui<A>, node: NodeId) -> Option<NodeId> {
	for &c in ui.children(node) {
		if ui.has_class(c, "tp-press") {
			return Some(c);
		}
		if let Some(b) = first_button(ui, c) {
			return Some(b);
		}
	}
	None
}
