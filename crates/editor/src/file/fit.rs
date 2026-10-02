//! How a file block's toolbar gives way to a narrow block, one step at a
//! time: the directory drops whole folders from its middle (`/…/files/`),
//! then the facts (`Ln 12, Col 4`, `1920 × 1080`) hide, the directory
//! shortens to nothing, back/forward hide, and the mode control folds into
//! one toggle button. The file name ellipsizes last (CSS), so the mode
//! control and `⋯` never leave the bar.
//!
//! The parts' natural widths are measured once per content change (one
//! forced layout with every part shown, [`measure`]); after that a resize
//! costs a compare and, when the room changed, picking the directory's
//! text ([`shorten`]) and at most three class toggles.

use std::borrow::Cow;

use stencil_ui::{NodeId, Ui};

/// The mono face's advance (Berkeley Mono, em): paths and facts are mono,
/// so their widths follow from their length without a layout.
const MONO_ADV: f32 = 0.5968;
/// A cell of the facts (11px, `.ed-facts` in `file.css`).
const FACT_CELL: f32 = 11.0 * MONO_ADV;
/// A cell of the location (12px, `.ed-loc` in `file.css`).
const LOC_CELL: f32 = 12.0 * MONO_ADV;
/// The directory's text stands in for the path's elided middle.
const GAP: &str = "…/";

/// How far the toolbar gives way, least first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
	/// Everything shows.
	#[default]
	Whole,
	/// The facts hide (`no-facts`).
	NoFacts,
	/// Back and forward hide too (`no-nav`).
	NoNav,
	/// The mode control folds into its toggle (`compact-mode`).
	Compact,
}

impl Step {
	/// Every step, least giving way first.
	const ALL: [Self; 4] = [Self::Whole, Self::NoFacts, Self::NoNav, Self::Compact];

	/// Sets the toolbar's classes for this step.
	pub fn apply<A: 'static>(self, ui: &mut Ui<A>, bar: NodeId) {
		ui.toggle_class(bar, "no-facts", self != Self::Whole);
		ui.toggle_class(bar, "no-nav", matches!(self, Self::NoNav | Self::Compact));
		ui.toggle_class(bar, "compact-mode", self == Self::Compact);
	}
}

/// The toolbar's parts [`measure`] reads.
pub struct Parts {
	/// `.ed-bar`.
	pub bar:    NodeId,
	/// The back button (forward follows it).
	pub back:   NodeId,
	/// `.ed-loc`.
	pub loc:    NodeId,
	/// `.ed-loc-dir`, the directory as shown.
	pub dir:    NodeId,
	/// `.ed-facts`.
	pub facts:  NodeId,
	/// `.ed-modes`, the mode control's slot.
	pub modes:  NodeId,
	/// `.ed-mode-t`, the folded mode control.
	pub toggle: NodeId,
	/// `⋯`, the bar's last part.
	pub more:   NodeId,
}

/// The toolbar's natural widths in the bar's CSS px (unzoomed), each part
/// with the gap after it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Widths {
	/// What never gives way: the padding, the location without its
	/// directory, the chips, the view's tools and `⋯`.
	pub rest:    f32,
	/// The directory at its shortest before the facts hide: `…/` and its
	/// last folder (the whole directory when that is shorter).
	pub tail:    f32,
	/// The facts, as measured.
	pub facts:   f32,
	/// The facts' length (mono cells) when measured.
	pub cells:   usize,
	/// Back and forward.
	pub nav:     f32,
	/// The mode control.
	pub modes:   f32,
	/// The mode control folded into its toggle.
	pub compact: f32,
}

/// How the toolbar fits a room: its step and the directory's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fit<'a> {
	/// How far it gives way.
	pub step: Step,
	/// The directory as shown ([`shorten`]).
	pub dir:  Cow<'a, str>,
}

impl Widths {
	/// The width the toolbar needs at `step`, the directory aside, with
	/// facts `facts` wide.
	fn base(&self, step: Step, facts: f32) -> f32 {
		match step {
			Step::Whole => self.rest + facts + self.nav + self.modes,
			Step::NoFacts => self.rest + self.nav + self.modes,
			Step::NoNav => self.rest + self.modes,
			Step::Compact => self.rest + self.compact,
		}
	}

