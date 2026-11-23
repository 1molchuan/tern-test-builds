//! The Cloud environment… sheet: what a project's cloud machines start
//! ready from, for the focused pane's checkout.
//!
//! A glass dialog over the panel names the project (its [`ProjectKey`]), who
//! runs its machines (Stencil Cloud or self-hosted) and where its build
//! stands, and edits its [`Definition`]: the machine directory and size, the
//! setup / maintenance / start scripts, non-secret variables and notes.
//! Save stores a new version and starts a build; Rebuild builds the saved
//! one again; View log shows the last build's output. Set up with agent (no
//! build yet) or Fix with agent (the last build failed) closes it and has
//! omp draft the definition on a fresh machine ([`super::cloud::discover`]);
//! the draft comes back here ([`open_with_draft`]), and saving it lets the
//! window ask whether the discovery machine goes.
//!
//! Every [`Environments`] call blocks (HTTP for Stencil Cloud, the local
//! store and E2B for self-hosted), so one worker thread per open sheet owns
//! the backend and answers requests over a channel, waking the window;
//! [`poll`] applies its replies. While a build runs the sheet asks again
//! every [`POLL_MS`].

use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
};

use flume::{Receiver, Sender, TryRecvError};
use jiff::Timestamp;
use stencil_kit::{
	Chip, Dialog, DialogHandle, DialogSize, Empty, EmptyKind, FieldHandle, Segmented,
	SegmentedHandle, SubmitPolicy, TextArea, TextField, ToastLevel, form,
};
use stencil_tern_icons::Icon;
use stencil_thread::Wake;
use stencil_ui::{Component, NodeId, TimerId, Ui, ui};

use super::{Tern, account, git::fmt};
use crate::{
	account::Access,
	cloud::{
		environment::{Definition, DefinitionError, ProjectKey, Size},
		environments::{Env, EnvSource, EnvStatus, Environments},
		provider::Provider,
	},
	gitinfo,
	session::hosts,
	settings::cloud::{CloudSettings, Provider as Choice},
};

/// How often the sheet asks how a running build is doing (ms).
const POLL_MS: f64 = 5_000.0;

/// The most UTF-8 bytes of notes a definition holds
/// ([`Definition::validate`]).
const NOTES_MAX: usize = 16 * 1024;

/// The window's Cloud environment sheet, while one is open.
#[derive(Default)]
pub struct Sheet {
	open: Option<Open>,
}

/// An open sheet: its dialog, its worker and what it knows.
struct Open {
	handle:   DialogHandle,
	/// The checkout a self-hosted build bundles.
	root:     PathBuf,
	/// Who runs the machines, as the sheet opened.
	choice:   Choice,
	/// The project, once the worker identified it.
	project:  Option<ProjectKey>,
	/// The environment as last read; `None` until the first read lands.
	found:    Option<Found>,
	/// What the editor holds.
	draft:    Draft,
	/// A definition to open the editor with instead of the saved one
	/// ([`open_with_draft`]).
	seed:     Option<Definition>,
	/// The editor holds a discovery's draft not saved yet.
	drafted:  bool,
	/// Setup was edited or a save was refused: an empty setup says so.
	tried:    bool,
	/// The save, rebuild or log read under way.
	busy:     Option<Busy>,
	requests: Sender<Req>,
	/// The worker's replies; `None` once it ended.
	replies:  Option<Receiver<Reply>>,
	/// The next status read while a build runs.
	timer:    Option<TimerId>,
	nodes:    Nodes,
	/// The editor, once the environment was read.
	editor:   Option<Editor>,
	/// The build log's dialog, while it shows.
	log:      Option<DialogHandle>,
}

/// The header's and footer's nodes.
#[derive(Clone, Copy)]
struct Nodes {
	provider:  NodeId,
	chip:      NodeId,
	chip_lbl:  NodeId,
	/// Why the last build failed.
	failure:   NodeId,
	/// The GitHub App hint (Stencil Cloud without a way to fetch the code).
	github:    NodeId,
	/// The out-of-date snapshot hint (self-hosted).
	stale:     NodeId,
	/// No environment yet.
	empty:     NodeId,
	loading:   NodeId,
	form:      NodeId,
	/// The inline validation line over the footer.
	error:     NodeId,
	rebuild:   NodeId,
	view_log:  NodeId,
	/// Set up with agent / Fix with agent, and its label.
	agent:     NodeId,
	agent_lbl: NodeId,
}

/// The editor's controls.
struct Editor {
	dir:      FieldHandle,
	size_row: form::FormRow,
	setup:    NodeId,
	notes:    NodeId,
	count:    NodeId,
	/// The variables' rows.
	env:      NodeId,
	/// Each variable row's name and value fields.
	rows:     Vec<(FieldHandle, FieldHandle)>,
}

/// What the worker is doing for the user (status reads are not counted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Busy {
	Saving,
	Rebuilding,
	Reading,
}

/// A request to the worker.
enum Req {
	Lookup,
	Save(Definition),
	Rebuild,
	Log,
}

/// The project's environment as read, and whether its snapshot is stale.
struct Found {
	env:   Option<Env>,
	stale: bool,
}

/// A worker's answer; errors are the user-facing message.
enum Reply {
	Opened(Result<(ProjectKey, Found), String>),
	Found(Result<Found, String>),
	Saved(Result<Found, String>),
	Rebuilt(Result<Found, String>),
	Log(Result<Option<String>, String>),
}

/// What the worker needs to reach the backend.
struct Init {
	cloud:   CloudSettings,
	access:  Option<Access>,
	root:    PathBuf,
	project: Option<ProjectKey>,
}

/// The editor's text: a [`Definition`] whose variables are still rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Draft {
	dir:         String,
	size:        Size,
	setup:       String,
	maintenance: String,
	start:       String,
	rows:        Vec<(String, String)>,
	notes:       String,
}

impl Draft {
	fn of(definition: &Definition) -> Self {
		Self {
			dir:         definition.dir.clone(),
			size:        definition.size,
			setup:       definition.setup.clone(),
			maintenance: definition.maintenance.clone(),
			start:       definition.start.clone(),
			rows:        map_to_rows(&definition.env),
			notes:       definition.notes.clone(),
		}
	}

