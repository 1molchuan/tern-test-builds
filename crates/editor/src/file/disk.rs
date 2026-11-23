//! The phone's disk card: while a finger drives the view
//! ([`FileView::set_touch`]), the conflict and deleted bars become one card
//! under the top bar.
//!
//! DOM: `<div class="ed-disk-card" role="alert">` in `.ed-bars`: a warn
//! icon, the title (`Changed on disk since you edited it`, `Deleted on
//! disk`), a line saying what changed and where (`Line 26 changed there.
//! Your edit to line 120 stays until you choose.`, from the disk version's
//! hunks once the host hands it over: [`FileView::disk_version`]), then
//! 44pt pills: Compare · Keep mine · **Use disk** (deleted: Close · **Save
//! to recreate**).

use std::ops::Range;

use stencil_code::{Document, work::Handle};
use stencil_icons::Icon;
use stencil_textbuf::Rope;
use stencil_ui::{NodeId, Ui, ui};

use super::{Bar, FileView};
use crate::{FileAction, compare::Hunk, host::EditorHost};

/// The card's state (a field of [`FileView`]).
#[derive(Default)]
pub(super) struct DiskCard {
	/// The bar the card shows, while it does.
	shown:    Option<Bar>,
	/// `.ed-dc-d`: what changed and where.
	note:     Option<NodeId>,
	/// The description, once the disk version was compared.
	text:     Option<String>,
	/// The disk version asked for (the host's key: its content hash).
	asked:    Option<u64>,
	/// The comparison running, and the caret's line then.
	diff:     Option<(Handle<Vec<Hunk>>, Option<usize>)>,
	/// The card appeared since the host last asked
	/// ([`FileView::take_disk_card_appeared`]).
	appeared: bool,
}

/// `lines` (0-based, of your text) as a place in a sentence.
fn place(lines: &Range<usize>) -> String {
	match lines.len() {
		0 => format!("after line {}", lines.start),
		1 => format!("line {}", lines.start + 1),
		_ => format!("lines {}–{}", lines.start + 1, lines.end),
	}
}