	/// The least giving way that fits `room` with facts `cells` long, and
	/// directory `dir` shortened to the room left.
	pub fn fit<'a>(&self, room: f32, cells: usize, dir: &'a str) -> Fit<'a> {
		// Facts of another length than measured: their width follows from
		// the difference (an empty slot has no box, measured or not).
		#[expect(clippy::cast_precision_loss, reason = "a few dozen cells")]
		let facts = if self.facts > 0.0 && cells > 0 {
			(self.facts + (cells as f32 - self.cells as f32) * FACT_CELL).max(0.0)
		} else {
			0.0
		};
		// Whole keeps the directory's last folder; the later steps may
		// shorten it to nothing.
		let need =
			|step: Step| self.base(step, facts) + if step == Step::Whole { self.tail } else { 0.0 };
		let step = Step::ALL
			.into_iter()
			.find(|&step| need(step) <= room + 0.5)
			.unwrap_or(Step::Compact);
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "whole cells, clamped"
		)]
		let fits = ((room - self.base(step, facts) + 0.01) / LOC_CELL)
			.floor()
			.max(0.0) as usize;
		Fit { step, dir: shorten(dir, fits) }
	}
}

/// The width of the directory `dir` at its shortest before the facts hide
/// ([`Widths::tail`]).
pub fn tail(dir: &str) -> f32 {
	let (_, folders) = split(dir);
	let last = folders.last().map_or(0, |f| cells(f));
	#[expect(clippy::cast_precision_loss, reason = "a path's cells")]
	let tail = cells(dir).min(cells(GAP) + last) as f32;
	tail * LOC_CELL
}

/// Directory `dir` (ending in `/`) in at most `fits` mono cells, cut only
/// between folders: whole, else its anchor (`/`, `~/`), as many leading
/// folders as fit after the last folder, `…/` for the rest and the last
/// folders (the last first). Short of room: `…/` and the last folder, then
/// `…/`, then nothing. Never a partial folder.
pub fn shorten(dir: &str, fits: usize) -> Cow<'_, str> {
	if cells(dir) <= fits {
		return Cow::Borrowed(dir);
	}
	let (anchor, folders) = split(dir);
	let n = folders.len();
	let gap = cells(GAP);
	let Some(&last) = folders.last() else {
		return Cow::Borrowed(if gap <= fits { GAP } else { "" });
	};
	let mut used = cells(anchor) + gap + cells(last);
	if used > fits {
		return if gap + cells(last) <= fits {
			Cow::Owned(format!("{GAP}{last}"))
		} else if gap <= fits {
			Cow::Borrowed(GAP)
		} else {
			Cow::Borrowed("")
		};
	}
	// The folders shown: `lead` from the start, `trail` from the end.
	let (mut lead, mut trail) = (0, 1);
	while lead + trail < n && used + cells(folders[lead]) <= fits {
		used += cells(folders[lead]);
		lead += 1;
	}
	while lead + trail < n && used + cells(folders[n - 1 - trail]) <= fits {
		used += cells(folders[n - 1 - trail]);
		trail += 1;
	}
	let mut out = String::with_capacity(dir.len());
	out.push_str(anchor);
	folders[..lead].iter().for_each(|f| out.push_str(f));
	out.push_str(GAP);
	folders[n - trail..].iter().for_each(|f| out.push_str(f));
	Cow::Owned(out)
}

/// Directory `dir` as its anchor (`/`, `~/` or nothing) and its folders,
/// each with its trailing `/` (`/work/src/` → `/`, [`work/`, `src/`]).
fn split(dir: &str) -> (&str, Vec<&str>) {
	let anchor = if dir.starts_with("~/") {
		"~/"
	} else if dir.starts_with('/') {
		"/"
	} else {
		""
	};
	let rest = &dir[anchor.len()..];
	let folders = rest.split_inclusive('/').filter(|f| *f != "/").collect();
	(anchor, folders)
}

/// How many monospace cells `text` takes (wide characters take two).
fn cells(text: &str) -> usize {
	xutf::width_str(text)
}

/// Measures the toolbar's parts, all shown at their natural widths (the
/// `measure` class, `file.css`; one forced layout); `None` while the bar
/// is not laid out. The caller resets the step classes first.
pub fn measure<A: 'static>(ui: &mut Ui<A>, p: &Parts, dir: &str) -> Option<Widths> {
	ui.add_class(p.bar, "measure");
	ui.flush();
	let widths = read(ui, p, dir);
	ui.remove_class(p.bar, "measure");
	widths
}