	/// The definition it describes, if it is one a machine can use.
	fn check(&self) -> Result<Definition, Problem> {
		let env = rows_to_map(&self.rows).map_err(Problem::Rows)?;
		let definition = Definition {
			dir: self.dir.trim().to_owned(),
			size: self.size,
			setup: self.setup.clone(),
			maintenance: self.maintenance.clone(),
			start: self.start.clone(),
			env,
			notes: self.notes.clone(),
		};
		definition.validate().map_err(Problem::Definition)?;
		Ok(definition)
	}
}

/// Which multi-line text a text area edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Text {
	Setup,
	Maintenance,
	Start,
	Notes,
}

impl Text {
	const fn of(self, draft: &mut Draft) -> &mut String {
		match self {
			Self::Setup => &mut draft.setup,
			Self::Maintenance => &mut draft.maintenance,
			Self::Start => &mut draft.start,
			Self::Notes => &mut draft.notes,
		}
	}
}

/// Why variable rows do not make a map.
#[derive(Debug, PartialEq, Eq)]
enum RowsError {
	/// Row `0` has a value but no name.
	Unnamed(usize),
	/// Row `index` names a variable an earlier row set.
	Duplicate { index: usize, key: String },
}

/// Why the editor's definition cannot be saved.
#[derive(Debug, PartialEq, Eq)]
enum Problem {
	Rows(RowsError),
	Definition(DefinitionError),
}

impl Problem {
	/// What the inline error line says.
	fn message(&self) -> String {
		match self {
			Self::Rows(RowsError::Unnamed(_)) => String::from("Name every variable that has a value"),
			Self::Rows(RowsError::Duplicate { key, .. }) => format!("{key} is set twice"),
			Self::Definition(DefinitionError::EmptySetup) => {
				String::from("Setup needs at least one command")
			},
			Self::Definition(DefinitionError::NotesTooLong(_)) => {
				String::from("Notes are longer than 16 KiB")
			},
			Self::Definition(DefinitionError::InvalidDir) => {
				String::from("The directory must be absolute or start with ~/")
			},
			Self::Definition(DefinitionError::InvalidEnvKey(key)) => format!(
				"{key:?} can't name a variable: letters, digits and _, not starting with a digit"
			),
		}
	}
}

/// The variable rows of `env`, sorted by name.
fn map_to_rows(env: &BTreeMap<String, String>) -> Vec<(String, String)> {
	env.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// The variables `rows` set: names trimmed, rows without a name or a value
/// skipped; a value without a name or a name set twice is refused. Names
/// are checked by [`Definition::validate`].
fn rows_to_map(rows: &[(String, String)]) -> Result<BTreeMap<String, String>, RowsError> {
	let mut env = BTreeMap::new();
	for (index, (key, value)) in rows.iter().enumerate() {
		let key = key.trim();
		if key.is_empty() {
			if value.is_empty() {
				continue;
			}
			return Err(RowsError::Unnamed(index));
		}
		if env.insert(key.to_owned(), value.clone()).is_some() {
			return Err(RowsError::Duplicate { index, key: key.to_owned() });
		}
	}
	Ok(env)
}

/// The notes counter (`1,204 / 16,384 bytes`) and whether `notes` are over
/// the limit: UTF-8 bytes, as [`Definition::validate`] counts them.
fn notes_count(notes: &str) -> (String, bool) {
	let n = notes.len();
	(format!("{} / {} bytes", grouped(n), grouped(NOTES_MAX)), n > NOTES_MAX)
}

/// `n` with thousands separators.
fn grouped(n: usize) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// The status chip's text: `Not built`, `Building…`,
/// `Ready · 1a2b3c4 · 3h ago` (no commit part without one) or `Failed`.
fn chip_text(status: &EnvStatus, commit: Option<&str>, now: Timestamp) -> String {
	match status {
		EnvStatus::NotBuilt => String::from("Not built"),
		EnvStatus::Building => String::from("Building…"),
		EnvStatus::Failed { .. } => String::from("Failed"),
		EnvStatus::Ready { built_at } => {
			let age = match stencil_time::ago(
				now.as_second(),
				built_at.as_second(),
				stencil_time::Format::COMPACT,
			)
			.as_str()
			{
				"now" => String::from("just now"),
				age => format!("{age} ago"),
			};
			match commit.map(|c| c.get(..7).unwrap_or(c)) {
				Some(short) => format!("Ready · {short} · {age}"),
				None => format!("Ready · {age}"),
			}
		},
	}
}

/// The chip's tone class.
const fn tone(status: &EnvStatus) -> &'static str {
	match status {
		EnvStatus::NotBuilt => "none",
		EnvStatus::Building => "building",
		EnvStatus::Ready { .. } => "ready",
		EnvStatus::Failed { .. } => "failed",
	}
}

/// The focused pane's checkout on this machine.
pub(super) fn root(app: &Tern) -> Option<PathBuf> {
	app.session
		.focused()
		.filter(|p| hosts::host_of(p.id) == hosts::LOCAL)
		.and_then(|p| gitinfo::root_of(&p.dir.path))
}

/// Whether the sheet can open: the focused pane is a local checkout, and
/// Stencil Cloud has an account signed in.
pub fn available(app: &Tern) -> bool {
	(app.session.settings.cloud.provider == Choice::SelfHosted || account::signed_in(app))
		&& root(app).is_some()
}

/// Whether the sheet shows.
pub const fn is_open(app: &Tern) -> bool {
	app.desktop.cloud_env.open.is_some()
}

/// Opens the sheet for the focused pane's checkout (or brings an open one
/// for it forward), saying why when there is none.
pub fn open(app: &mut Tern) {
	let Some(root) = root(app) else {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"Cloud environments need a local pane in a git repository",
			"",
		);
		return;
	};
	start(app, root, None, None);
}

/// Opens the sheet for `project` at checkout `root` with `draft` in the
/// editor instead of the saved definition (discovery's suggestion); Save
/// stores it.
pub fn open_with_draft(app: &mut Tern, project: ProjectKey, root: PathBuf, draft: Definition) {
	start(app, root, Some(project), Some(draft));
}

