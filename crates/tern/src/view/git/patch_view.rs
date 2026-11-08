//! Rendering of patch metadata shared by git views.

use stencil_diff::patch::{Diffstat, HunkHeader};
use stencil_ui::{NodeId, Ui, ui};

/// Whether zero-valued diffstat sides are displayed.
#[derive(Clone, Copy)]
pub(super) enum Zeros {
	/// Display both sides.
	Show,
	/// Omit sides whose count is zero.
	Omit,
}

/// Appends colored diffstat spans to `parent`.
pub(super) fn diffstat<A: 'static>(ui: &mut Ui<A>, parent: NodeId, stat: Diffstat, zeros: Zeros) {
	let text = stat.to_string();
	let Some((added, removed)) = text.split_once(' ') else {
		return;
	};
	if stat.added != 0 || matches!(zeros, Zeros::Show) {
		ui!(ui, parent => <span class="a">{added.to_owned()}</span>);
	}
	if stat.removed != 0 || matches!(zeros, Zeros::Show) {
		ui!(ui, parent => <span class="d">{removed.to_owned()}</span>);
	}
}

/// Splits a parsed header into its formatted ranges and section.
pub(super) fn hunk_header(header: &str) -> (String, &str) {
	let Some(mut parsed) = HunkHeader::parse(header) else {
		return (header.to_owned(), "");
	};
	let section = parsed.section.unwrap_or("");
	parsed.section = None;
	(parsed.to_string(), section)
}
