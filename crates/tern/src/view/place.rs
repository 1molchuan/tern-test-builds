//! Where a pane is: its directory (dim parents, strong leaf) and the git
//! part after it (branch icon, branch, change counts, upstream distance),
//! shared by the pane headers ([`super::stage`]), the classic crumbs
//! ([`super::topbar`]) and the status lines ([`super::tabbar`],
//! [`super::status`]). The summaries come from [`crate::gitinfo`]; outside
//! a git checkout there is no git part. Styles: `styles/place.css`.
//!
//! DOM: `span.tn-git[title] > [svg (branch), span.br[.det], span.n.bad
//! (!conflicted), span.n.mod (●modified), span.n.stg (+staged), span.n.new
//! (?untracked), span.ab (↑ahead ↓behind)]`.

use std::fmt::Write as _;

use stencil_icons::Icon;
use stencil_ui::{Component, NodeId, Ui, ui};

use super::Tern;
use crate::gitinfo::Summary;

/// Fills `host` with `path` (`~`-abbreviated) as dim parents and a strong
/// leaf: `~/work/` `stencil`.
pub fn path(ui: &mut Ui<Tern>, host: NodeId, path: &str) {
	ui.clear_children(host);
	if path.is_empty() {
		return;
	}
	let (dir, leaf) = match path.rfind('/') {
		Some(i) if i + 1 < path.len() => path.split_at(i + 1),
		_ => ("", path),
	};
	if !dir.is_empty() {
		ui!(ui, host => <span class="dim">{dir.to_owned()}</span>);
	}
	ui!(ui, host => <span class="leaf">{leaf.to_owned()}</span>);
}

/// Fills `host` (a `span.tn-git`) with `summary`'s git part, or hides it
/// outside a git checkout.
pub fn git(ui: &mut Ui<Tern>, host: NodeId, summary: Option<&Summary>) {
	ui.clear_children(host);
	let Some(s) = summary else {
		ui.set_style_prop(host, "display", "none");
		ui.remove_attr(host, "title");
		return;
	};
	ui.set_style_prop(host, "display", "");
	Component::<Tern>::mount(Icon::Branch, ui, host);
	let br = ui!(ui, host => <span class="br">{name(s)}</span>).root;
	ui.toggle_class(br, "det", s.branch.is_none());
	for (n, class, glyph) in [
		(s.conflicted, "bad", "!"),
		(s.modified, "mod", "●"),
		(s.staged, "stg", "+"),
		(s.untracked, "new", "?"),
	] {
		if n > 0 {
			let count = ui!(ui, host => <span class="n">{format!("{glyph}{n}")}</span>).root;
			ui.add_class(count, class);
		}
	}
	let mut ab = Vec::new();
	if s.ahead > 0 {
		ab.push(format!("↑{}", s.ahead));
	}
	if s.behind > 0 {
		ab.push(format!("↓{}", s.behind));
	}
	if !ab.is_empty() {
		ui!(ui, host => <span class="ab">{ab.join(" ")}</span>);
	}
	ui.set_attr(host, "title", describe(s));
}

/// The branch, else the detached commit (7 characters), else `HEAD`.
fn name(s: &Summary) -> String {
	s.branch.clone().unwrap_or_else(|| {
		s.commit
			.as_deref()
			.map_or_else(|| String::from("HEAD"), |c| c.chars().take(7).collect())
	})
}

/// The tooltip: `main · 1 modified, 2 staged · 1 ahead of origin/main`.
fn describe(s: &Summary) -> String {
	let mut text = match &s.branch {
		Some(branch) => branch.clone(),
		None => format!("Detached at {}", name(s)),
	};
	let counts: Vec<String> = [
		(s.conflicted, "conflicted"),
		(s.modified, "modified"),
		(s.staged, "staged"),
		(s.untracked, "untracked"),
	]
	.into_iter()
	.filter(|(n, _)| *n > 0)
	.map(|(n, what)| format!("{n} {what}"))
	.collect();
	if counts.is_empty() {
		text.push_str(" · clean");
	} else {
		let _ = write!(text, " · {}", counts.join(", "));
	}
	if let Some(upstream) = &s.upstream {
		let _ = match (s.ahead, s.behind) {
			(0, 0) => write!(text, " · up to date with {upstream}"),
			(a, 0) => write!(text, " · {a} ahead of {upstream}"),
			(0, b) => write!(text, " · {b} behind {upstream}"),
			(a, b) => write!(text, " · {a} ahead, {b} behind {upstream}"),
		};
	}
	text
}
