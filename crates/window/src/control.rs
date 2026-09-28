//! The control protocol's transport and vocabulary, shared by a headless
//! `serve` and a live window (`--control`).
//!
//! An [`Endpoint`] is a Unix-domain socket (also on Windows, which has
//! `AF_UNIX` since Windows 10 1803) or a loopback TCP port. Clients send one
//! command per line and get one JSON line back per command, in order:
//! `{"ok":true,…}` (an object result's fields merged in, any other result
//! as `value`) or `{"ok":false,"error":"…"}`. Several clients may connect;
//! their commands run one at a time.
//!
//! Commands are scenario lines ([`crate::scenario`]) or [`Control`]
//! inspection commands. `a11y` is both: bare, the accessibility tree
//! ([`Control::A11y`]); with arguments, the scenario's assistive-technology
//! action.

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use std::os::windows::net::{UnixListener, UnixStream};
use std::{
	collections::HashMap,
	fmt, fs,
	io::{self, BufRead, BufReader, Read, Write},
	net::{Shutdown, TcpListener, TcpStream},
	path::{Path, PathBuf},
	str::FromStr,
	sync::mpsc,
	thread,
};

use serde_json::{Map, Value, json};
use stencil_ui::a11y::accesskit::{Action, AriaCurrent, Live, Node, NodeId, Role, Toggled};

use crate::scenario;

/// Where a control channel listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
	/// A Unix-domain socket file.
	Unix(PathBuf),
	/// `127.0.0.1:<port>` (0: any free port).
	Tcp(u16),
}

/// A port number is a TCP port; anything else a socket path.
impl FromStr for Endpoint {
	type Err = std::convert::Infallible;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		Ok(s
			.parse()
			.map_or_else(|_| Self::Unix(PathBuf::from(s)), Self::Tcp))
	}
}

impl fmt::Display for Endpoint {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Unix(path) => write!(f, "{}", path.display()),
			Self::Tcp(port) => write!(f, "127.0.0.1:{port}"),
		}
	}
}

impl Endpoint {
	/// The default socket `<name>.sock`: in `/tmp` on Unix (a fixed path the
	/// `just` recipes share), the user's temp directory on Windows.
	pub fn socket(name: &str) -> Self {
		#[cfg(unix)]
		let dir = PathBuf::from("/tmp");
		#[cfg(windows)]
		let dir = std::env::temp_dir();
		Self::Unix(dir.join(format!("{name}.sock")))
	}
}

/// A connection on either transport.
enum Conn {
	/// Unix-domain socket.
	Unix(UnixStream),
	/// Loopback TCP.
	Tcp(TcpStream),
}

impl Conn {
	/// A second handle on the same connection.
	fn try_clone(&self) -> io::Result<Self> {
		Ok(match self {
			Self::Unix(s) => Self::Unix(s.try_clone()?),
			Self::Tcp(s) => Self::Tcp(s.try_clone()?),
		})
	}

	/// Closes the writing half.
	fn shutdown_write(&self) -> io::Result<()> {
		match self {
			Self::Unix(s) => s.shutdown(Shutdown::Write),
			Self::Tcp(s) => s.shutdown(Shutdown::Write),
		}
	}
}

impl Read for Conn {
	fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
		match self {
			Self::Unix(s) => s.read(buf),
			Self::Tcp(s) => s.read(buf),
		}
	}
}

impl Write for Conn {
	fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
		match self {
			Self::Unix(s) => s.write(buf),
			Self::Tcp(s) => s.write(buf),
		}
	}

	fn flush(&mut self) -> io::Result<()> {
		match self {
			Self::Unix(s) => s.flush(),
			Self::Tcp(s) => s.flush(),
		}
	}
}

/// A bound control endpoint.
pub struct Listener {
	/// The socket.
	inner:        Inner,
	/// Where it listens (the TCP port resolved).
	pub endpoint: Endpoint,
}

/// A listening socket on either transport.
enum Inner {
	/// Unix-domain socket.
	Unix(UnixListener),
	/// Loopback TCP.
	Tcp(TcpListener),
}

/// Why a control endpoint could not be bound.
#[derive(Debug, thiserror::Error)]
pub enum BindError {
	/// Something other than a socket occupies the path.
	#[error("{} exists and is not a socket", .0.display())]
	Occupied(PathBuf),
	/// Binding or cleaning up failed.
	#[error("{endpoint}: {source}")]
	Io {
		/// The endpoint.
		endpoint: Endpoint,
		/// The I/O error.
		source:   io::Error,
	},
}

