//! Every golden names every control: no unnamed buttons, tabs, links or
//! fields, and every icon-only button has a `title` tooltip.
//!
//! The ~180 goldens run real shells, so they are audited in eight shards
//! that run in parallel, each well under the runners' per-test limit.

use stencil_window::audit::{Shard, check_goldens};

/// One test per shard of `count`.
macro_rules! shards {
	($count:literal: $($name:ident = $index:literal),+) => {$(
		#[test]
		fn $name() {
			check_goldens::<stencil_tern::view::Tern>(Shard { index: $index, count: $count });
		}
	)+};
}

shards!(8:
	goldens_name_every_control_0 = 0,
	goldens_name_every_control_1 = 1,
	goldens_name_every_control_2 = 2,
	goldens_name_every_control_3 = 3,
	goldens_name_every_control_4 = 4,
	goldens_name_every_control_5 = 5,
	goldens_name_every_control_6 = 6,
	goldens_name_every_control_7 = 7
);
