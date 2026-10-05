//! Where a pane running tmux works: the directory of the tmux pane its
//! client shows.
//!
//! tmux keeps the OSC 7 its panes' shells write to itself, so the shell a
//! Tern pane started last reported where tmux was started, and the pane's
//! foreground process is the tmux client, which stays there too. tmux
//! itself knows where each of its panes works (`pane_current_path`): the
//! daemon asks the client's server ([`ask`]), through the client's own
//! executable, socket and `TMUX_TMPDIR` ([`client`]).

use std::{
	io::Read as _,
	path::{Path, PathBuf},
	process::{Command, Stdio},
	time::{Duration, Instant},
};

use super::process;

/// How long the server may take to answer before it counts as busy.
const ASK_TIMEOUT: Duration = Duration::from_secs(1);

/// A tmux client in front of a pane, and how to reach its server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Client {
	/// Its process id.
	pub pid:     u32,
	/// The executable it runs (its server speaks that version).
	pub exe:     PathBuf,
	/// The socket it talks to, as its arguments or `$TMUX` name it
	/// (`-S path` or `-L name`; none: the default), a relative `-S` path
	/// taken from the client's directory.
	pub socket:  Option<[String; 2]>,
	/// Its `TMUX_TMPDIR`, where named sockets live.
	pub tmp_dir: Option<String>,
}

/// The tmux client process `pid` runs, if it runs one: its executable is
/// `tmux` (on Linux the client renames itself `tmux: client`).
pub(super) fn client(pid: u32) -> Option<Client> {
	let name = process::name(pid)?;
	if !name.starts_with("tmux") {
		return None;
	}
	let exe = process::exe(pid)?;
	let argv = process::argv(pid).unwrap_or_default();
	let env = process::environ(pid);
	let var = |key: &str| {
		env.iter()
			.find_map(|e| e.strip_prefix(key)?.strip_prefix('='))
			.filter(|v| !v.is_empty())
			.map(str::to_owned)
	};
	let socket = match socket(&argv, var("TMUX").as_deref()) {
		Some(socket) => Some(anchor(socket, || process::cwd(pid))?),
		None => None,
	};
	Some(Client { pid, exe, socket, tmp_dir: var("TMUX_TMPDIR") })
}

/// `socket` with a relative `-S` path joined onto the directory the client
/// works in (`cwd`), where tmux took it from, not the daemon's; `None` when
/// that directory cannot be read.
fn anchor(socket: [String; 2], cwd: impl FnOnce() -> Option<String>) -> Option<[String; 2]> {
	let [flag, path] = socket;
	if flag != "-S" || Path::new(&path).is_absolute() {
		return Some([flag, path]);
	}
	let full = Path::new(&cwd()?).join(&path);
	Some([flag, full.into_os_string().into_string().ok()?])
}

/// The socket a tmux started with `argv` talks to: `-S` over `-L`, as tmux
/// takes them, else the server `$TMUX` (`socket,pid,session`) names for a
/// tmux started inside another.
fn socket(argv: &[String], tmux: Option<&str>) -> Option<[String; 2]> {
	let (mut path, mut label) = (None, None);
	let mut args = argv.iter().skip(1);
	// tmux's `getopt` string: these take a value, attached or next.
	'args: while let Some(arg) = args.next() {
		let Some(flags) = arg.strip_prefix('-').filter(|f| !f.is_empty() && *f != "-") else {
			break;
		};
		for (at, flag) in flags.char_indices() {
			if !"cfLST".contains(flag) {
				continue;
			}
			let attached = &flags[at + flag.len_utf8()..];
			let value = if attached.is_empty() {
				args.next().cloned()
			} else {
				Some(attached.to_owned())
			};
			match flag {
				'S' => path = value,
				'L' => label = value,
				_ => {},
			}
			continue 'args;
		}
	}
	if let Some(path) = path {
		return Some([String::from("-S"), path]);
	}
	if let Some(label) = label {
		return Some([String::from("-L"), label]);
	}
	let outer = tmux?.split(',').next().filter(|s| !s.is_empty())?;
	Some([String::from("-S"), outer.to_owned()])
}