/// Mounts the dialog and starts its worker.
fn start(app: &mut Tern, root: PathBuf, project: Option<ProjectKey>, seed: Option<Definition>) {
	if let Some(open) = &app.desktop.cloud_env.open {
		if open.root == root && seed.is_none() {
			open.log.unwrap_or(open.handle).focus_first(&mut app.ui);
			return;
		}
		close(app);
	}
	let (requests, work_rx) = flume::unbounded();
	let (work_tx, replies) = flume::unbounded();
	let init = Init {
		cloud:   app.session.settings.cloud.clone(),
		access:  account::access(app).filter(|_| account::signed_in(app)),
		root:    root.clone(),
		project: project.clone(),
	};
	let wake = app.source_wake(super::woken::Source::CloudEnv);
	let spawned = stencil_thread::Builder::new("tern-cloud-env", stencil_thread::Qos::User)
		.spawn(move || work(init, &work_rx, &work_tx, &wake));
	if let Err(error) = spawned {
		tracing::warn!(%error, "cannot start the cloud environment worker");
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			"Couldn't open the cloud environment",
			&error.to_string(),
		);
		return;
	}
	let choice = app.session.settings.cloud.provider;
	let subtitle = project
		.as_ref()
		.map_or_else(|| crate::session::display_path(&root), ToString::to_string);
	let panel = app.regions.panel;
	let handle = Dialog::<Tern>::new("Cloud environment")
		.subtitle(subtitle)
		.icon(Icon::Box)
		.size(DialogSize::Lg)
		.cancel("Close")
		.primary("Save", save)
		.on_close(closed)
		.open(&mut app.ui, panel);
	let nodes = mount(&mut app.ui, handle, choice);
	app.desktop.cloud_env.open = Some(Open {
		handle,
		root,
		choice,
		project,
		found: None,
		draft: Draft::default(),
		drafted: seed.is_some(),
		seed,
		tried: false,
		busy: None,
		requests,
		replies: Some(replies),
		timer: None,
		nodes,
		editor: None,
		log: None,
	});
	sync(app);
}

/// Builds the header, the loading line, the form's slot and the footer's
/// Rebuild and View log.
fn mount(ui: &mut Ui<Tern>, handle: DialogHandle, choice: Choice) -> Nodes {
	ui.add_class(handle.card, "ce");
	let head = ui!(ui, handle.body =>
		<div class="ce-head">
			<div class="ce-line">
				<span ref=provider class="ce-provider">{choice.label().to_owned()}</span>
				<span ref=chip_slot/>
			</div>
			<p ref=failure class="ce-fail mono" hidden/>
			<p ref=github class="ce-hint warn" hidden>
				<i:warn/><span>"Install the Stencil GitHub App so the cloud can fetch this repo"</span>
			</p>
			<p ref=stale class="ce-hint" hidden>
				<i:info/><span>"This snapshot is out of date: it rebuilds after the next Send, or Rebuild now"</span>
			</p>
			<p ref=empty class="ce-hint" hidden/>
		</div>
	);
	Empty::<Tern>::default()
		.skin(stencil_kit::EmptySkin { root: "ce-hint", ..Default::default() })
		.icon(Icon::Info)
		.body(
			"No environment yet. Describe how to set this project up; Save builds a snapshot its \
			 machines start from",
		)
		.mount_into(ui, head.empty);
	let chip = Chip::<Tern>::default()
		.class("ce-chip")
		.label("Reading…")
		.mount(ui, head.chip_slot);
	ui.add_class(chip.root, "none");
	ui.set_attr(chip.root, "role", "status");
	ui.set_attr(chip.root, "aria-live", "polite");
	let dot = ui!(ui, chip.root => <span class="ce-dot" aria-hidden="true"/>).root;
	ui.insert_before(chip.root, dot, Some(chip.label));
	let body = ui!(ui, handle.body =>
		<div class="ce-main">
			<p ref=loading class="ce-loading"/>
			<div ref=fields class="ce-form" hidden/>
		</div>
	);
	Empty::<Tern>::default()
		.skin(stencil_kit::EmptySkin { root: "ce-loading", ..Default::default() })
		.kind(EmptyKind::Loading)
		.body("Reading this project's environment…")
		.mount_into(ui, body.loading);
	let error = form::error_line(ui, handle.body);
	let lead = ui
		.children(handle.foot)
		.first()
		.copied()
		.unwrap_or(handle.foot);
	let buttons = ui!(ui, lead =>
		<div class="ce-acts">
			<button ref=rebuild class="btn sm quiet" aria-label="Rebuild"
				title="Build the saved environment again from the default branch"
				on:click={|app: &mut Tern, _| rebuild(app)}><i:refresh/>"Rebuild"</button>
			<button ref=view_log class="btn sm quiet" aria-label="View log"
				title="The last build's output"
				on:click={|app: &mut Tern, _| read_log(app)}><i:list/>"View log"</button>
			<button ref=agent class="btn sm quiet" aria-label="Set up with agent" hidden
				on:click={|app: &mut Tern, _| agent(app)}><i:sparkle/><span ref=agent_lbl>"Set up with agent"</span></button>
		</div>
	);
	Nodes {
		provider: head.provider,
		chip: chip.root,
		chip_lbl: chip.label,
		failure: head.failure,
		github: head.github,
		stale: head.stale,
		empty: head.empty,
		loading: body.loading,
		form: body.fields,
		error,
		rebuild: buttons.rebuild,
		view_log: buttons.view_log,
		agent: buttons.agent,
		agent_lbl: buttons.agent_lbl,
	}
}

