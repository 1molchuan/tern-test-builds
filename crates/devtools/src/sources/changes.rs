//! The Changes drawer: per stylesheet the devtools edited, a unified diff
//! of its original text against the current one (+/− line tints, old and new
//! line numbers), Revert per sheet, Copy all changes, an empty state.
//! Sections are keyed by their texts (`Rc` identity) and rebuilt only when
//! those change.

use std::{fmt::Write as _, rc::Rc};

use stencil_diff::{Hunk, structured_patch_hunks};
use stencil_icons::Icon;
use stencil_kit::Empty;
use stencil_ui::{NodeId, Ui, ui};

use super::Request;
use crate::{
	link::{DrawerTab, Request as LinkRequest},
	view::Front,
};

/// Context lines around each change.
const CONTEXT: u32 = 3;

/// One edited sheet's section.
struct Section {
	/// The sheet.
	name:     String,
	/// Its original text when rendered.
	original: Rc<str>,
	/// Its current text when rendered.
	source:   Rc<str>,
	/// The section element.
	node:     NodeId,
}

/// The mounted drawer pane.
pub(super) struct Drawer {
	/// The section list.
	list:     NodeId,
	/// The summary in the bar.
	count:    NodeId,
	/// Copy all changes.
	copy:     NodeId,
	/// Shown with nothing edited.
	empty:    NodeId,
	/// Rendered sections, in first-edit order.
	sections: Vec<Section>,
	/// The model version rendered.
	seen:     Option<u64>,
}

impl Drawer {
	/// Mounts the drawer into `host`.
	pub(super) fn mount(ui: &mut Ui<Front>, host: NodeId) -> Self {
		let r = ui!(ui, host =>
			<div class="dt-changes">
				<div class="dt-chg-bar">
					<span ref=count class="dt-chg-count"/>
					<span class="dt-fill"/>
					<button ref=copy class="dt-chg-btn" title="Copy all changes as a unified diff"
						aria-label="Copy all changes"
						on:click={|dt: &mut Front, _| copy_all(dt)}><i:copy/><span>"Copy all changes"</span></button>
				</div>
				<div ref=list class="dt-chg-list" role="list" aria-label="Changed stylesheets"/>
				<div ref=empty/>
			</div>
		);
		Empty::<Front>::default()
			.title("No changes")
			.body(
				"Stylesheet edits made in Styles or Sources show here as diffs you can copy or revert.",
			)
			.skin(stencil_kit::EmptySkin {
				root: "dt-chg-empty",
				title: "dt-chg-empty-title",
				..Default::default()
			})
			.mount_into(ui, r.empty);
		Self {
			list:     r.list,
			count:    r.count,
			copy:     r.copy,
			empty:    r.empty,
			sections: Vec::new(),
			seen:     None,
		}
	}
}

/// The edited sheets: name, original and current text, in model order.
fn edited(dt: &Front) -> Vec<(String, Rc<str>, Rc<str>)> {
	dt.model()
		.sources
		.sheets
		.iter()
		.filter_map(|s| {
			let original = s.original.as_ref()?;
			Some((s.name.clone(), Rc::clone(original), Rc::clone(&s.source)))
		})
		.collect()
}

/// Renders the drawer while it shows and the model changed.
pub(super) fn render(dt: &mut Front) {
	if !dt.view().drawer_shows(DrawerTab::Changes) {
		return;
	}
	let version = dt.model().sources.version;
	if dt.panels.sources.changes.seen == Some(version) {
		return;
	}
	dt.panels.sources.changes.seen = Some(version);
	let sheets = edited(dt);
	let Front { ui, panels, .. } = dt;
	let d = &mut panels.sources.changes;
	let mut kept = Vec::with_capacity(sheets.len());
	let mut old = std::mem::take(&mut d.sections);
	for (name, original, source) in sheets {
		let reuse = old.iter().position(|s| {
			s.name == name && Rc::ptr_eq(&s.original, &original) && Rc::ptr_eq(&s.source, &source)
		});
		let section = if let Some(at) = reuse {
			old.remove(at)
		} else {
			let node = section(ui, &name, &original, &source);
			Section { name, original, source, node }
		};
		// Appending in order moves kept sections into place.
		ui.append(d.list, section.node);
		kept.push(section);
	}
	for gone in old {
		ui.remove(gone.node);
	}
	let n = kept.len();
	d.sections = kept;
	let (added, removed) = d.sections.iter().fold((0, 0), |(a, r), s| {
		let (sa, sr) = stats(&s.original, &s.source);
		(a + sa, r + sr)
	});
	let summary = match n {
		0 => String::new(),
		1 => format!("1 stylesheet changed · +{added} −{removed}"),
		n => format!("{n} stylesheets changed · +{added} −{removed}"),
	};
	ui.set_text(d.count, &summary);
	ui.toggle_class(d.empty, "hidden", n > 0);
	ui.toggle_class(d.list, "hidden", n == 0);
	ui.toggle_class(d.copy, "hidden", n == 0);
}

