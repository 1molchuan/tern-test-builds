//! The sidebar: the vertical tab column (`vtabs`, while tabs are vertical):
//! every session's tabs grouped by session, and the tab filter at its foot.
//! `#sidebar` shows only with vertical tabs (`html.tabs-v`, `tabs.css`);
//! the rows and the filter are `vtabs`'s.

use super::{Tern, vtabs};

/// Mounts the tab list and the filter into `#sidebar`.
pub fn mount(app: &mut Tern) {
	let side = app.regions.sidebar;
	vtabs::mount_list(app, side);
	vtabs::mount_filter(app, side);
}
