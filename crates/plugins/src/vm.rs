//! One plugin's Luau VM for one context: sandboxed (`Lua::sandbox`),
//! memory-limited, interrupted at a per-call deadline, with a `require`
//! confined to the plugin directory and the shared `tern` API installed.
//!
//! Every entry into Lua goes through [`Vm::call`], which sets the call's
//! budget; a call that runs past it errors with `tern: <hook> exceeded <n>
//! ms`, and its hook stays disabled until the VM is dropped. Timer, process
//! and fetch callbacks never run on other threads: they surface through
//! [`Vm::ready`] and the owner runs each under [`Vm::call`].

use std::{
	cell::{Cell, RefCell},
	collections::{HashMap, HashSet},
	fmt,
	path::{self, Component, Path, PathBuf},
	rc::{Rc, Weak},
	sync::Arc,
	time::{Duration, Instant},
};

use mlua::{
	Function, Lua, MultiValue, Table, Value, VmState,
	luau::{NavigateError, Require},
};
use parking_lot::Mutex;

use crate::{
	api::{self, Finished, timer::Timer},
	manifest::Package,
};

/// Wakes a VM's owner when a timer, process or fetch callback may be ready
/// (called from any thread).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Most memory one VM may allocate.
const MEMORY_LIMIT: usize = 256 << 20;

/// Which half of a plugin a VM runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
	/// The host half: blocks, lenses and pane hooks, on a worker thread.
	Host,
	/// The window half: commands, keys, routes, chrome and window hooks, on
	/// the UI thread.
	Window,
}

impl Context {
	/// `"host"` or `"window"` (`tern.context`).
	#[must_use]
	pub const fn name(self) -> &'static str {
		match self {
			Self::Host => "host",
			Self::Window => "window",
		}
	}

	/// The budget of an ordinary call: 2 s on a host worker (it only stalls
	/// itself), 50 ms on the UI thread.
	#[must_use]
	pub const fn budget(self) -> Duration {
		match self {
			Self::Host => Duration::from_secs(2),
			Self::Window => Duration::from_millis(50),
		}
	}
}

/// What a VM is created for.
pub struct Setup<'a> {
	/// The context it runs.
	pub context: Context,
	/// The plugin.
	pub package: &'a Package,
	/// The plugin's data directory (`TERN_PLUGIN_DATA`), created when missing.
	pub data:    PathBuf,
	/// Called when a timer, process or fetch callback may be ready.
	pub wake:    Wake,
}

/// A failed or refused call into Lua.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
	/// The hook that was called.
	pub hook:     String,
	/// The error, possibly with a traceback after the first line.
	pub message:  String,
	/// Whether the call ran past its budget (the hook is now disabled).
	pub tripped:  bool,
	/// Whether the hook was disabled by an earlier trip and didn't run.
	pub disabled: bool,
}

impl Failure {
	/// The first line of the message.
	#[must_use]
	pub fn first_line(&self) -> &str {
		self
			.message
			.lines()
			.find(|l| !l.trim().is_empty())
			.unwrap_or("")
			.trim()
	}

	/// The toast for the failure: `("Plugin <name>: <hook> failed", first
	/// line)`.
	#[must_use]
	pub fn toast(&self, plugin_name: &str) -> (String, String) {
		(format!("Plugin {plugin_name}: {} failed", self.hook), self.first_line().to_owned())
	}
}

impl fmt::Display for Failure {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}: {}", self.hook, self.first_line())
	}
}

/// A callback whose time came: `hook` is `"timer"`, `"process"` or
/// `"fetch"`; call `func` with `args` (window owners append a fresh `cx`).
#[derive(Debug)]
pub struct Ready {
	/// `"timer"`, `"process"` or `"fetch"`.
	pub hook: &'static str,
	/// The plugin's callback.
	pub func: Function,
	/// Its arguments.
	pub args: Vec<Value>,
}

