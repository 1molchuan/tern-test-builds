//! What the information panels (`/usage`, `/context`, `/session`, `/jobs`)
//! share: omp's centered sheet and how they write numbers and times.

use std::path::Path;

use jiff::{Timestamp, tz::TimeZone};
use tern_sdk::ui::{self, Node, Text};

use crate::{msg::Msg, overlay::msg};

/// The centered sheet `key` in omp's `role`, `body` over its footer.
pub fn sheet(
	key: &str,
	role: &str,
	size: &str,
	head: impl Into<Text>,
	body: Vec<Node<Msg>>,
) -> Node<Msg> {
	frame(key, role, size, body).head(head.into()).into()
}

/// [`sheet`] without a head: its body says what it is.
pub fn frame(key: &str, role: &str, size: &str, body: Vec<Node<Msg>>) -> ui::Overlay<Msg> {
	ui::overlay()
		.anchor(ui::Anchor::Center)
		.size(size)
		.modal(true)
		.key(key)
		.role(role)
		.child(ui::col().gap("md").key("body").children(body))
}

/// A button of a panel's own (`Refresh  r`), outside the footer.
pub fn button(sheet: &str, act: &str, label: &str, key: &str) -> Node<Msg> {
	ui::row()
		.align("center")
		.gap("xs")
		.key(act)
		.role("omp.btn")
		.on_click(msg(sheet, crate::overlay::Action::Act(act.to_owned())))
		.child(ui::text(label).key("label"))
		.child(ui::kbd([key]).key("keys"))
		.into()
}

/// `Updated 24s ago`, clocked by Tern from `age` ms.
pub fn updated(age: u64) -> Node<Msg> {
	let word = |key: &str, text| ui::text(ui::span(text).style("dim")).key(key);
	ui::row()
		.key("checked")
		.gap("xs")
		.align("baseline")
		.child(word("k", stencil_i18n::tr!("overlays_panel.updated")))
		.child(
			ui::node("elapsed")
				.key("t")
				.prop("age", age)
				.prop("format", "short"),
		)
		.child(word("ago", stencil_i18n::tr!("overlays_panel.ago")))
		.into()
}

/// `path` with the home folder as `~`.
pub fn short(path: &Path) -> String {
	match stencil_os::user::home().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned))
	{
		Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
		Some(rest) => Path::new("~").join(rest).display().to_string(),
		None => path.display().to_string(),
	}
}

/// `1,204`.
pub fn grouped(n: u64) -> String {
	crate::view::grouped(n)
}

/// When a window resets, as short as it can be said (`14:59`, `Tue 14:59`,
/// `2026-11-01`), and in full.
pub fn reset(at: i64, now: Timestamp) -> Option<(String, String)> {
	let at = Timestamp::from_second(at)
		.ok()?
		.to_zoned(TimeZone::system());
	let now = now.to_zoned(TimeZone::system());
	let days = (at.timestamp().as_second() - now.timestamp().as_second()) / 86_400;
	let short = if at.date() == now.date() {
		at.strftime("%H:%M")
	} else if (0..6).contains(&days) {
		at.strftime("%a %H:%M")
	} else {
		at.strftime("%Y-%m-%d")
	};
	Some((short.to_string(), at.strftime("%Y-%m-%d %H:%M").to_string()))
}