impl Listener {
	/// Binds `endpoint`, replacing a stale socket file but never an
	/// unrelated file.
	///
	/// # Errors
	/// The path is taken by a non-socket, or binding failed.
	pub fn bind(endpoint: &Endpoint) -> Result<Self, BindError> {
		let io_err = |source| BindError::Io { endpoint: endpoint.clone(), source };
		match endpoint {
			Endpoint::Unix(path) => {
				if let Ok(meta) = fs::symlink_metadata(path) {
					if !is_socket(&meta) {
						return Err(BindError::Occupied(path.clone()));
					}
					fs::remove_file(path).map_err(io_err)?;
				}
				let listener = UnixListener::bind(path).map_err(io_err)?;
				Ok(Self { inner: Inner::Unix(listener), endpoint: endpoint.clone() })
			},
			Endpoint::Tcp(port) => {
				let listener = TcpListener::bind(("127.0.0.1", *port)).map_err(io_err)?;
				let port = listener.local_addr().map_err(io_err)?.port();
				Ok(Self { inner: Inner::Tcp(listener), endpoint: Endpoint::Tcp(port) })
			},
		}
	}

	/// Announces the endpoint: `{"control":{"host":…,"port":…}}` on stdout
	/// for TCP (scripts read the resolved port), a note on stderr for a
	/// socket.
	pub fn announce(&self, name: &str) {
		match &self.endpoint {
			Endpoint::Tcp(port) => {
				println!("{}", json!({ "control": { "host": "127.0.0.1", "port": port } }));
			},
			Endpoint::Unix(path) => eprintln!("{name}: control on {}", path.display()),
		}
	}

	/// Accepts clients on a background thread, forwarding each line as a
	/// [`Request`] and calling `wake` after each; a client's next line is
	/// read only after its reply went out.
	pub fn spawn(self, wake: impl Fn() + Send + Sync + 'static) -> mpsc::Receiver<Request> {
		let (tx, rx) = mpsc::channel();
		let wake = std::sync::Arc::new(wake);
		thread::spawn(move || {
			let next = || -> Option<io::Result<Conn>> {
				Some(match &self.inner {
					Inner::Unix(l) => l.accept().map(|(s, _)| Conn::Unix(s)),
					Inner::Tcp(l) => l.accept().map(|(s, _)| Conn::Tcp(s)),
				})
			};
			while let Some(conn) = next() {
				match conn {
					Ok(conn) => {
						let (tx, wake) = (tx.clone(), std::sync::Arc::clone(&wake));
						thread::spawn(move || client(conn, &tx, &*wake));
					},
					Err(err) => eprintln!("control: accept failed: {err}"),
				}
			}
		});
		rx
	}

	/// Removes the socket file (TCP: nothing to clean up).
	///
	/// # Errors
	/// The file could not be removed.
	pub fn remove(endpoint: &Endpoint) -> io::Result<()> {
		match endpoint {
			Endpoint::Unix(path) => fs::remove_file(path),
			Endpoint::Tcp(_) => Ok(()),
		}
	}
}

/// Whether `meta` (not following links) is a Unix-domain socket file.
#[cfg(unix)]
fn is_socket(meta: &fs::Metadata) -> bool {
	use std::os::unix::fs::FileTypeExt;
	meta.file_type().is_socket()
}

/// Whether `meta` (not following links) is a Unix-domain socket file.
/// Windows stores those as reparse points (tag `IO_REPARSE_TAG_AF_UNIX`);
/// std exposes only the attribute, so any reparse point that is not a
/// symbolic link counts.
#[cfg(windows)]
fn is_socket(meta: &fs::Metadata) -> bool {
	use std::os::windows::fs::MetadataExt;
	/// `FILE_ATTRIBUTE_REPARSE_POINT`.
	const REPARSE_POINT: u32 = 0x400;
	meta.file_attributes() & REPARSE_POINT != 0 && !meta.file_type().is_symlink()
}

/// One command line from a client and where its reply goes.
pub struct Request {
	/// The command line (trimmed, non-empty).
	pub line:  String,
	/// The client's reply channel (one [`reply`] line).
	pub reply: mpsc::Sender<String>,
}

