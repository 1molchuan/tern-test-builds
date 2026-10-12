//! The window operations behind Carly's direct tools and the `cx` Lua API:
//! plain Rust over [`Tern`](crate::view::Tern), built on every target, which
//! `cx` binds for Lua and Carly's tools call directly.

pub mod actions;
pub mod agents;
pub mod layout;
pub mod places;
pub mod procs;
pub mod settings;

use crate::session::hosts;

/// Where a remote host's tag sits in a Lua id.
const LUA_SHIFT: u32 = 44;
/// The daemon's own bits of a Lua id.
const LUA_NATIVE: u64 = (1 << LUA_SHIFT) - 1;

/// Pane or tab id `id` as a Lua number: exact in a double.
pub fn lua_id(id: u64) -> i64 {
	let id = (u64::from(hosts::host_of(id)) << LUA_SHIFT) | (hosts::native(id) & LUA_NATIVE);
	i64::try_from(id).unwrap_or(i64::MAX)
}

/// The pane or tab id Lua number `n` names ([`lua_id`]'s inverse).
pub fn app_id(n: i64) -> u64 {
	let n = n.cast_unsigned();
	let host = hosts::HostId::try_from(n >> LUA_SHIFT).unwrap_or(hosts::LOCAL);
	hosts::tagged(host, n & LUA_NATIVE)
}

/// Who a window operation acts for.
#[derive(Clone, Debug)]
pub enum Caller {
	/// A loaded plugin's window half.
	Plugin(String),
	/// Carly's window VM.
	Carly {
		/// What started the turn, for arrangement Undo grouping only.
		origin: stencil_carly::Origin,
		/// The turn whose arrangement edits share an Undo snapshot.
		turn:   u64,
	},
}

impl Caller {
	/// Whether it is Carly, whose prompts light an agent's edge glow
	/// ([`Pane::carly_working`](crate::session::Pane::carly_working)); a
	/// plugin's do not.
	pub const fn is_carly(&self) -> bool {
		match self {
			Self::Plugin(_) => false,
			Self::Carly { .. } => true,
		}
	}

	/// Who the Carly tasks it schedules say made them.
	pub fn by(&self) -> stencil_carly::By {
		match self {
			Self::Plugin(id) => stencil_carly::By::Plugin(id.clone()),
			Self::Carly { .. } => stencil_carly::By::Carly,
		}
	}
}