/// Runs the backend for one sheet: identifies the project, reads its
/// environment, then answers requests until the sheet closes (its sender
/// drops).
fn work(init: Init, requests: &Receiver<Req>, replies: &Sender<Reply>, wake: &Wake) {
	let send = |reply: Reply| {
		let _ = replies.send(reply);
		wake.wake();
	};
	let find = |envs: &Environments, project: &ProjectKey| -> Result<Found, String> {
		let env = envs.lookup(project).map_err(|e| e.to_string())?;
		let stale = env
			.as_ref()
			.is_some_and(|env| envs.stale(env, stencil_time::clock::now()));
		Ok(Found { env, stale })
	};
	let opened = (|| -> Result<_, String> {
		let provider = Provider::new(&init.cloud, init.access).map_err(|e| e.to_string())?;
		let envs = Environments::new(&provider).map_err(|e| e.to_string())?;
		let project = match init.project {
			Some(project) => project,
			None => ProjectKey::of(&init.root).map_err(|e| e.to_string())?,
		};
		let found = find(&envs, &project)?;
		Ok((envs, project, found))
	})();
	let (envs, project) = match opened {
		Ok((envs, project, found)) => {
			send(Reply::Opened(Ok((project.clone(), found))));
			(envs, project)
		},
		Err(error) => {
			send(Reply::Opened(Err(error)));
			return;
		},
	};
	for req in requests {
		let reply = match req {
			Req::Lookup => Reply::Found(find(&envs, &project)),
			Req::Save(definition) => Reply::Saved(
				envs
					.save(&project, &init.root, &definition)
					.map_err(|e| e.to_string())
					.map(|env| {
						let stale = envs.stale(&env, stencil_time::clock::now());
						Found { env: Some(env), stale }
					}),
			),
			Req::Rebuild => Reply::Rebuilt(
				envs
					.rebuild(&project, &init.root)
					.map_err(|e| e.to_string())
					.and_then(|()| find(&envs, &project)),
			),
			Req::Log => Reply::Log(envs.log(&project).map_err(|e| e.to_string())),
		};
		send(reply);
	}
}

/// Applies the worker's replies.
pub fn poll(app: &mut Tern) {
	loop {
		let Some(open) = &mut app.desktop.cloud_env.open else {
			return;
		};
		let Some(replies) = &open.replies else {
			return;
		};
		let reply = match replies.try_recv() {
			Ok(reply) => reply,
			Err(TryRecvError::Empty) => return,
			Err(TryRecvError::Disconnected) => {
				// It answered the open with an error and ended, or died.
				open.replies = None;
				if open.found.is_some() || open.busy.is_some() {
					open.busy = None;
					let handle = open.handle;
					handle.set_busy(&mut app.ui, false);
					handle.set_error(&mut app.ui, Some("The cloud environment worker stopped"));
					sync(app);
				}
				return;
			},
		};
		apply(app, reply);
	}
}

/// Applies one reply.
fn apply(app: &mut Tern, reply: Reply) {
	let Some(open) = &mut app.desktop.cloud_env.open else {
		return;
	};
	let handle = open.handle;
	// The status read, and what the user asked for that it answers.
	let (found, action) = match reply {
		Reply::Opened(Ok((project, found))) => {
			handle.set_subtitle(&mut app.ui, Some(&project.to_string()));
			let definition = open
				.seed
				.take()
				.or_else(|| found.env.as_ref().map(|e| e.definition.clone()))
				.unwrap_or_else(|| fresh(&app.session.settings.cloud, &open.root));
			open.draft = Draft::of(&definition);
			open.project = Some(project);
			open.found = Some(found);
			build_editor(app);
			sync(app);
			schedule(app);
			return;
		},
		Reply::Opened(Err(error)) => {
			tracing::warn!(%error, "cloud environment: cannot read the project's environment");
			app.ui
				.set_text(open.nodes.loading, "Couldn't read this project's environment");
			handle.set_error(&mut app.ui, Some(&error));
			return;
		},
		Reply::Found(result) => (result, None),
		Reply::Saved(result) => (result, Some("save")),
		Reply::Rebuilt(result) => (result, Some("rebuild")),
		Reply::Log(result) => {
			open.busy = None;
			match result {
				Ok(Some(text)) => show_log(app, text),
				Ok(None) => stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Info,
					"No build log yet",
					"A build leaves its output here once it runs",
				),
				Err(error) => {
					tracing::warn!(%error, "cloud environment: cannot read the build log");
					handle.set_error(&mut app.ui, Some(&error));
				},
			}
			sync(app);
			return;
		},
	};
	if let Some(action) = action {
		open.busy = None;
		handle.set_busy(&mut app.ui, false);
		if let Err(error) = &found {
			tracing::warn!(%error, action, "cloud environment");
		}
	}
	// A discovery's draft saved: its machine's fate is the window's call.
	let drafted = (action == Some("save") && found.is_ok() && std::mem::take(&mut open.drafted))
		.then(|| open.project.clone())
		.flatten();
	match found {
		Ok(found) => {
			if action.is_some() {
				handle.set_error(&mut app.ui, None);
			}
			open.found = Some(found);
		},
		// A failed status read keeps what the sheet knew (and keeps polling).
		Err(error) => handle.set_error(&mut app.ui, Some(&error)),
	}
	sync(app);
	schedule(app);
	if let Some(project) = drafted {
		super::cloud::draft_saved(app, &project);
	}
}

/// A definition for a project without an environment: the checkout's
/// directory on the machine as Send to cloud lands it, the preferred size,
/// no scripts.
fn fresh(cloud: &CloudSettings, root: &Path) -> Definition {
	let home = stencil_sys::user::home();
	Definition {
		dir:         crate::cloud::destination(root, home.as_deref()),
		size:        cloud.size,
		setup:       String::new(),
		maintenance: String::new(),
		start:       String::new(),
		env:         BTreeMap::new(),
		notes:       String::new(),
	}
}

/// Asks again in [`POLL_MS`] while a build runs.
fn schedule(app: &mut Tern) {
	let Tern { ui, desktop: super::Desktop { cloud_env, .. }, .. } = app;
	let Some(open) = &mut cloud_env.open else {
		return;
	};
	let building = open
		.found
		.as_ref()
		.and_then(|f| f.env.as_ref())
		.is_some_and(|e| e.status == EnvStatus::Building);
	if !building || open.timer.is_some() {
		return;
	}
	open.timer = Some(ui.after(POLL_MS, |app: &mut Tern| {
		if let Some(open) = &mut app.desktop.cloud_env.open {
			open.timer = None;
			let _ = open.requests.send(Req::Lookup);
		}
	}));
}

