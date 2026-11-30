//! Where a pane is: its directory (dim parents, strong leaf) and the git part
//! after it (branch icon, branch, change counts, upstream distance).
//!
//! Shared by the pane headers ([`super::stage`]), the widget bar's Branch
//! widget ([`super::widgets`]) and the file tree's footer ([`super::files`]).
//! The summaries come from [`crate::gitinfo`]; outside a git checkout there is
//! no git part. Styles: `styles/place.css`.
//!
//! DOM: `span.tn-git[title] > [svg (branch), span.br[.det], span.n.bad
//! (conflicted), span.n.mod (modified), span.n.stg (staged), span.n.new
//! (untracked), span.ab.up (ahead), span.ab.dn (behind)]`, mounted once by
//! [`GitPart::mount`] and kept: each count's text is its number (the `!` `●`
//! `+` `?` `↑` `↓` marks are `::before` content), a count at 0 is `[hidden]`,
//! so a changed count rolls its digits (`-stencil-text-effect: numeric`).

use std::fmt::Write as _;

use stencil_effects::glyph::DocumentGlyphEffects as _;
use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, NodeId, Ui,
	css::{Keyword as K, Property as P},
	ui,
};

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

/// A mounted git part: its `span.tn-git` host and the parts [`Self::sync`]
/// updates in place, kept by each place that shows one.
#[derive(Clone, Copy, Default)]
pub struct GitPart {
	/// The `span.tn-git` host, for its owner's own classes (`sep`).
	pub root: NodeId,
	/// The branch (`span.br`).
	br:       NodeId,
	/// The counts: conflicted, modified, staged, untracked, ahead, behind.
	counts:   [NodeId; 6],
}

impl GitPart {
	/// Mounts the parts into `host` (a `span.tn-git`, hidden until
	/// [`Self::sync`] gets a summary).
	pub fn mount(ui: &mut Ui<Tern>, host: NodeId) -> Self {
		Component::<Tern>::mount(Icon::Branch, ui, host);
		let br = ui!(ui, host => <span class="br"/>).root;
		let counts =
			[("n", "bad"), ("n", "mod"), ("n", "stg"), ("n", "new"), ("ab", "up"), ("ab", "dn")].map(
				|(part, kind)| {
					let node = ui!(ui, host => <span/>).root;
					ui.add_class(node, part);
					ui.add_class(node, kind);
					ui.set_attr(node, "hidden", true);
					node
				},
			);
		Self { root: host, br, counts }
	}

	/// Shows `summary`'s git part, or hides it outside a git checkout.
	pub fn sync(&self, ui: &mut Ui<Tern>, summary: Option<&Summary>) {
		let Some(s) = summary else {
			ui.style(self.root).set(P::Display, K::None);
			ui.remove_attr(self.root, "title");
			return;
		};
		ui.style(self.root).clear(P::Display);
		ui.set_text(self.br, &name(s));
		ui.toggle_class(self.br, "det", s.branch.is_none());
		let values = [s.conflicted, s.modified, s.staged, s.untracked, s.ahead, s.behind];
		for (node, n) in self.counts.into_iter().zip(values) {
			count(ui, node, n);
		}
		ui.set_attr(self.root, "title", describe(s));
	}
}

/// Shows `n` in a count `node`, or hides it at 0. A count that appears
/// shows its number at once; one already shown rolls to it.
fn count(ui: &mut Ui<Tern>, node: NodeId, n: u32) {
	let appears = ui.attr(node, "hidden").is_some();
	ui.set_attr(node, "hidden", n == 0);
	if n == 0 {
		return;
	}
	ui.set_text(node, n.format_into(&mut std::fmt::NumBuffer::new()));
	if appears {
		ui.clear_glyph_effects(node);
	}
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
	let mut text = if let Some(branch) = &s.branch {
		branch.clone()
	} else {
		tr!("stage.place.detached_at", name_s = stencil_i18n::Arg::display(&(name(s))))
	};
	let counts: Vec<String> = [
		(s.conflicted, "stage.place.conflicted_count"),
		(s.modified, "stage.place.modified_count"),
		(s.staged, "stage.place.staged_count"),
		(s.untracked, "stage.place.untracked_count"),
	]
	.into_iter()
	.filter(|(n, _)| *n > 0)
	.map(|(count, key)| tr!(key, count = count))
	.collect();
	if counts.is_empty() {
		text.push_str(&tr!("stage.place.clean"));
	} else {
		let _ = write!(text, " · {}", counts.join(", "));
	}
	if let Some(upstream) = &s.upstream {
		let _ = match (s.ahead, s.behind) {
			(0, 0) => write!(text, "{}", tr!("stage.place.up_to_date", upstream = upstream)),
			(a, 0) => write!(text, "{}", tr!("stage.place.ahead", a = a, upstream = upstream)),
			(0, b) => write!(text, "{}", tr!("stage.place.behind", b = b, upstream = upstream)),
			(a, b) => {
				write!(text, "{}", tr!("stage.place.diverged", a = a, b = b, upstream = upstream))
			},
		};
	}
	text
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{session::Session, settings::Settings};

	/// The visible counts of `host`'s git part, as their kind and text.
	fn shown(ui: &Ui<Tern>, host: NodeId) -> Vec<(&'static str, String)> {
		ui.children(host)
			.iter()
			.filter(|&&n| ui.attr(n, "hidden").is_none())
			.filter_map(|&n| {
				["bad", "mod", "stg", "new", "up", "dn"]
					.into_iter()
					.find(|kind| ui.has_class(n, kind))
					.map(|kind| (kind, ui.text_content(n)))
			})
			.collect()
	}

	#[test]
	fn the_git_part_keeps_its_nodes_and_updates_their_text() {
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		let ui = &mut app.ui;
		let root = ui.root();
		let host = ui!(ui, root => <span class="tn-git sep"/>).root;
		let part = GitPart::mount(ui, host);
		let mut s = Summary {
			branch: Some(String::from("main")),
			upstream: Some(String::from("origin/main")),
			staged: 2,
			untracked: 1,
			ahead: 1,
			..Summary::default()
		};
		part.sync(ui, Some(&s));
		// Styled, `.sep` generates a `::before` child ahead of the parts.
		ui.flush();
		let before = ui.children(host).to_vec();
		assert_eq!(shown(ui, host), [
			("stg", String::from("2")),
			("new", String::from("1")),
			("up", String::from("1")),
		]);
		s.staged = 3;
		s.untracked = 0;
		s.modified = 4;
		part.sync(ui, Some(&s));
		assert_eq!(ui.children(host), before.as_slice());
		assert_eq!(shown(ui, host), [
			("mod", String::from("4")),
			("stg", String::from("3")),
			("up", String::from("1")),
		]);
		assert_eq!(
			ui.attr(host, "title").and_then(|t| t.text()).as_deref(),
			Some("main · 4 modified, 3 staged · 1 ahead of origin/main")
		);
		part.sync(ui, None);
		assert_eq!(ui.children(host), before.as_slice());
		assert!(ui.attr(host, "title").is_none());
	}
}
