//! Resource ceilings for a tab (the tab menu's vCPU and RAM sliders) and
//! the sandbox its panes run in to be held to them.
//!
//! A tab with [`Limits`] starts each of its panes under `tern sandbox`
//! ([`Sandbox::launcher`]), on the pane's host: every pane of the tab shares
//! one sandbox, named after the tab ([`TabLimits::sandbox`]), so the ceilings
//! hold for the tab as a whole. How a host enforces them is the launcher's
//! (`crate::sandbox`): a Linux VM per tab with Apple's `container` on macOS,
//! a systemd scope's cgroup on Linux, a job object on Windows. Changing a
//! tab's ceilings restarts its panes in a sandbox that has the new ones.

use std::num::{NonZeroU16, NonZeroU32};

use serde::{Deserialize, Serialize};

/// A tab's resource ceilings; both `None` ([`Limits::is_none`]): its panes
/// run as any other's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Limits {
	/// Logical CPUs the tab's programs may keep busy together; `None`: no
	/// CPU ceiling.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cpus:       Option<NonZeroU16>,
	/// Memory the tab's programs may hold together, in MiB; `None`: no
	/// memory ceiling.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub memory_mib: Option<NonZeroU32>,
}

impl Limits {
	/// No ceiling: a new tab's.
	pub const NONE: Self = Self { cpus: None, memory_mib: None };

	/// No ceiling at all: the tab's panes run outside any sandbox.
	pub const fn is_none(&self) -> bool {
		self.cpus.is_none() && self.memory_mib.is_none()
	}

	/// These ceilings as tab `tab` (its id on the host) asks them of a pane
	/// it starts; `None` when there are none.
	pub const fn of_tab(self, tab: u64) -> Option<TabLimits> {
		if self.is_none() {
			None
		} else {
			Some(TabLimits { tab, limits: self })
		}
	}
}

/// The most a host's ceilings can be: its logical CPUs and physical memory
/// (the tab menu sliders' far ends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
	/// Logical CPUs.
	pub cpus:       u16,
	/// Physical memory, in MiB.
	pub memory_mib: u32,
}

impl From<stencil_procs::Capacity> for Room {
	fn from(capacity: stencil_procs::Capacity) -> Self {
		Self {
			cpus:       u16::try_from(capacity.cpus).unwrap_or(u16::MAX),
			memory_mib: u32::try_from(capacity.memory >> 20).unwrap_or(u32::MAX),
		}
	}
}

/// This machine's [`Room`]; `None` where Tern runs no programs of its own
/// (the web client, iOS).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn this_room() -> Option<Room> {
	Some(Room::from(stencil_procs::capacity()))
}

/// This machine's [`Room`]: none, Tern runs no programs here.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
pub const fn this_room() -> Option<Room> {
	None
}

/// What a window asks of a pane it starts: the sandbox of its tab `tab`
/// (its id on the pane's host), held to `limits`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabLimits {
	/// The tab (its id on the host, without the window's host tag).
	pub tab:    u64,
	/// Its ceilings; never [`Limits::is_none`].
	pub limits: Limits,
}

impl TabLimits {
	/// The sandbox the tab's panes share on the host whose session daemon
	/// listens at `scope` (its socket): `tern-<scope hash>-<tab>`, so two
	/// daemons of one user (a development build beside the installed Tern)
	/// never share one.
	pub fn sandbox(&self, scope: &str) -> Sandbox {
		Sandbox { name: format!("tern-{:08x}-{}", fnv(scope), self.tab), limits: self.limits }
	}
}

/// A sandbox on a host: its name, which the panes of one tab share, and its
/// ceilings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sandbox {
	/// `tern-<scope hash>-<tab>`: ASCII letters, digits and `-`, a valid
	/// container, systemd unit and job object name.
	pub name:   String,
	/// Its ceilings.
	pub limits: Limits,
}

impl Sandbox {
	/// The command line a pane's program runs under to be held to this
	/// sandbox: `exe sandbox --name NAME [--cpus N] [--memory MIB] --`,
	/// before the program and its arguments (`exe` is this host's `tern`).
	pub fn launcher(&self, exe: &str) -> Vec<String> {
		let mut line = vec![exe.to_owned(), String::from("sandbox"), String::from("--name")];
		line.push(self.name.clone());
		if let Some(cpus) = self.limits.cpus {
			line.extend([String::from("--cpus"), cpus.to_string()]);
		}
		if let Some(memory) = self.limits.memory_mib {
			line.extend([String::from("--memory"), memory.to_string()]);
		}
		line.push(String::from("--"));
		line
	}
}

/// Readies the spawn of `program` for its tab's ceilings `limits` on this
/// machine, returning the command line it runs under.
///
/// A shell becomes the sandbox's own ([`guest_shell`]); the command line is
/// this executable's [`Sandbox::launcher`] for the sandbox named in `scope`
/// (the session daemon's socket, or the process starting the pane). Empty
/// for no ceilings.
///
/// # Errors
/// When this executable's path cannot be read.
#[cfg(not(target_arch = "wasm32"))]
pub fn confine(
	program: &mut String,
	limits: Option<&TabLimits>,
	scope: &str,
) -> Result<Vec<String>, String> {
	let Some(limits) = limits else {
		return Ok(Vec::new());
	};
	if let Some(guest) = guest_shell(program) {
		guest.clone_into(program);
	}
	let exe = std::env::current_exe()
		.map_err(|e| format!("cannot find tern to start the tab's sandbox: {e}"))?;
	Ok(limits.sandbox(scope).launcher(&exe.to_string_lossy()))
}

/// The shell a sandboxed pane runs in place of shell `program`, if any.
///
/// On macOS the Linux VM's `bash` (the host's shell does not exist there;
/// it falls back to `sh` in an image without bash); `None` elsewhere, where
/// the sandbox runs the host's own programs, and for a program that is no
/// shell.
pub fn guest_shell(program: &str) -> Option<&'static str> {
	(cfg!(target_os = "macos") && !crate::profile::login_args(program).is_empty()).then_some("bash")
}

/// FNV-1a over `text`, folded to 32 bits: a short stable tag, not a
/// security boundary.
fn fnv(text: &str) -> u32 {
	let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
		(hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
	});
	#[expect(clippy::cast_possible_truncation, reason = "folding the halves together")]
	let folded = (hash ^ (hash >> 32)) as u32;
	folded
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The launcher passes only the ceilings that are set, and the program
	/// follows its `--`.
	#[test]
	fn launcher_names_only_the_set_ceilings() {
		let sandbox = Sandbox {
			name:   String::from("tern-0-7"),
			limits: Limits { cpus: NonZeroU16::new(2), memory_mib: None },
		};
		assert_eq!(sandbox.launcher("/t"), [
			"/t", "sandbox", "--name", "tern-0-7", "--cpus", "2", "--"
		]);
	}

	/// One tab's panes share a sandbox per daemon; another daemon's tab of
	/// the same id gets its own.
	#[test]
	fn sandboxes_are_per_tab_and_daemon() {
		let limits = Limits { cpus: NonZeroU16::new(1), memory_mib: None };
		let tab = TabLimits { tab: 9, limits };
		assert_eq!(tab.sandbox("/a.sock"), tab.sandbox("/a.sock"));
		assert_ne!(tab.sandbox("/a.sock").name, tab.sandbox("/b.sock").name);
		assert_ne!(tab.sandbox("/a.sock").name, TabLimits { tab: 8, limits }.sandbox("/a.sock").name);
	}
}