/// Fills the form from the draft.
fn build_editor(app: &mut Tern) {
	let Tern { ui, desktop: super::Desktop { cloud_env, .. }, .. } = app;
	let Some(open) = &mut cloud_env.open else {
		return;
	};
	let draft = open.draft.clone();
	let (form_node, loading) = (open.nodes.form, open.nodes.loading);
	ui.set_attr(loading, "hidden", true);
	ui.remove_attr(form_node, "hidden");

	let rows = form::section(ui, form_node, None);
	let mut row = form::row(ui, rows, "Directory");
	row.set_help(ui, Some("Where the checkout lands on the machine: absolute, or ~/ for its home"));
	let dir = TextField::<Tern>::default()
		.mono(true)
		.label("Directory on the machine")
		.placeholder("~/project")
		.value(draft.dir.clone())
		.on_input(|app: &mut Tern, v: &str| edit(app, |d| v.clone_into(&mut d.dir)))
		.mount(ui, row.control);
	let mut size_row = form::row(ui, rows, "Machine size");
	let size: SegmentedHandle = Segmented::<Tern>::default()
		.options(
			Size::ALL
				.iter()
				.map(|s| (s.wire().to_owned(), size_name(*s).to_owned()))
				.collect(),
		)
		.value(draft.size.wire())
		.on_change(|app: &mut Tern, v: &str| {
			if let Some(size) = Size::ALL.into_iter().find(|s| s.wire() == v) {
				edit(app, |d| d.size = size);
				if let Some(editor) = app
					.desktop
					.cloud_env
					.open
					.as_mut()
					.and_then(|o| o.editor.as_mut())
				{
					editor.size_row.set_help(&mut app.ui, Some(size.label()));
				}
			}
		})
		.mount(ui, size_row.control);
	ui.set_attr(size.root, "aria-label", "Machine size");
	let segments: Vec<NodeId> = ui
		.children(size.root)
		.iter()
		.copied()
		.filter(|&n| n != size.thumb)
		.collect();
	for (button, s) in segments.into_iter().zip(Size::ALL) {
		ui.set_attr(button, "title", format!("{}: {}", size_name(s), s.label()));
	}
	size_row.set_help(ui, Some(draft.size.label()));

	let rows = form::section(ui, form_node, Some("Scripts"));
	let setup = area(
		ui,
		rows,
		("Setup", "Setup script"),
		"Required and idempotent: runs in the directory with bash -euo pipefail, services up; the \
		 machine it leaves is the snapshot every Send starts from",
		"npm ci",
		(draft.setup.as_str(), Text::Setup),
	);
	ui.add_class(setup, "ce-setup");
	area(
		ui,
		rows,
		("Maintenance", "Maintenance script"),
		"A quick incremental step after every Send's checkout, such as installing dependencies",
		"npm install",
		(draft.maintenance.as_str(), Text::Maintenance),
	);
	area(
		ui,
		rows,
		("Start", "Start script"),
		"Starts the project's services once the checkout is in place",
		"npm run dev",
		(draft.start.as_str(), Text::Start),
	);

	let rows = form::section(ui, form_node, Some("Environment"));
	let mut row = form::stack(ui, rows, "Variables");
	row.set_help(ui, Some("Not secret: saved with the environment and set on every machine"));
	let env = ui!(ui, row.control =>
		<div class="ce-env" role="group" aria-label="Environment variables"/>
	)
	.root;
	ui!(ui, row.control =>
		<button class="btn sm quiet ce-add" aria-label="Add variable" title="Add a variable"
			on:click={|app: &mut Tern, _| add_row(app)}><i:plus/>"Add variable"</button>
	);

	let rows = form::section(ui, form_node, Some("Notes"));
	let notes = area(
		ui,
		rows,
		("Notes", "Notes"),
		"What agents on the machine should know: how to test and run the project",
		"",
		(draft.notes.as_str(), Text::Notes),
	);
	let parent = ui.parent(notes).unwrap_or(form_node);
	let count = ui!(ui, parent => <span class="ce-count mono" aria-live="polite"/>).root;

	open.editor = Some(Editor { dir, size_row, setup, notes, count, env, rows: Vec::new() });
	render_rows(app, None);
}

/// A size's name on its segment.
const fn size_name(size: Size) -> &'static str {
	match size {
		Size::Small => "Small",
		Size::Default => "Default",
		Size::Large => "Large",
	}
}

/// A labeled multi-line text input editing `text` (`(label, accessible
/// name)`): mono for scripts, spell-checked prose for notes.
fn area(
	ui: &mut Ui<Tern>,
	rows: NodeId,
	(label, name): (&str, &str),
	help: &str,
	placeholder: &str,
	(value, text): (&str, Text),
) -> NodeId {
	let mut row = form::stack(ui, rows, label);
	row.set_help(ui, Some(help));
	let prose = text == Text::Notes;
	let area = TextArea::<Tern>::default()
		.label(name)
		.placeholder(placeholder)
		.value(value)
		.spellcheck(prose)
		.submit_policy(SubmitPolicy::Never)
		.on_input(move |app, value| {
			if text == Text::Setup
				&& let Some(open) = &mut app.desktop.cloud_env.open
			{
				open.tried = true;
			}
			let value = value.to_owned();
			edit(app, |d| *text.of(d) = value);
		})
		.mount(ui, row.control);
	ui.add_class(area.root, "ce-area-frame");
	let node = area.input;
	ui.add_class(node, "pf-area");
	ui.add_class(node, "ce-area");
	ui.toggle_class(node, "mono", !prose);
	node
}