/// The directory of the tmux pane `client` shows (`pane_current_path`), as
/// its server answers; `None` when it does not (gone, busy, no such
/// client yet).
pub(super) fn ask(client: &Client) -> Option<String> {
	let _span = tracing::debug_span!("tmux_dir", pid = client.pid).entered();
	let mut command = Command::new(&client.exe);
	if let Some(socket) = &client.socket {
		command.args(socket);
	}
	command
		.args(["list-clients", "-F", "#{client_pid}\t#{pane_current_path}"])
		.env_remove("TMUX")
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null());
	match &client.tmp_dir {
		Some(dir) => command.env("TMUX_TMPDIR", dir),
		None => command.env_remove("TMUX_TMPDIR"),
	};
	let mut child = command
		.spawn()
		.inspect_err(|error| tracing::debug!(error = %error, "cannot ask tmux"))
		.ok()?;
	let deadline = Instant::now() + ASK_TIMEOUT;
	let status = loop {
		match child.try_wait() {
			Ok(Some(status)) => break status,
			Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
			Ok(None) | Err(_) => {
				tracing::debug!("tmux did not answer in time");
				let _ = child.kill();
				let _ = child.wait();
				return None;
			},
		}
	};
	// One short line per client fits in the pipe: read after exit.
	let mut out = String::new();
	child.stdout.take()?.read_to_string(&mut out).ok()?;
	if !status.success() {
		tracing::debug!(%status, "tmux did not list its clients");
		return None;
	}
	dir_of(&out, client.pid)
}

/// The directory `list-clients` output (`pid<TAB>path` lines) gives client
/// `pid`.
fn dir_of(listing: &str, pid: u32) -> Option<String> {
	listing.lines().find_map(|line| {
		let (who, dir) = line.split_once('\t')?;
		(who.parse() == Ok(pid) && !dir.is_empty()).then(|| dir.to_owned())
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn argv(args: &[&str]) -> Vec<String> {
		args.iter().map(|&a| a.to_owned()).collect()
	}

	#[test]
	fn the_socket_comes_from_the_arguments_then_tmux() {
		let s = |path: &str| Some([String::from("-S"), path.to_owned()]);
		let l = |name: &str| Some([String::from("-L"), name.to_owned()]);
		assert_eq!(socket(&argv(&["tmux", "attach"]), None), None, "the default");
		assert_eq!(socket(&argv(&["tmux", "-L", "work", "attach"]), None), l("work"));
		assert_eq!(socket(&argv(&["tmux", "-2uLwork"]), None), l("work"), "attached to flags");
		assert_eq!(socket(&argv(&["tmux", "-S", "/s", "-L", "w"]), None), s("/s"), "-S wins");
		assert_eq!(
			socket(&argv(&["tmux", "-f", "/dev/null", "new", "-L", "x"]), None),
			None,
			"a command's own flags are not tmux's"
		);
		assert_eq!(socket(&argv(&["tmux"]), Some("/tmp/tmux-1/outer,42,0")), s("/tmp/tmux-1/outer"));
		assert_eq!(socket(&argv(&["tmux", "-Lin"]), Some("/tmp/tmux-1/outer,42,0")), l("in"));
	}

	#[cfg(unix)]
	#[test]
	fn a_relative_socket_is_found_from_the_clients_directory() {
		let s = |path: &str| [String::from("-S"), path.to_owned()];
		let l = |name: &str| [String::from("-L"), name.to_owned()];
		let client_cwd = || Some(String::from("/home/me/proj"));
		assert_eq!(
			anchor(s("./work.sock"), client_cwd),
			Some(s("/home/me/proj/./work.sock")),
			"not the daemon's directory"
		);
		assert_eq!(anchor(s("work.sock"), client_cwd), Some(s("/home/me/proj/work.sock")));
		assert_eq!(anchor(s("/tmp/s"), || None), Some(s("/tmp/s")), "absolute as given");
		assert_eq!(anchor(l("work"), || None), Some(l("work")), "a name lives in the tmp dir");
		assert_eq!(anchor(s("work.sock"), || None), None, "no directory to take it from");
	}

	#[test]
	fn the_listing_gives_the_clients_pane_directory() {
		let listing = "17\t/home/me\n42\t/home/me/src/repo with space\n";
		assert_eq!(dir_of(listing, 42).as_deref(), Some("/home/me/src/repo with space"));
		assert_eq!(dir_of(listing, 7), None);
		assert_eq!(dir_of("42\t\n", 42), None, "no directory");
	}
}