/// Forwards one client's lines, writing each reply before reading on.
fn client(conn: Conn, tx: &mpsc::Sender<Request>, wake: &(dyn Fn() + Send + Sync)) {
	let Ok(read) = conn.try_clone() else {
		return;
	};
	let mut write = conn;
	for line in BufReader::new(read).lines() {
		let Ok(line) = line else {
			break;
		};
		let line = line.trim();
		if line.is_empty() {
			continue;
		}
		let (reply, answer) = mpsc::channel();
		if tx.send(Request { line: line.to_owned(), reply }).is_err() {
			break;
		}
		wake();
		let Ok(text) = answer.recv() else {
			break;
		};
		if writeln!(write, "{text}")
			.and_then(|()| write.flush())
			.is_err()
		{
			break;
		}
	}
}

/// A reply line: `{"ok":true,…}` with an object result's fields (another
/// result as `value`), or `{"ok":false,"error":…}`.
pub fn reply(result: Result<Option<Value>, String>) -> String {
	match result {
		Ok(value) => {
			let mut map = serde_json::Map::new();
			map.insert("ok".to_owned(), Value::Bool(true));
			match value {
				Some(Value::Object(fields)) => map.extend(fields),
				Some(value) => {
					map.insert("value".to_owned(), value);
				},
				None => {},
			}
			Value::Object(map).to_string()
		},
		Err(error) => json!({ "ok": false, "error": error }).to_string(),
	}
}

/// Whether a reply line reports success.
fn is_ok(reply: &str) -> bool {
	serde_json::from_str::<Value>(reply).is_ok_and(|v| v["ok"] == Value::Bool(true))
}

/// Connects to `endpoint`.
fn connect(endpoint: &Endpoint) -> io::Result<Conn> {
	Ok(match endpoint {
		Endpoint::Unix(path) => Conn::Unix(UnixStream::connect(path)?),
		Endpoint::Tcp(port) => Conn::Tcp(TcpStream::connect(("127.0.0.1", *port))?),
	})
}

/// Sends `command` to `endpoint` and prints the reply. Returns whether it
/// succeeded.
///
/// # Errors
/// Connecting or the exchange failed.
pub fn ctl(endpoint: &Endpoint, command: &str) -> io::Result<bool> {
	let mut conn = connect(endpoint)?;
	writeln!(conn, "{}", command.replace('\n', " "))?;
	conn.shutdown_write()?;
	let mut reply = String::new();
	BufReader::new(conn).read_line(&mut reply)?;
	let reply = reply.trim_end();
	println!("{reply}");
	Ok(is_ok(reply))
}

/// Sends every command line of the scenario file at `path` over one
/// connection; returns whether every command succeeded.
///
/// Each line goes after the previous reply (so `wait` and settles pace the
/// run); commands and replies are printed, and the first error stops it.
///
/// # Errors
/// Reading the file, connecting or the exchange failed.
pub fn ctl_file(endpoint: &Endpoint, path: &Path) -> io::Result<bool> {
	let source = fs::read_to_string(path)?;
	let conn = connect(endpoint)?;
	let mut write = conn.try_clone()?;
	let mut read = BufReader::new(conn);
	for line in source.lines() {
		if scenario::is_blank(line) {
			continue;
		}
		let line = line.trim();
		writeln!(write, "{line}")?;
		let mut reply = String::new();
		read.read_line(&mut reply)?;
		let reply = reply.trim_end();
		println!("> {line}\n< {}", reply.chars().take(400).collect::<String>());
		if !is_ok(reply) {
			return Ok(false);
		}
	}
	Ok(true)
}

/// `perf` subcommands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PerfCmd {
	/// The summary since the last reset.
	Summary,
	/// Start timing (fresh collection, GPU timestamps when available).
	On,
	/// Stop timing (headless; a window always times).
	Off,
	/// Restart the collection.
	Reset,
}