/// Capitalizes a sentence's first letter.
fn capital(s: &str) -> String {
	let mut chars = s.chars();
	chars
		.next()
		.map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// What the card says about `hunks` (the disk version against your text):
/// the hunk at the caret's line `caret` is your edit, the others changed
/// on disk.
pub fn describe(hunks: &[Hunk], caret: Option<usize>) -> String {
	if hunks.is_empty() {
		return String::from("The disk's text is the same as yours now.");
	}
	let at_caret = |h: &&Hunk| {
		caret.is_some_and(|c| h.mine.contains(&c) || h.mine.start == c || h.mine.end == c)
	};
	let yours = hunks.iter().find(at_caret);
	let theirs: Vec<&Hunk> = hunks
		.iter()
		.filter(|h| yours.is_none_or(|y| !std::ptr::eq(*h, y)))
		.collect();
	let there = match theirs.as_slice() {
		[] => String::new(),
		[h] => format!("{} changed there. ", capital(&place(&h.mine))),
		[a, b] => format!("{} and {} changed there. ", capital(&place(&a.mine)), place(&b.mine)),
		[first, ..] => {
			format!("{} places changed there, from {}. ", theirs.len(), place(&first.mine))
		},
	};
	let mine = yours.map_or_else(
		|| String::from("Your text stays until you choose."),
		|h| format!("Your edit to {} stays until you choose.", place(&h.mine)),
	);
	there + &mine
}

impl FileView {
	/// Mounts the touch card for `bar` into `.ed-bars` (`Conflict` and
	/// `Deleted`; false for the others).
	pub(super) fn disk_card<A: EditorHost>(&mut self, ui: &mut Ui<A>, bar: Bar) -> bool {
		let id = self.id;
		let card = &mut self.disk.card;
		if card.shown != Some(bar) {
			card.appeared = bar != Bar::None;
			if !matches!(bar, Bar::Conflict) {
				card.text = None;
				card.asked = None;
				card.diff = None;
			}
		}
		match bar {
			Bar::None => {
				card.shown = None;
				card.note = None;
				return false;
			},
			Bar::Conflict => {
				let note = card
					.text
					.clone()
					.unwrap_or_else(|| String::from("Your text stays until you choose."));
				let r = ui!(ui, self.frame.bars =>
					<div class="ed-disk-card" role="alert">
						<span class="ed-dc-ic"><i:warn/></span>
						<div class="ed-dc-text">
							<div class="ed-dc-t">"Changed on disk since you edited it"</div>
							<div ref=note class="ed-dc-d">{note}</div>
						</div>
						<div class="ed-dc-acts">
							<button class="ed-dc-btn tp-press tp-btn" on:click={move |app: &mut A, _| app.action(id, FileAction::Compare)}>"Compare"</button>
							<button class="ed-dc-btn tp-press tp-btn" on:click={move |app: &mut A, _| app.action(id, FileAction::KeepMine)}>"Keep mine"</button>
							<button class="ed-dc-btn primary tp-press tp-btn" on:click={move |app: &mut A, _| app.action(id, FileAction::UseDisk)}>"Use disk"</button>
						</div>
					</div>
				);
				card.note = Some(r.note);
			},
			Bar::Deleted { dirty } => {
				let note = if dirty {
					"Your text is still here: save it to recreate the file, or close it."
				} else {
					"Save to recreate the file, or close it."
				};
				ui!(ui, self.frame.bars =>
					<div class="ed-disk-card deleted" role="alert">
						<span class="ed-dc-ic"><i:warn/></span>
						<div class="ed-dc-text">
							<div class="ed-dc-t">"Deleted on disk"</div>
							<div class="ed-dc-d">{note}</div>
						</div>
						<div class="ed-dc-acts">
							<button class="ed-dc-btn tp-press tp-btn" on:click={move |app: &mut A, _| app.action(id, FileAction::Close)}>"Close"</button>
							<button class="ed-dc-btn primary tp-press tp-btn" on:click={move |app: &mut A, _| app.action(id, FileAction::Recreate)}>"Save to recreate"</button>
						</div>
					</div>
				);
				card.note = None;
			},
		}
		card.shown = Some(bar);
		true
	}

	/// Whether the disk card shows (a phone's changed or deleted on disk;
	/// the page's subtitle says `⚠ Changed on disk`).
	pub const fn disk_card_shown(&self) -> bool {
		self.touch.on && self.disk.card.shown.is_some()
	}

	/// Whether the card appeared since the last call (the host plays its
	/// warning once, while the page shows).
	pub const fn take_disk_card_appeared(&mut self) -> bool {
		let appeared = self.disk.card.appeared && self.touch.on && self.disk.card.shown.is_some();
		self.disk.card.appeared = false;
		appeared
	}

	/// Whether the changed-on-disk card wants disk version `key` (any key
	/// naming that version: its content hash) to say what changed: true
	/// once per version while it shows. The host then fetches it and hands
	/// it to [`Self::disk_version`].
	pub fn wants_disk_version(&mut self, key: u64) -> bool {
		let card = &mut self.disk.card;
		if !self.touch.on || card.shown != Some(Bar::Conflict) || card.asked == Some(key) {
			return false;
		}
		card.asked = Some(key);
		true
	}

	/// The disk version `disk` (decoded like the buffer) for the card's
	/// description: compares it with `doc` on the work pool.
	pub fn disk_version(&mut self, doc: &Document, disk: &Rope) {
		let caret = self.caret_line(doc);
		let diff = crate::compare::diff(disk.snapshot(), doc.text.snapshot(), &self.waker);
		self.disk.card.diff = Some((diff, caret));
	}

	/// The code view's caret line in `doc` (where you last edited).
	pub(super) fn caret_line(&self, doc: &Document) -> Option<usize> {
		self.views.code.as_ref().map(|code| {
			let head = code.selections().primary().head;
			doc.text.byte_to_line(head.min(doc.text.len()))
		})
	}

	/// While Compare shows: what the page's subtitle says about it
	/// (`disk ≠ yours · 2 differences`).
	pub fn compare_summary(&self) -> Option<String> {
		self
			.views
			.compare
			.as_ref()
			.map(crate::compare::CompareView::summary)
	}

	/// Pulls the comparison into the card; whether frames are needed.
	pub(super) fn tick_disk_card<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		let card = &mut self.disk.card;
		let Some((diff, caret)) = &card.diff else {
			return false;
		};
		let mut got = None;
		let done = diff.drain(|h| got = Some(h));
		if let Some(hunks) = got {
			let text = describe(&hunks, *caret);
			if let Some(note) = card.note.filter(|&n| ui.contains(n)) {
				ui.set_text(note, &text);
			}
			card.text = Some(text);
		}
		if done {
			card.diff = None;
		}
		!done
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn hunk(disk: Range<usize>, mine: Range<usize>) -> Hunk {
		Hunk { disk, mine }
	}

	#[test]
	fn the_card_tells_their_change_from_your_edit() {
		let hunks = [hunk(25..26, 25..26), hunk(119..120, 119..120)];
		assert_eq!(
			describe(&hunks, Some(119)),
			"Line 26 changed there. Your edit to line 120 stays until you choose."
		);
		assert_eq!(
			describe(&hunks, None),
			"Line 26 and line 120 changed there. Your text stays until you choose."
		);
		let many = [hunk(1..2, 1..2), hunk(5..9, 5..9), hunk(20..20, 20..22)];
		assert_eq!(
			describe(&many, Some(22)),
			"Line 2 and lines 6–9 changed there. Your edit to lines 21–22 stays until you choose."
		);
		assert_eq!(
			describe(&many, Some(50)),
			"3 places changed there, from line 2. Your text stays until you choose."
		);
		assert_eq!(describe(&[], Some(3)), "The disk's text is the same as yours now.");
	}
}