/// Reads the widths off the measuring layout, in the bar's CSS px (window
/// px over its `zoom`, so they hold at any zoom).
fn read<A: 'static>(ui: &Ui<A>, p: &Parts, dir: &str) -> Option<Widths> {
	let has = |n: NodeId| ui.node(n).layout.has_box;
	if !has(p.bar) || !has(p.loc) || !has(p.more) {
		return None;
	}
	let z = ui.node(p.bar).style.computed.zoom();
	let x = |n: NodeId| ui.offset_in(n, p.bar)[0] / z;
	let w = |n: NodeId| if has(n) { ui.box_size(n)[0] / z } else { 0.0 };
	// A part runs from its left edge to the next shown part's (the gap
	// between them goes with it).
	let span = |part: NodeId, next: &[NodeId]| {
		if !has(part) {
			return 0.0;
		}
		next
			.iter()
			.copied()
			.find(|&n| has(n))
			.map_or_else(|| w(part), |n| x(n) - x(part))
	};
	let nav = if has(p.back) {
		x(p.loc) - x(p.back)
	} else {
		0.0
	};
	let facts = span(p.facts, &[p.modes, p.toggle, p.more]);
	let modes = span(p.modes, &[p.toggle, p.more]);
	let compact = span(p.toggle, &[p.more]);
	let l = &ui.node(p.bar).layout;
	let whole = x(p.more) + w(p.more) + (l.padding[1] + l.border[1]) / z;
	Some(Widths {
		rest: whole - nav - facts - modes - compact - w(p.dir),
		tail: tail(dir),
		facts,
		cells: 0,
		nav,
		modes,
		compact,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A bar with 200 px that never give way, 90 px facts of 12 cells,
	/// 56 px of history buttons, a 140 px mode control and a 30 px toggle.
	const W: Widths = Widths {
		rest:    200.0,
		tail:    0.0,
		facts:   90.0,
		cells:   12,
		nav:     56.0,
		modes:   140.0,
		compact: 30.0,
	};
	/// `/work/src/tern/files/`: 21 cells; `…/files/` is 8.
	const DIR: &str = "/work/src/tern/files/";

	fn px(cells: usize) -> f32 {
		#[expect(clippy::cast_precision_loss, reason = "a few cells")]
		let cells = cells as f32;
		cells * LOC_CELL
	}

	#[test]
	fn gives_way_facts_then_history_then_the_mode_control() {
		let w = Widths { tail: tail(DIR), ..W };
		let whole = 486.0 + px(8);
		assert_eq!(w.fit(whole, 12, DIR).step, Step::Whole);
		assert_eq!(w.fit(whole - 1.0, 12, DIR).step, Step::NoFacts);
		assert_eq!(w.fit(396.0, 12, DIR).step, Step::NoFacts);
		assert_eq!(w.fit(395.0, 12, DIR).step, Step::NoNav);
		assert_eq!(w.fit(340.0, 12, DIR).step, Step::NoNav);
		assert_eq!(w.fit(339.0, 12, DIR).step, Step::Compact);
		// Narrower still, the toggle stays (the name ellipsizes).
		assert_eq!(w.fit(100.0, 12, DIR).step, Step::Compact);
	}

	#[test]
	fn facts_follow_their_length() {
		// Four cells shorter: the facts fit ~26 px sooner.
		assert_eq!(W.fit(460.0, 8, "").step, Step::Whole);
		assert_eq!(W.fit(460.0, 12, "").step, Step::NoFacts);
		// No facts: nothing to hide first.
		let none = Widths { facts: 0.0, cells: 0, ..W };
		assert_eq!(none.fit(396.0, 0, "").step, Step::Whole);
	}

	#[test]
	fn the_directory_takes_the_room_left() {
		let w = Widths { tail: tail(DIR), ..W };
		// Past the facts' step, what is left of the room goes to the
		// directory, cut between folders.
		assert_eq!(w.fit(396.0 + px(14), 12, DIR), Fit {
			step: Step::NoFacts,
			dir:  "/work/…/files/".into(),
		});
		assert_eq!(w.fit(396.0 + px(12), 12, DIR), Fit {
			step: Step::NoFacts,
			dir:  "/…/files/".into(),
		});
	}

	#[test]
	fn directories_lose_whole_folders_from_the_middle() {
		assert_eq!(shorten(DIR, 21), DIR);
		// The anchor and the last folder, then leading folders, then more
		// trailing ones.
		assert_eq!(shorten(DIR, 20), "/work/src/…/files/");
		assert_eq!(shorten(DIR, 17), "/work/…/files/");
		assert_eq!(shorten(DIR, 13), "/…/files/");
		assert_eq!(shorten("/a/bb/cccc/dd/", 13), "/a/bb/…/dd/");
		assert_eq!(shorten("/aaaaaa/b/cc/", 11), "/…/b/cc/");
		// Short of room: `…/` and the last folder, `…/`, nothing.
		assert_eq!(shorten(DIR, 8), "…/files/");
		assert_eq!(shorten(DIR, 7), "…/");
		assert_eq!(shorten(DIR, 1), "");
		assert_eq!(shorten("~/src/tern/files/", 11), "~/…/files/");
		// A single folder is never cut inside.
		assert_eq!(shorten("~/files/", 5), "…/");
	}
}