/// One plugin's Luau VM for one context: sandboxed, memory-limited, with
/// the shared `tern` API installed.
pub struct Vm {
	/// The `tern` table.
	api:   Table,
	/// State shared with the API's callbacks.
	state: Rc<State>,
	/// Whether native code generation is active.
	jit:   bool,
	/// The VM (dropped last).
	lua:   Lua,
}

/// The budget of the innermost running call.
#[derive(Clone, Debug)]
struct Frame {
	/// The hook whose deadline applies.
	hook:     String,
	/// Its budget in ms.
	ms:       u128,
	/// When it runs out.
	deadline: Instant,
	/// Whether this frame set the deadline (else it kept an outer one).
	owner:    bool,
}

/// What the VM and the `tern` API's callbacks share.
pub(crate) struct State {
	/// The context the VM runs.
	pub(crate) context:   Context,
	/// The plugin id.
	pub(crate) id:        String,
	/// The plugin name.
	pub(crate) name:      String,
	/// The package directory (absolute).
	pub(crate) dir:       PathBuf,
	/// The data directory.
	pub(crate) data:      PathBuf,
	/// Wakes the owner.
	pub(crate) wake:      Wake,
	/// Whether native code generation is active.
	pub(crate) jit:       bool,
	/// Budgets of the running calls, innermost last.
	frames:               RefCell<Vec<Frame>>,
	/// Whether the innermost owning call ran out (every interrupt errors
	/// until it returns).
	tripped:              Cell<bool>,
	/// Hooks that ran out of budget.
	disabled:             RefCell<HashSet<String>>,
	/// Next timer or callback id.
	next_id:              Cell<u64>,
	/// Pending timers.
	pub(crate) timers:    RefCell<Vec<Timer>>,
	/// Callbacks of running processes and requests, by id.
	pub(crate) callbacks: RefCell<HashMap<u64, Function>>,
	/// Processes and requests that ended on their threads.
	pub(crate) finished:  Arc<Mutex<Vec<Finished>>>,
	/// `kv.json` as this VM last read or wrote it.
	pub(crate) kv:        RefCell<crate::api::kv::Cache>,
}

impl State {
	/// A fresh timer or callback id.
	pub(crate) fn id(&self) -> u64 {
		let id = self.next_id.get() + 1;
		self.next_id.set(id);
		id
	}

	/// `path` resolved against the plugin directory.
	pub(crate) fn resolve(&self, path: &str) -> PathBuf {
		self.dir.join(path)
	}

	/// The interrupt: errors once the innermost deadline passed.
	fn interrupt(&self) -> mlua::Result<VmState> {
		let frames = self.frames.borrow();
		let Some(top) = frames.last() else {
			return Ok(VmState::Continue);
		};
		if self.tripped.get() || Instant::now() >= top.deadline {
			self.tripped.set(true);
			return Err(mlua::Error::runtime(format!("tern: {} exceeded {} ms", top.hook, top.ms)));
		}
		Ok(VmState::Continue)
	}
}