/// Rebuilds the variable rows from the draft, focusing row `focus`'s name.
fn render_rows(app: &mut Tern, focus: Option<usize>) {
	let Tern { ui, desktop: super::Desktop { cloud_env, .. }, .. } = app;
	let Some(open) = &mut cloud_env.open else {
		return;
	};
	let Some(editor) = &mut open.editor else {
		return;
	};
	ui.clear_children(editor.env);
	editor.rows.clear();
	for (i, (key, value)) in open.draft.rows.iter().enumerate() {
		let n = i + 1;
		let line = ui!(ui, editor.env => <div class="ce-env-row"/>).root;
		let name = TextField::<Tern>::default()
			.mono(true)
			.sm(true)
			.label(format!("Variable {n} name"))
			.placeholder("NAME")
			.value(key.clone())
			.on_input(move |app: &mut Tern, v: &str| {
				edit(app, |d| {
					if let Some(row) = d.rows.get_mut(i) {
						v.clone_into(&mut row.0);
					}
				});
			})
			.mount(ui, line);
		ui.add_class(name.root, "ce-key");
		let val = TextField::<Tern>::default()
			.mono(true)
			.sm(true)
			.label(format!("Variable {n} value"))
			.placeholder("value")
			.value(value.clone())
			.on_input(move |app: &mut Tern, v: &str| {
				edit(app, |d| {
					if let Some(row) = d.rows.get_mut(i) {
						v.clone_into(&mut row.1);
					}
				});
			})
			.mount(ui, line);
		ui.add_class(val.root, "ce-val");
		ui!(ui, line =>
			<button class="icon-btn ce-rm" aria-label={format!("Remove variable {n}")} title="Remove variable"
				on:click={move |app: &mut Tern, _| remove_row(app, i)}><i:x/></button>
		);
		editor.rows.push((name, val));
	}
	if let Some(&(name, _)) = focus.and_then(|i| editor.rows.get(i)) {
		name.focus(ui);
	}
	validate(app);
}

/// Adds an empty variable row and focuses its name.
fn add_row(app: &mut Tern) {
	let Some(open) = &mut app.desktop.cloud_env.open else {
		return;
	};
	open.draft.rows.push((String::new(), String::new()));
	let last = open.draft.rows.len() - 1;
	render_rows(app, Some(last));
}

/// Removes variable row `index`.
fn remove_row(app: &mut Tern, index: usize) {
	let Some(open) = &mut app.desktop.cloud_env.open else {
		return;
	};
	if index < open.draft.rows.len() {
		open.draft.rows.remove(index);
	}
	render_rows(app, None);
}

/// Edits the draft and revalidates.
fn edit(app: &mut Tern, f: impl FnOnce(&mut Draft)) {
	let Some(open) = &mut app.desktop.cloud_env.open else {
		return;
	};
	f(&mut open.draft);
	validate(app);
}

/// Marks what the draft gets wrong, shows why, updates the notes counter
/// and enables what can run.
fn validate(app: &mut Tern) {
	let Tern { ui, desktop: super::Desktop { cloud_env, .. }, .. } = app;
	let Some(open) = &mut cloud_env.open else {
		return;
	};
	let Some(editor) = &mut open.editor else {
		return;
	};
	let checked = open.draft.check();
	// An empty setup is how a new environment starts: say so once it was
	// typed in or a save was refused.
	let shown = checked
		.as_ref()
		.err()
		.filter(|p| open.tried || **p != Problem::Definition(DefinitionError::EmptySetup));
	editor
		.dir
		.set_invalid(ui, shown == Some(&Problem::Definition(DefinitionError::InvalidDir)));
	let bad_area = |ui: &mut Ui<Tern>, node: NodeId, bad: bool| {
		ui.toggle_class(node, "bad", bad);
		if bad {
			ui.set_attr(node, "aria-invalid", "true");
		} else {
			ui.remove_attr(node, "aria-invalid");
		}
	};
	bad_area(ui, editor.setup, shown == Some(&Problem::Definition(DefinitionError::EmptySetup)));
	bad_area(
		ui,
		editor.notes,
		matches!(shown, Some(Problem::Definition(DefinitionError::NotesTooLong(_)))),
	);
	let bad_row = match shown {
		Some(Problem::Rows(RowsError::Unnamed(i) | RowsError::Duplicate { index: i, .. })) => {
			Some(*i)
		},
		Some(Problem::Definition(DefinitionError::InvalidEnvKey(key))) => open
			.draft
			.rows
			.iter()
			.position(|(k, _)| k.trim() == key.as_str()),
		_ => None,
	};
	for (i, (name, _)) in editor.rows.iter().enumerate() {
		name.set_invalid(ui, bad_row == Some(i));
	}
	form::set_error_line(ui, open.nodes.error, shown.map(Problem::message).as_deref());
	let (count, over) = notes_count(&open.draft.notes);
	ui.set_text(editor.count, &count);
	ui.toggle_class(editor.count, "over", over);
	sync_buttons(ui, open, checked.as_ref().ok());
}

/// Enables Save (`valid`, the draft's definition when it is one, differs
/// from the saved one), Rebuild (a saved environment not building) and View
/// log (a saved environment) while nothing runs.
fn sync_buttons(ui: &mut Ui<Tern>, open: &Open, valid: Option<&Definition>) {
	let env = open.found.as_ref().and_then(|f| f.env.as_ref());
	let idle = open.busy.is_none();
	let changed =
		open.editor.is_some() && valid.is_some_and(|d| env.is_none_or(|e| e.definition != *d));
	if open.busy != Some(Busy::Saving) {
		open.handle.set_primary_enabled(ui, idle && changed);
	}
	let building = env.is_some_and(|e| e.status == EnvStatus::Building);
	enable(ui, open.nodes.rebuild, idle && env.is_some() && !building);
	enable(ui, open.nodes.view_log, idle && env.is_some());
	enable(ui, open.nodes.agent, idle && open.found.is_some());
	ui.toggle_class(open.nodes.rebuild, "busy", open.busy == Some(Busy::Rebuilding));
	ui.toggle_class(open.nodes.view_log, "busy", open.busy == Some(Busy::Reading));
}

/// Enables or disables a footer button.
fn enable(ui: &mut Ui<Tern>, button: NodeId, on: bool) {
	if on {
		ui.remove_attr(button, "disabled");
	} else {
		ui.set_attr(button, "disabled", true);
	}
	ui.toggle_class(button, "dis", !on);
}