/// An inspection or driver command (not a scenario command).
#[derive(Clone, Debug, PartialEq)]
pub enum Control {
	/// `dump [selector]`: the layout dump (the shape written next to shots).
	Dump(Option<String>),
	/// `tree [selector]`: the visible element tree, or the visible matches
	/// with their text, values and focus.
	Tree(Option<String>),
	/// `pick x y`: the element at a viewport point.
	Pick(f32, f32),
	/// `state`: the app's own state ([`App::state`](crate::App::state)).
	State,
	/// `stats`: clocks, frames, document size, pointer, the resolved
	/// `cursor` (the CSS keyword the host is asked to show), what keeps
	/// frames coming, and the drag out of the window in progress (`drag`,
	/// [`drag_json`]).
	Stats,
	/// `layers`: the last frame's compositing layers.
	Layers,
	/// `a11y` (bare; with arguments it is the scenario command): the
	/// document's accessibility tree as assistive technologies get it
	/// ([`a11y_json`]).
	A11y,
	/// `menus`: the document's native menus ([`Doc::menus`](crate::Doc::menus)):
	/// menu bar, Dock menu, tray and open context menu, as JSON rows (actions
	/// with `id`, `label`, `enabled`, `checked`/`radio`, `accelerator`,
	/// `sublabel`; submenus with nested `items`; `{"role":…}`,
	/// `{"separator":true}`, `{"header":…}`).
	Menus,
	/// `system`: the document's system integration
	/// ([`Doc::system`](crate::Doc::system)): pending `dialogs` (id, kind and
	/// spec), posted `notifications`, `badge`, `progress`, `title`, `edited`,
	/// `represented`, `recent` documents, global `shortcuts`, `sleep`, the
	/// `accent` and `displays` snapshots, and a `log` of the latest one-shot
	/// requests (dialogs, shell calls, notifications, clipboard writes, …).
	System,
	/// `perf [on|off|reset]`: frame timing.
	Perf(PerfCmd),
	/// `resize W H`: the viewport or window content, without a settle.
	Resize(f32, f32),
	/// `thaw`: undo `freeze-anims`.
	Thaw,
	/// `quit`: stop the server or close the app.
	Quit,
}

impl Control {
	/// Parses a control command; `None` when `line`'s word is not one.
	pub fn parse(line: &str) -> Option<Result<Self, String>> {
		let line = line.trim();
		let (head, rest) = line
			.split_once(char::is_whitespace)
			.map_or((line, ""), |(h, r)| (h, r.trim()));
		let numbers =
			|| -> Option<Vec<f32>> { rest.split_whitespace().map(|t| t.parse().ok()).collect() };
		let selector = || Some(rest.to_owned()).filter(|s| !s.is_empty());
		let bare = |cmd: Self| {
			if rest.is_empty() {
				Ok(cmd)
			} else {
				Err(format!("{head}: takes no arguments"))
			}
		};
		Some(match head {
			"dump" => Ok(Self::Dump(selector())),
			"tree" => Ok(Self::Tree(selector())),
			"pick" => match numbers().as_deref() {
				Some(&[x, y]) => Ok(Self::Pick(x, y)),
				_ => Err("pick: expected x y".to_owned()),
			},
			"resize" => match numbers().as_deref() {
				Some(&[w, h]) if w >= 1.0 && h >= 1.0 => Ok(Self::Resize(w, h)),
				_ => Err("resize: expected W H (positive)".to_owned()),
			},
			"state" => bare(Self::State),
			"stats" => bare(Self::Stats),
			"layers" => bare(Self::Layers),
			"a11y" if rest.is_empty() => Ok(Self::A11y),
			"menus" => bare(Self::Menus),
			"system" => bare(Self::System),
			"thaw" => bare(Self::Thaw),
			"quit" => bare(Self::Quit),
			"perf" => match rest {
				"" => Ok(Self::Perf(PerfCmd::Summary)),
				"on" => Ok(Self::Perf(PerfCmd::On)),
				"off" => Ok(Self::Perf(PerfCmd::Off)),
				"reset" => Ok(Self::Perf(PerfCmd::Reset)),
				_ => Err("perf: expected [on|off|reset]".to_owned()),
			},
			_ => return None,
		})
	}
}

/// The last frame's compositing layers of `doc` in paint order (depth,
/// bounds, effects): what renders offscreen each frame.
pub fn layers_json(doc: &stencil_ui::Document) -> Value {
	let layers: Vec<Value> = doc
		.paint
		.scene
		.layers()
		.map(|(depth, l)| {
			let b = l.bounds;
			json!({
				"depth": depth,
				"bounds": [b.x, b.y, b.w, b.h],
				"opacity": l.opacity,
				"transformed": l.transform != stencil_ui::gfx::Layer::new(b).transform,
				"clip": l.clip.is_some(),
				"mask": l.mask.is_some(),
				"filters": l.filters.iter().map(|f| format!("{f:?}")).collect::<Vec<_>>(),
				"backdrop": l.backdrop.iter().map(|f| format!("{f:?}")).collect::<Vec<_>>(),
			})
		})
		.collect();
	json!({ "count": layers.len(), "layers": layers })
}