impl Vm {
	/// A VM for `setup`, set up up to (not including) running an entry.
	///
	/// # Errors
	/// When the VM cannot be set up.
	pub fn new(setup: Setup<'_>) -> Result<Self, String> {
		let lua_error = |e: mlua::Error| e.to_string();
		let dir = path::absolute(&setup.package.dir).map_err(|e| e.to_string())?;
		if let Err(error) = std::fs::create_dir_all(&setup.data) {
			tracing::warn!(plugin = setup.package.id(), %error, "cannot create the plugin data directory");
		}
		let jit = codegen();
		let state = Rc::new(State {
			context: setup.context,
			id: setup.package.id().to_owned(),
			name: setup.package.manifest.name.clone(),
			dir: dir.clone(),
			data: setup.data,
			wake: setup.wake,
			jit,
			frames: RefCell::default(),
			tripped: Cell::new(false),
			disabled: RefCell::default(),
			next_id: Cell::new(0),
			timers: RefCell::default(),
			callbacks: RefCell::default(),
			finished: Arc::default(),
			kv: RefCell::default(),
		});

		let lua = Lua::new();
		lua.sandbox(true).map_err(lua_error)?;
		lua.set_memory_limit(MEMORY_LIMIT).map_err(lua_error)?;
		let weak: Weak<State> = Rc::downgrade(&state);
		lua.set_interrupt(move |_| {
			weak
				.upgrade()
				.map_or(Ok(VmState::Continue), |s| s.interrupt())
		});
		let api = api::install(&lua, &state).map_err(lua_error)?;
		let require = confined_require(&lua, &dir, &api).map_err(lua_error)?;
		let globals = lua.globals();
		let info: Function = api
			.get::<Table>("log")
			.and_then(|log| log.get("info"))
			.map_err(lua_error)?;
		globals.set("tern", &api).map_err(lua_error)?;
		globals.set("require", require).map_err(lua_error)?;
		globals.set("print", info).map_err(lua_error)?;
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		lua.enable_jit(true);
		Ok(Self { api, state, jit, lua })
	}

	/// The VM.
	#[must_use]
	pub const fn lua(&self) -> &Lua {
		&self.lua
	}

	/// The `tern` table: contexts add `block`, `lens`, `on`, `command`, …
	/// before [`Vm::run`].
	#[must_use]
	pub fn api(&self) -> Table {
		self.api.clone()
	}

	/// The plugin id.
	#[must_use]
	pub fn id(&self) -> &str {
		&self.state.id
	}

	/// The plugin name.
	#[must_use]
	pub fn name(&self) -> &str {
		&self.state.name
	}

	/// The context the VM runs.
	#[must_use]
	pub fn context(&self) -> Context {
		self.state.context
	}

	/// Whether native code generation is active for this VM.
	#[must_use]
	pub const fn jit(&self) -> bool {
		self.jit
	}

	/// Loads and runs `entry` (chunk name `@<absolute path>`) under the
	/// context's budget, as hook `load`.
	///
	/// # Errors
	/// When the file cannot be read or the chunk fails.
	pub fn run(&self, entry: &Path) -> Result<(), String> {
		let path = path::absolute(entry).map_err(|e| e.to_string())?;
		let source =
			std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
		let name = format!("@{}", path.display());
		self
			.call("load", self.state.context.budget(), |lua| lua.load(source).set_name(name).exec())
			.map_err(|f| f.message)
	}

	/// Runs `f` under `budget`. Nested calls keep the outer (earlier)
	/// deadline. A disabled hook returns `Err(Failure { disabled: true, ..
	/// })` without running. A tripped budget errors with `"tern: <hook>
	/// exceeded <n> ms"` and disables `hook` until the VM is dropped.
	///
	/// # Errors
	/// When `f` fails, runs out of time, or `hook` is disabled.
	pub fn call<R>(
		&self,
		hook: &str,
		budget: Duration,
		f: impl FnOnce(&Lua) -> mlua::Result<R>,
	) -> Result<R, Failure> {
		if self.state.disabled.borrow().contains(hook) {
			return Err(Failure {
				hook:     hook.to_owned(),
				message:  format!("tern: {hook} is disabled after exceeding its budget"),
				tripped:  false,
				disabled: true,
			});
		}
		let deadline = Instant::now() + budget;
		let owner = {
			let mut frames = self.state.frames.borrow_mut();
			let frame = match frames.last() {
				Some(outer) if outer.deadline <= deadline => Frame { owner: false, ..outer.clone() },
				_ => Frame { hook: hook.to_owned(), ms: budget.as_millis(), deadline, owner: true },
			};
			let owner = frame.owner;
			frames.push(frame);
			owner
		};
		let result = f(&self.lua);
		self.state.frames.borrow_mut().pop();
		let tripped = owner && self.state.tripped.replace(false);
		if tripped {
			self.state.disabled.borrow_mut().insert(hook.to_owned());
			tracing::warn!(
				plugin = self.state.id,
				hook,
				"plugin hook exceeded its budget; disabled until reload"
			);
		}
		result.map_err(|error| Failure {
			hook: hook.to_owned(),
			message: message(&error),
			tripped,
			disabled: false,
		})
	}