/// Shows where the environment stands: provider, status chip, hints, the
/// last failure; then the buttons.
fn sync(app: &mut Tern) {
	let Tern { ui, desktop: super::Desktop { cloud_env, .. }, .. } = app;
	let Some(open) = &cloud_env.open else {
		return;
	};
	let n = open.nodes;
	ui.set_text(n.provider, open.choice.label());
	let loaded = open.found.is_some();
	let env = open.found.as_ref().and_then(|f| f.env.as_ref());
	let not_built = EnvStatus::NotBuilt;
	let status = env.map_or(&not_built, |e| &e.status);
	if loaded {
		let now = stencil_time::clock::now();
		let text = chip_text(status, env.and_then(|e| e.commit.as_deref()), now);
		ui.set_text(n.chip_lbl, &text);
		let title = match (status, env.map(|e| e.version)) {
			(EnvStatus::Ready { built_at }, Some(version)) => {
				format!("Version {version} · built {}", fmt::date(built_at.as_second()))
			},
			(_, Some(version)) => format!("Version {version} · {text}"),
			(_, None) => text,
		};
		ui.set_attr(n.chip, "title", title);
		for class in ["none", "building", "ready", "failed"] {
			ui.toggle_class(n.chip, class, class == tone(status));
		}
	}
	match status {
		EnvStatus::Failed { error } => {
			ui.set_text(n.failure, error);
			ui.remove_attr(n.failure, "hidden");
		},
		_ => ui.set_attr(n.failure, "hidden", true),
	}
	let show = |ui: &mut Ui<Tern>, node: NodeId, on: bool| {
		if on {
			ui.remove_attr(node, "hidden");
		} else {
			ui.set_attr(node, "hidden", true);
		}
	};
	show(
		ui,
		n.github,
		open.choice == Choice::Stencil && env.is_some_and(|e| e.source == EnvSource::None),
	);
	show(
		ui,
		n.stale,
		open.found.as_ref().is_some_and(|f| f.stale) && matches!(status, EnvStatus::Ready { .. }),
	);
	show(ui, n.empty, loaded && env.is_none());
	let agent = match status {
		EnvStatus::NotBuilt if loaded => Some((
			"Set up with agent",
			"omp works out this project's setup on a fresh machine while you watch; its draft opens \
			 here",
		)),
		EnvStatus::Failed { .. } => Some((
			"Fix with agent",
			"omp fixes setup on a fresh machine from the failed build's log; its draft opens here",
		)),
		_ => None,
	};
	show(ui, n.agent, agent.is_some());
	if let Some((label, title)) = agent {
		ui.set_text(n.agent_lbl, label);
		ui.set_attr(n.agent, "aria-label", label);
		ui.set_attr(n.agent, "title", title);
	}
	let valid = open.editor.as_ref().and_then(|_| open.draft.check().ok());
	sync_buttons(ui, open, valid.as_ref());
}

/// Save (the primary action): stores the draft as a new version and starts
/// its build. A draft that cannot be saved shakes the card and says why.
fn save(app: &mut Tern) {
	let Some(open) = &mut app.desktop.cloud_env.open else {
		return;
	};
	if open.busy.is_some() || open.editor.is_none() {
		return;
	}
	let Ok(definition) = open.draft.check() else {
		open.tried = true;
		open.handle.shake(&mut app.ui);
		validate(app);
		return;
	};
	let env = open.found.as_ref().and_then(|f| f.env.as_ref());
	if env.is_some_and(|e| e.definition == definition) {
		return;
	}
	if open.requests.send(Req::Save(definition)).is_err() {
		return;
	}
	open.busy = Some(Busy::Saving);
	let handle = open.handle;
	handle.set_error(&mut app.ui, None);
	handle.set_busy(&mut app.ui, true);
	sync(app);
}

/// Set up / Fix with agent: closes the sheet and has omp draft its
/// checkout's environment on a fresh machine (fixing the failed build's
/// setup when the last build failed).
fn agent(app: &mut Tern) {
	let Some(open) = &app.desktop.cloud_env.open else {
		return;
	};
	if open.busy.is_some() {
		return;
	}
	let fix = open
		.found
		.as_ref()
		.and_then(|f| f.env.as_ref())
		.is_some_and(|e| matches!(e.status, EnvStatus::Failed { .. }));
	let root = open.root.clone();
	close(app);
	super::cloud::discover(app, root, fix);
}

/// Rebuild: builds the saved version again.
fn rebuild(app: &mut Tern) {
	request(app, Req::Rebuild, Busy::Rebuilding);
}

/// View log: reads the last build's log, shown once it lands.
fn read_log(app: &mut Tern) {
	request(app, Req::Log, Busy::Reading);
}

/// Sends `req` unless something already runs or nothing is saved.
fn request(app: &mut Tern, req: Req, busy: Busy) {
	let Some(open) = &mut app.desktop.cloud_env.open else {
		return;
	};
	let saved = open.found.as_ref().is_some_and(|f| f.env.is_some());
	if open.busy.is_some() || !saved || open.requests.send(req).is_err() {
		return;
	}
	open.busy = Some(busy);
	open.handle.set_error(&mut app.ui, None);
	sync(app);
}

/// Shows the build log, read-only, in a dialog over the sheet.
fn show_log(app: &mut Tern, text: String) {
	let Some(open) = &mut app.desktop.cloud_env.open else {
		return;
	};
	if let Some(log) = open.log.take() {
		log.close(&mut app.ui);
	}
	let subtitle = open.project.as_ref().map_or_default(ToString::to_string);
	let panel = app.regions.panel;
	let handle = Dialog::<Tern>::new("Build log")
		.subtitle(subtitle)
		.icon(Icon::List)
		.size(DialogSize::Lg)
		.cancel("Close")
		.on_close(|app: &mut Tern| {
			if let Some(open) = &mut app.desktop.cloud_env.open {
				open.log = None;
			}
		})
		.open(&mut app.ui, panel);
	let ui = &mut app.ui;
	ui.add_class(handle.card, "ce-logd");
	let pre = ui!(ui, handle.body =>
		<pre class="ce-log mono" role="log" tabindex="0" aria-label="Build log">{text}</pre>
	)
	.root;
	ui.focus(pre);
	if let Some(open) = &mut app.desktop.cloud_env.open {
		open.log = Some(handle);
	}
}