/// `a11y`: `doc`'s accessibility tree from its `Window` root, `title` its
/// name.
///
/// A stateless snapshot (a window's own tree updates are unaffected),
/// without the text runs of text fields. Each node is `{"id", "role"
/// (AccessKit's), "name"?, "description"?, "value"?, "placeholder"?,
/// "states"?, "level"?, "bounds"? ([x, y, w, h] in viewport CSS px),
/// "actions"? (`a11y` scenario names), "children"?}`; empty and absent
/// fields are left out.
pub fn a11y_json(doc: &mut stencil_ui::Document, title: Option<&str>) -> Value {
	doc.flush();
	let tree = doc.accessibility_tree(title);
	let root = tree
		.tree
		.as_ref()
		.map_or(stencil_ui::a11y::WINDOW, |info| info.root);
	let nodes: HashMap<NodeId, &Node> = tree.nodes.iter().map(|(id, node)| (*id, node)).collect();
	a11y_node(&nodes, root, tree.focus)
}

/// One node of [`a11y_json`] and its subtree.
fn a11y_node(nodes: &HashMap<NodeId, &Node>, id: NodeId, focus: NodeId) -> Value {
	let mut out = Map::new();
	out.insert("id".to_owned(), id.0.into());
	let Some(node) = nodes.get(&id) else {
		return out.into();
	};
	out.insert("role".to_owned(), format!("{:?}", node.role()).into());
	let texts = [
		("name", node.label()),
		("description", node.description()),
		("value", node.value()),
		("placeholder", node.placeholder()),
	];
	for (key, text) in texts {
		if let Some(text) = text.filter(|t| !t.is_empty()) {
			out.insert(key.to_owned(), text.into());
		}
	}
	if !out.contains_key("value")
		&& let Some(value) = node.numeric_value()
	{
		out.insert("value".to_owned(), value.into());
	}
	let states = a11y_states(node, id == focus);
	if !states.is_empty() {
		out.insert("states".to_owned(), states.into());
	}
	if let Some(level) = node.level() {
		out.insert("level".to_owned(), level.into());
	}
	if let Some(b) = node.bounds() {
		let round = |v: f64| (v * 10.0).round() / 10.0;
		let bounds = [round(b.x0), round(b.y0), round(b.x1 - b.x0), round(b.y1 - b.y0)];
		out.insert("bounds".to_owned(), json!(bounds));
	}
	let actions: Vec<&str> = scenario::A11Y_ACTIONS
		.iter()
		.filter(|(_, action)| node.supports_action(*action))
		.map(|(name, _)| *name)
		.collect();
	if !actions.is_empty() {
		out.insert("actions".to_owned(), actions.into());
	}
	let children: Vec<Value> = node
		.children()
		.iter()
		.filter(|child| nodes.get(child).is_none_or(|n| n.role() != Role::TextRun))
		.map(|child| a11y_node(nodes, *child, focus))
		.collect();
	if !children.is_empty() {
		out.insert("children".to_owned(), children.into());
	}
	out.into()
}

/// The states of an [`a11y_json`] node (`focused` when it has focus).
fn a11y_states(node: &Node, focused: bool) -> Vec<String> {
	let flags = [
		("focused", focused),
		("focusable", node.supports_action(Action::Focus)),
		("disabled", node.is_disabled()),
		("hidden", node.is_hidden()),
		("modal", node.is_modal()),
		("readonly", node.is_read_only()),
		("required", node.is_required()),
		("multiselectable", node.is_multiselectable()),
		("busy", node.is_busy()),
		("selected", node.is_selected() == Some(true)),
	];
	let mut states: Vec<String> = flags
		.iter()
		.filter(|(_, on)| *on)
		.map(|(name, _)| (*name).to_owned())
		.collect();
	if let Some(toggled) = node.toggled() {
		states.push(
			match toggled {
				Toggled::True => "checked",
				Toggled::False => "unchecked",
				Toggled::Mixed => "mixed",
			}
			.to_owned(),
		);
	}
	if let Some(expanded) = node.is_expanded() {
		states.push(if expanded { "expanded" } else { "collapsed" }.to_owned());
	}
	let lower = |value: &dyn fmt::Debug| format!("{value:?}").to_lowercase();
	if let Some(live) = node.live().filter(|l| *l != Live::Off) {
		states.push(format!("live:{}", lower(&live)));
	}
	if let Some(current) = node.aria_current().filter(|c| *c != AriaCurrent::False) {
		states.push(format!("current:{}", lower(&current)));
	}
	if let Some(popup) = node.has_popup() {
		states.push(format!("haspopup:{}", lower(&popup)));
	}
	states
}
/// What keeps a document's frames coming: running animations (by element
/// path), a focused caret, the next timer (ms from `now`).
pub fn animating_json(doc: &stencil_ui::Document, next_timer: Option<f64>, now: f64) -> Value {
	let running: Vec<String> = doc
		.anim
		.running()
		.iter()
		.filter(|n| doc.contains(**n))
		.map(|n| crate::dump::paths(doc, *n).0)
		.collect();
	json!({
		"elements": running,
		"caret": doc.input.caret.is_some(),
		"nextTimer": next_timer.map(|t| t - now),
	})
}