	/// Due timers and ended processes and requests, oldest first; the owner
	/// calls each under [`Vm::call`].
	#[must_use]
	pub fn ready(&self) -> Vec<Ready> {
		let now = Instant::now();
		let mut ready: Vec<(Instant, Ready)> = api::timer::due(&self.state, now);
		ready.extend(api::finished(&self.lua, &self.state));
		ready.sort_by_key(|(at, _)| *at);
		ready.into_iter().map(|(_, r)| r).collect()
	}

	/// When the earliest pending timer is due.
	#[must_use]
	pub fn next_deadline(&self) -> Option<Instant> {
		self.state.timers.borrow().iter().map(|t| t.due).min()
	}
}

impl Drop for Vm {
	fn drop(&mut self) {
		// Release callbacks while the VM is still open.
		self.state.timers.borrow_mut().clear();
		self.state.callbacks.borrow_mut().clear();
	}
}

/// The error text of `error`: the innermost cause first, its traceback
/// after.
fn message(error: &mlua::Error) -> String {
	match error {
		mlua::Error::CallbackError { traceback, cause } => format!("{}\n{traceback}", message(cause)),
		mlua::Error::WithContext { context, cause } => format!("{context}: {}", message(cause)),
		other => other.to_string(),
	}
}

/// Whether Luau generates native code here: the target allows executable
/// memory and the CPU is one Luau's code generator supports.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn codegen() -> bool {
	// SAFETY: a pure query of the host CPU; it touches no Lua state.
	unsafe { mlua::ffi::luau_codegen_supported() != 0 }
}

/// iOS forbids executable memory: the interpreter runs.
#[cfg(target_os = "ios")]
const fn codegen() -> bool {
	false
}

/// `require`: `"tern"` returns the API table; other names go to Luau's
/// require-by-string, confined to the plugin directory.
fn confined_require(lua: &Lua, dir: &Path, api: &Table) -> mlua::Result<Function> {
	let inner = lua.create_require_function(PluginRequire::new(dir.to_path_buf()))?;
	let api = api.clone();
	lua.create_function(move |_, (name, rest): (Value, MultiValue)| {
		if let Value::String(s) = &name
			&& s.as_bytes() == b"tern"
		{
			return Ok(MultiValue::from_vec(vec![Value::Table(api.clone())]));
		}
		let mut args = rest;
		args.push_front(name);
		inner.call::<MultiValue>(args)
	})
}

/// Luau require-by-string navigation that never leaves the plugin
/// directory (no `.luaurc` aliases).
#[derive(Debug)]
struct PluginRequire {
	/// The plugin directory (absolute, normalized).
	root:     PathBuf,
	/// The current module path, without extension.
	module:   PathBuf,
	/// The file the module path resolves to, if any.
	resolved: Option<PathBuf>,
}

impl PluginRequire {
	/// Luau source extensions, in lookup order.
	const EXTENSIONS: [&str; 2] = ["luau", "lua"];

	fn new(root: PathBuf) -> Self {
		let root = normalize(&root);
		Self { module: root.clone(), root, resolved: None }
	}