/// The sheet was dismissed (Esc, Close, ×): its worker ends once it
/// finishes what it runs; a running build carries on.
fn closed(app: &mut Tern) {
	if let Some(open) = app.desktop.cloud_env.open.take() {
		forget(app, open);
	}
}

/// Closes the sheet.
fn close(app: &mut Tern) {
	if let Some(open) = app.desktop.cloud_env.open.take() {
		open.handle.close(&mut app.ui);
		forget(app, open);
	}
}

/// Stops an open sheet's timer and closes its log.
fn forget(app: &mut Tern, open: Open) {
	if let Some(timer) = open.timer {
		app.ui.cancel_timer(timer);
	}
	if let Some(log) = open.log {
		log.close(&mut app.ui);
	}
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;

	use jiff::{SignedDuration, Timestamp};

	use super::{
		Draft, NOTES_MAX, Problem, RowsError, chip_text, map_to_rows, notes_count, rows_to_map,
	};
	use crate::cloud::{
		environment::{Definition, DefinitionError, Size},
		environments::EnvStatus,
	};

	fn rows(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
		pairs
			.iter()
			.map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
			.collect()
	}

	#[test]
	fn the_chip_says_where_the_build_stands() {
		let now = Timestamp::from_second(1_800_000_000).unwrap();
		let ago = |secs: i64| now - SignedDuration::from_secs(secs);
		let commit = Some("1a2b3c4d5e6f7a8b9c0d");
		assert_eq!(chip_text(&EnvStatus::NotBuilt, None, now), "Not built");
		assert_eq!(chip_text(&EnvStatus::Building, commit, now), "Building…");
		assert_eq!(
			chip_text(&EnvStatus::Failed { error: String::from("exit 1") }, commit, now),
			"Failed"
		);
		let ready = |secs| EnvStatus::Ready { built_at: ago(secs) };
		assert_eq!(chip_text(&ready(3 * 3600 + 5), commit, now), "Ready · 1a2b3c4 · 3h ago");
		assert_eq!(chip_text(&ready(20), commit, now), "Ready · 1a2b3c4 · just now");
		assert_eq!(chip_text(&ready(2 * 86_400), None, now), "Ready · 2d ago");
		// A short commit stays whole; a build stamped after now is just now.
		assert_eq!(chip_text(&ready(-30), Some("abc"), now), "Ready · abc · just now");
	}

	#[test]
	fn rows_and_maps_round_trip_sorted() {
		let env: BTreeMap<String, String> =
			[("PORT", "3000"), ("NODE_ENV", "development"), ("EMPTY", "")]
				.into_iter()
				.map(|(k, v)| (k.to_owned(), v.to_owned()))
				.collect();
		let back = map_to_rows(&env);
		assert_eq!(back, rows(&[("EMPTY", ""), ("NODE_ENV", "development"), ("PORT", "3000")]));
		assert_eq!(rows_to_map(&back), Ok(env));
	}

	#[test]
	fn rows_skip_blanks_trim_names_and_refuse_ambiguity() {
		assert_eq!(
			rows_to_map(&rows(&[(" PORT ", "1"), ("", ""), ("FLAG", "")])),
			Ok([("FLAG", ""), ("PORT", "1")]
				.into_iter()
				.map(|(k, v)| (k.to_owned(), v.to_owned()))
				.collect())
		);
		assert_eq!(rows_to_map(&rows(&[("A", "1"), (" ", "x")])), Err(RowsError::Unnamed(1)));
		assert_eq!(
			rows_to_map(&rows(&[("A", "1"), ("B", "2"), ("A ", "3")])),
			Err(RowsError::Duplicate { index: 2, key: String::from("A") })
		);
	}

	#[test]
	fn the_notes_counter_counts_utf8_bytes_to_16_kib() {
		assert_eq!(notes_count(""), (String::from("0 / 16,384 bytes"), false));
		let full = "a".repeat(NOTES_MAX);
		assert_eq!(notes_count(&full), (String::from("16,384 / 16,384 bytes"), false));
		// 8,192 two-byte characters fill it exactly; one more byte is over.
		let accents = "é".repeat(NOTES_MAX / 2);
		assert_eq!(accents.chars().count(), 8_192);
		assert_eq!(notes_count(&accents), (String::from("16,384 / 16,384 bytes"), false));
		let over = format!("{}é", "a".repeat(NOTES_MAX - 1));
		assert_eq!(notes_count(&over), (String::from("16,385 / 16,384 bytes"), true));
		// The counter and validation agree at the boundary.
		let draft = |notes: &str| Draft {
			dir: String::from("~/app"),
			size: Size::Default,
			setup: String::from("true"),
			notes: notes.to_owned(),
			..Draft::default()
		};
		assert!(draft(&accents).check().is_ok());
		assert_eq!(
			draft(&over).check(),
			Err(Problem::Definition(DefinitionError::NotesTooLong(NOTES_MAX + 1)))
		);
	}

	#[test]
	fn drafts_round_trip_definitions() {
		let definition = Definition {
			dir:         String::from("/srv/app"),
			size:        Size::Large,
			setup:       String::from("npm ci"),
			maintenance: String::from("npm install"),
			start:       String::from("npm run dev"),
			env:         [(String::from("PORT"), String::from("3000"))].into(),
			notes:       String::from("Use pnpm."),
		};
		assert_eq!(Draft::of(&definition).check(), Ok(definition));
		let draft =
			Draft { dir: String::from("relative"), setup: String::from("make"), ..Draft::default() };
		assert_eq!(draft.check(), Err(Problem::Definition(DefinitionError::InvalidDir)));
		// Variables are rows until they make a map.
		let draft = Draft { rows: rows(&[("", "orphan")]), ..draft };
		assert_eq!(draft.check(), Err(Problem::Rows(RowsError::Unnamed(0))));
	}
}