/// Added and removed line counts of `original` → `source`.
fn stats(original: &str, source: &str) -> (usize, usize) {
	structured_patch_hunks(original, source, Some(0))
		.iter()
		.flat_map(|h| &h.lines)
		.fold((0, 0), |(a, r), line| match line.as_bytes().first() {
			Some(b'+') => (a + 1, r),
			Some(b'-') => (a, r + 1),
			_ => (a, r),
		})
}

/// One sheet's section: head (name, counts, Revert) and its diff.
fn section(ui: &mut Ui<Front>, name: &str, original: &str, source: &str) -> NodeId {
	let hunks = structured_patch_hunks(original, source, Some(CONTEXT));
	let (added, removed) = stats(original, source);
	let first = hunks.first().map_or(1, |h| h.new_start.max(1));
	let open_name = name.to_owned();
	let revert_name = name.to_owned();
	let body = ui.body();
	let r = ui!(ui, body =>
		<section class="dt-chg-file" role="listitem" aria-label={name.to_owned()}>
			<div class="dt-chg-head">
				<button class="dt-chg-name" title="Open in Sources"
					on:click={move |dt: &mut Front, _| dt.reveal_source(&open_name, first, 1)}>{name}</button>
				<span class="dt-chg-stat"><span class="add">{format!("+{added}")}</span>" "<span class="del">{format!("−{removed}")}</span></span>
				<span class="dt-fill"/>
				<button class="dt-chg-btn" title="Revert changes to this stylesheet"
					on:click={move |dt: &mut Front, _| {
						dt.send(LinkRequest::Sources(Request::Revert(revert_name.clone())));
					}}><i:revert/><span>"Revert"</span></button>
			</div>
			<div ref=diff class="dt-chg-diff"/>
		</section>
	);
	if hunks.is_empty() {
		ui!(ui, r.diff => <div class="dt-chg-same">"Same text as the original"</div>);
	}
	for hunk in &hunks {
		diff_rows(ui, r.diff, hunk);
	}
	ui.detach(r.root);
	r.root
}

/// A hunk's header row and its line rows under `parent`.
fn diff_rows(ui: &mut Ui<Front>, parent: NodeId, hunk: &Hunk) {
	let header = format!(
		"@@ -{},{} +{},{} @@",
		hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
	);
	ui!(ui, parent => <div class="dt-chg-hunk">{header}</div>);
	let (mut old, mut new) = (hunk.old_start, hunk.new_start);
	for line in &hunk.lines {
		let (sign, text) = line.split_at(line.chars().next().map_or_default(char::len_utf8));
		let (class, old_no, new_no) = match sign {
			"+" => {
				new += 1;
				("add", String::new(), (new - 1).to_string())
			},
			"-" => {
				old += 1;
				("del", (old - 1).to_string(), String::new())
			},
			" " => {
				old += 1;
				new += 1;
				("ctx", (old - 1).to_string(), (new - 1).to_string())
			},
			_ => continue,
		};
		let mark = match class {
			"add" => "+",
			"del" => "−",
			_ => " ",
		};
		let row = ui!(ui, parent =>
			<div class="dt-chg-line">
				<span class="dt-chg-no" aria-hidden="true">{old_no}</span>
				<span class="dt-chg-no" aria-hidden="true">{new_no}</span>
				<span class="dt-chg-sign">{mark}</span>
				<span class="dt-chg-text">{text}</span>
			</div>
		);
		ui.add_class(row.root, class);
	}
}

/// Every edited sheet's changes as one unified diff.
pub(super) fn unified(dt: &Front) -> String {
	let mut out = String::new();
	for (name, original, source) in edited(dt) {
		let hunks = structured_patch_hunks(&original, &source, Some(CONTEXT));
		if hunks.is_empty() {
			continue;
		}
		let _ = writeln!(out, "--- a/{name}\n+++ b/{name}");
		for h in hunks {
			let _ = writeln!(
				out,
				"@@ -{},{} +{},{} @@",
				h.old_start, h.old_lines, h.new_start, h.new_lines
			);
			for line in h.lines {
				out.push_str(&line);
				out.push('\n');
			}
		}
	}
	out
}

/// Copies every change to the clipboard.
fn copy_all(dt: &mut Front) {
	let text = unified(dt);
	if !text.is_empty() {
		dt.copy(text);
	}
}