	/// The file module path `path` names: `path.luau`, `path.lua` or
	/// `path/init.luau|lua`; `Ok(None)` for a plain directory.
	fn resolve(path: &Path) -> Result<Option<PathBuf>, NavigateError> {
		let mut found = None;
		let mut candidates: Vec<PathBuf> = Self::EXTENSIONS
			.iter()
			.map(|ext| {
				let mut file = path.as_os_str().to_owned();
				file.push(".");
				file.push(ext);
				PathBuf::from(file)
			})
			.collect();
		if path.is_dir() {
			candidates.extend(
				Self::EXTENSIONS
					.iter()
					.map(|ext| path.join(format!("init.{ext}"))),
			);
		}
		for candidate in candidates {
			if candidate.is_file() && found.replace(candidate).is_some() {
				return Err(NavigateError::Ambiguous);
			}
		}
		match found {
			Some(file) => Ok(Some(file)),
			None if path.is_dir() => Ok(None),
			None => Err(NavigateError::NotFound),
		}
	}

	/// Points at module `module` when it lies inside the plugin directory.
	fn go(&mut self, module: PathBuf) -> Result<(), NavigateError> {
		if !module.starts_with(&self.root) {
			return Err(NavigateError::NotFound);
		}
		self.resolved = Self::resolve(&module)?;
		self.module = module;
		Ok(())
	}
}

impl Require for PluginRequire {
	fn is_require_allowed(&self, chunk_name: &str) -> bool {
		chunk_name.starts_with('@')
	}

	fn reset(&mut self, chunk_name: &str) -> Result<(), NavigateError> {
		let name = chunk_name
			.strip_prefix('@')
			.ok_or(NavigateError::NotFound)?;
		let name = match name.rsplit_once(':') {
			Some((path, line)) if line.parse::<u32>().is_ok() => path,
			_ => name,
		};
		let file = normalize(Path::new(name));
		if !file.starts_with(&self.root) || !file.is_file() {
			return Err(NavigateError::NotFound);
		}
		let module = if file.file_stem().is_some_and(|s| s == "init") {
			file
				.parent()
				.map(Path::to_path_buf)
				.ok_or(NavigateError::NotFound)?
		} else {
			file.with_extension("")
		};
		self.module = module;
		self.resolved = Some(file);
		Ok(())
	}

	fn jump_to_alias(&mut self, _path: &str) -> Result<(), NavigateError> {
		Err(NavigateError::NotFound)
	}

	fn to_parent(&mut self) -> Result<(), NavigateError> {
		let parent = self
			.module
			.parent()
			.ok_or(NavigateError::NotFound)?
			.to_path_buf();
		self.go(parent)
	}

	fn to_child(&mut self, name: &str) -> Result<(), NavigateError> {
		if Path::new(name).components().count() != 1
			|| !matches!(Path::new(name).components().next(), Some(Component::Normal(_)))
		{
			return Err(NavigateError::NotFound);
		}
		let child = self.module.join(name);
		self.go(child)
	}

	fn has_module(&self) -> bool {
		self.resolved.as_deref().is_some_and(Path::is_file)
	}

	fn cache_key(&self) -> String {
		self
			.resolved
			.as_deref()
			.unwrap_or(&self.module)
			.display()
			.to_string()
	}

	fn has_config(&self) -> bool {
		false
	}

	fn config(&self) -> std::io::Result<Vec<u8>> {
		Err(std::io::Error::from(std::io::ErrorKind::NotFound))
	}

	fn loader(&self, lua: &Lua) -> mlua::Result<Function> {
		let file = self
			.resolved
			.as_deref()
			.ok_or_else(|| mlua::Error::runtime("no module"))?;
		let source = std::fs::read(file).map_err(mlua::Error::external)?;
		lua.load(source)
			.set_name(format!("@{}", file.display()))
			.into_function()
	}
}

/// `path` with `.` and `..` resolved lexically.
fn normalize(path: &Path) -> PathBuf {
	let mut out = PathBuf::new();
	for component in path.components() {
		match component {
			Component::CurDir => {},
			Component::ParentDir => {
				out.pop();
			},
			other => out.push(other),
		}
	}
	out
}

#[cfg(test)]
mod tests;