/// The document's drag out of the window
/// ([`Document::start_drag`](stencil_ui::Document::start_drag)) until it
/// ends, `null` without one.
///
/// Its source element (path), data (blobs by name), allowed operations and
/// image size in device px. Headless, and after injected input, the
/// scenario's `drag-end` ends it.
pub fn drag_json(doc: &stencil_ui::Document) -> Value {
	use stencil_ui::input::DropOp;
	let Some(out) = doc.input.drag_out() else {
		return Value::Null;
	};
	let allowed: Vec<&str> = [DropOp::Copy, DropOp::Move, DropOp::Link]
		.into_iter()
		.filter(|&op| out.allowed.contains(op))
		.map(|op| scenario::drop_op_name(crate::convert::host_drop_op(op)))
		.collect();
	let source = doc
		.contains(out.source)
		.then(|| crate::dump::paths(doc, out.source).0);
	json!({
		"source": source,
		"files": out.data.files,
		"blobs": out.data.blobs.iter().map(|b| &b.name).collect::<Vec<_>>(),
		"text": out.data.text,
		"urls": out.data.urls,
		"allowed": allowed,
		"image": out.image.as_ref().map(|image| [image.width, image.height]),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn endpoints_are_ports_or_paths() {
		assert_eq!("0".parse(), Ok(Endpoint::Tcp(0)));
		assert_eq!("4711".parse(), Ok(Endpoint::Tcp(4711)));
		assert_eq!("/tmp/x.sock".parse(), Ok(Endpoint::Unix(PathBuf::from("/tmp/x.sock"))));
		assert_eq!("70000".parse(), Ok(Endpoint::Unix(PathBuf::from("70000"))));
	}

	#[test]
	fn replies_merge_object_results() {
		assert_eq!(reply(Ok(None)), r#"{"ok":true}"#);
		assert_eq!(reply(Ok(Some(json!({ "at": [1, 2] })))), r#"{"ok":true,"at":[1,2]}"#);
		assert_eq!(reply(Ok(Some(json!(3)))), r#"{"ok":true,"value":3}"#);
		assert_eq!(reply(Err("no\nway".to_owned())), r#"{"ok":false,"error":"no\nway"}"#);
		assert!(is_ok(&reply(Ok(None))));
		assert!(!is_ok(&reply(Err(String::new()))));
	}

	#[test]
	fn control_words_parse_with_their_arguments() {
		assert_eq!(
			Control::parse("dump #pal .ck-item"),
			Some(Ok(Control::Dump(Some("#pal .ck-item".to_owned()))))
		);
		assert_eq!(Control::parse("pick 3 4.5"), Some(Ok(Control::Pick(3.0, 4.5))));
		assert_eq!(
			Control::parse("resize 0 10"),
			Some(Err("resize: expected W H (positive)".to_owned()))
		);
		assert_eq!(Control::parse("state now"), Some(Err("state: takes no arguments".to_owned())));
		assert_eq!(Control::parse("perf reset"), Some(Ok(Control::Perf(PerfCmd::Reset))));
		assert_eq!(Control::parse("click .x"), None);
		// Bare `a11y` inspects; with arguments it is the scenario command.
		assert_eq!(Control::parse(" a11y "), Some(Ok(Control::A11y)));
		assert_eq!(Control::parse("a11y click .x"), None);
	}
}
