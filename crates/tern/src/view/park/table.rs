//! The tableau's geometry: where the hand's cards, folders and threads go.
//!
//! Lengths are the hand's own px: the stage's, over the interface's zoom.
//!
//! [`deal`] stands the cards in columns, one a standing ([`Group`]) in
//! [`Group::ALL`]'s order, centered on the stage. A column's cards stand
//! open, one under another, while the stage has room for them. One too
//! tall for it keeps its picked card open and as many more as fit, from
//! its top; the others are shut, each showing its top ([`PITCH`]) above
//! the card after it: its name and its line, or where that is still too
//! tall, its name alone (no pitch between, which would cut the line in
//! half). Past that the column shows the cards around the picked one and
//! counts the rest ([`Column::hidden`]).
//!
//! [`wire`] lays the edit map under the columns: a plug at a column's foot
//! for each of its cards that changed files, a row of folders along the
//! stage's foot, each as near under the plug of the card that changed it
//! most as the row allows, and a thread from every plug to each folder its
//! card changed, as wide as the lines it changed there. The files two cards
//! changed are told in a band under the folders.

use stencil_ui::gfx::Rect;

use super::map::Map;
use crate::view::standing::Group;

/// Room at the stage's sides.
pub(super) const PAD: f32 = 16.0;
/// Space between columns.
const GAP: f32 = 12.0;
/// Room above the columns' heads.
const TOP: f32 = 12.0;
/// A column's head, down to its first card.
pub(super) const HEAD: f32 = 34.0;
/// A column's least and greatest width.
const COLUMN: (f32, f32) = (176.0, 272.0);
/// A shut card's height.
pub(super) const SHUT: f32 = 60.0;
/// How much of a shut card shows above the one after it: its name alone,
/// or its line too.
const PITCH: (f32, f32) = (28.0, 50.0);
/// Space under an open card, before the one after it.
const LEAD: f32 = 8.0;
/// The least height the threads fall through.
const DROP: f32 = 48.0;
/// A folder's greatest width and its height.
const FOLDER: [f32; 2] = [224.0, 72.0];
/// What a folder's checkout adds to its height, where folders say theirs.
const CHECKOUT: f32 = 14.0;
/// Space between folders.
const FOLDER_GAP: f32 = 8.0;
/// The band telling the clashes, and its gap from the folders.
const CLASHES: (f32, f32) = (40.0, 10.0);
/// The keys' line at the stage's foot.
pub(super) const KEYS: f32 = 34.0;
/// Space between a column's plugs.
const PLUG_GAP: f32 = 22.0;
/// A plug's side.
pub(super) const PLUG: f32 = 9.0;
/// Space between the threads leaving one plug.
const STRAND: f32 = 4.0;
/// Changed lines to a px of a thread's width, and its least and greatest.
const WEIGHT: (f32, f32, f32) = (24.0, 2.0, 12.0);

/// A card to place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Entry {
	/// Its pane.
	pub pane:   u64,
	/// Its column.
	pub group:  Group,
	/// Its height when open.
	pub height: f32,
	/// It changed files: it has a plug.
	pub edits:  bool,
}

/// Where a card stands.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Slot {
	/// Its box's left.
	pub left:   f32,
	/// Its top.
	pub top:    f32,
	/// Its height: its own when open, [`SHUT`] otherwise.
	pub height: f32,
	/// It is open: its column's picked card, or one it has room for.
	pub open:   bool,
	/// It shows: a crowded column leaves out cards far from the picked one.
	pub shown:  bool,
}

/// One standing's column.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Column {
	/// Its left; a narrow stage leaves out ([`Self::shown`]) empty columns.
	pub left:   f32,
	/// It has a place on the stage.
	pub shown:  bool,
	/// How many cards it holds.
	pub cards:  usize,
	/// How many of them a crowded column leaves out.
	pub hidden: usize,
	/// Where its last card ends.
	pub foot:   f32,
}

/// The cards' places.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Table {
	/// A column's width, and a card's.
	pub width:   f32,
	/// The columns, in [`Group::ALL`]'s order.
	pub columns: [Column; 5],
	/// Each card's place, in the order given.
	pub slots:   Vec<Slot>,
}

/// How tall `map`'s folders stand: a line more where they say which
/// checkout each is in ([`Map::mixed`]).
fn folder_height(map: &Map) -> f32 {
	if map.mixed() {
		FOLDER[1] + CHECKOUT
	} else {
		FOLDER[1]
	}
}

/// The height the edit map `map` takes at the stage's foot, the keys' line
/// included.
pub(super) fn reserve(map: &Map) -> f32 {
	let folders = if map.folders.is_empty() {
		0.0
	} else {
		folder_height(map) + DROP
	};
	let clashes = if map.clashes.is_empty() {
		0.0
	} else {
		CLASHES.0 + CLASHES.1
	};
	KEYS + folders + clashes
}

/// Which columns a stage `wide` px shows for `counts` cards a standing, and
/// how wide each is: every standing's while five fit at their least width,
/// else those with cards.
pub(super) fn columns(wide: f32, counts: [usize; 5]) -> ([bool; 5], f32) {
	#[expect(clippy::cast_precision_loss, reason = "a handful of columns")]
	let room = |n: usize| (wide - 2.0 * PAD - GAP * (n.max(1) - 1) as f32) / n.max(1) as f32;
	let all = room(5) >= COLUMN.0;
	let shown = counts.map(|n| all || n > 0);
	let n = shown.iter().filter(|&&s| s).count();
	(shown, room(n).clamp(0.0, COLUMN.1))
}

/// Stands `entries` (in the columns' order, each column's cards in theirs)
/// on a `stage` px stage whose foot keeps `reserve` px; `picked` names the
/// card each column opens whatever its room (none, or one not there: its
/// first).
pub(super) fn deal(
	stage: [f32; 2],
	entries: &[Entry],
	picked: [Option<u64>; 5],
	reserve: f32,
) -> Table {
	let [w, h] = stage;
	let counts = Group::ALL.map(|g| entries.iter().filter(|e| e.group == g).count());
	let (shown, width) = columns(w, counts);
	let n = shown.iter().filter(|&&s| s).count();
	#[expect(clippy::cast_precision_loss, reason = "a handful of columns")]
	let span = n as f32 * width + GAP * (n.max(1) - 1) as f32;
	let top = TOP + HEAD;
	let floor = (h - reserve).max(top);
	let mut table = Table { width, slots: vec![Slot::default(); entries.len()], ..Table::default() };
	let mut left = (w - span) / 2.0;
	for (g, group) in Group::ALL.into_iter().enumerate() {
		let column = &mut table.columns[g];
		*column = Column { left, shown: shown[g], cards: counts[g], hidden: 0, foot: top };
		if !shown[g] {
			continue;
		}
		let cards: Vec<usize> = (0..entries.len())
			.filter(|&i| entries[i].group == group)
			.collect();
		if !cards.is_empty() {
			let at = cards
				.iter()
				.position(|&i| Some(entries[i].pane) == picked[g])
				.unwrap_or(0);
			let (hidden, foot) = stack(&mut table.slots, &cards, at, entries, [left, top, floor]);
			let column = &mut table.columns[g];
			column.hidden = hidden;
			column.foot = foot;
		}
		left += width + GAP;
	}
	table
}

/// Stands one column's `cards` (indexes into `entries` and `slots`) from
/// `top` down to `floor` at most: its card `at` open, and every other the
/// column has room for, from its top; returns how many it leaves out and
/// where its last card ends.
fn stack(
	slots: &mut [Slot],
	cards: &[usize],
	at: usize,
	entries: &[Entry],
	[left, top, floor]: [f32; 3],
) -> (usize, f32) {
	let own = |i: usize| entries[cards[i]].height;
	// How far card `i` of those ending with `to` pushes the next one down,
	// or how tall it stands as the last: an open card keeps its height, a
	// shut one shows its top (`pitch`) above the card after it.
	let step = |open: &[bool], i: usize, to: usize, pitch: f32| match (open[i], i == to) {
		(true, true) => own(i),
		(true, false) => own(i) + LEAD,
		(false, true) => SHUT,
		(false, false) => pitch,
	};
	let tall = |open: &[bool], from: usize, to: usize, pitch: f32| -> f32 {
		(from..=to).map(|i| step(open, i, to, pitch)).sum()
	};
	let last = cards.len() - 1;
	let room = floor - top;
	let mut open = vec![false; cards.len()];
	open[at] = true;
	// The shut cards show their lines where the column fits so, else their
	// names alone.
	let pitch = if tall(&open, 0, last, PITCH.1) <= room {
		PITCH.1
	} else {
		PITCH.0
	};
	for i in 0..=last {
		if !open[i] {
			open[i] = true;
			open[i] = tall(&open, 0, last, pitch) <= room;
		}
	}
	// Still too tall: the cards around the open one, the ones after it
	// first.
	let (mut from, mut to) = (0, last);
	if tall(&open, from, to, pitch) > room {
		(from, to) = (at, at);
		loop {
			let down = to < last && tall(&open, from, to + 1, pitch) <= room;
			if down {
				to += 1;
			}
			let up = from > 0 && tall(&open, from - 1, to, pitch) <= room;
			if up {
				from -= 1;
			}
			if !down && !up {
				break;
			}
		}
	}
	let mut y = top;
	for (i, &card) in cards.iter().enumerate() {
		let shown = (from..=to).contains(&i);
		let height = if open[i] { own(i) } else { SHUT };
		slots[card] = Slot { left, top: y, height, open: open[i], shown };
		if shown {
			y += step(&open, i, to, pitch);
		}
	}
	(cards.len() - (to - from + 1), y)
}

/// A card's plug at its column's foot: where its threads leave.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Plug {
	/// The card's pane.
	pub pane: u64,
	/// Its center.
	pub at:   [f32; 2],
}

/// A thread from a card's plug to a folder it changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Thread {
	/// The card's pane.
	pub pane:   u64,
	/// The folder, among the map's.
	pub folder: usize,
	/// Where it leaves the plug.
	pub from:   [f32; 2],
	/// Where it meets the folder's top.
	pub to:     [f32; 2],
	/// Its width.
	pub width:  f32,
}

impl Thread {
	/// Its curve as an SVG path: straight down out of the plug, straight
	/// down into the folder.
	pub fn path(&self) -> String {
		let ([x0, y0], [x1, y1]) = (self.from, self.to);
		let mid = y0 + (y1 - y0) * 0.55;
		format!("M{x0:.1} {y0:.1}C{x0:.1} {mid:.1} {x1:.1} {mid:.1} {x1:.1} {y1:.1}")
	}
}

/// The edit map's places.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Wiring {
	/// Each of the map's folders' box, in the map's order.
	pub folders: Vec<Rect>,
	/// The plugs.
	pub plugs:   Vec<Plug>,
	/// The threads.
	pub threads: Vec<Thread>,
	/// The clashes' band, when two cards changed one file.
	pub clashes: Option<Rect>,
}

/// Lays `map` out under `table` on a `stage` px stage, for the cards
/// `entries` placed there.
#[expect(clippy::cast_precision_loss, reason = "a handful of folders and plugs")]
pub(super) fn wire(stage: [f32; 2], entries: &[Entry], table: &Table, map: &Map) -> Wiring {
	if map.folders.is_empty() {
		return Wiring::default();
	}
	let [w, h] = stage;
	let clashes = (!map.clashes.is_empty())
		.then(|| Rect::new(PAD, h - KEYS - CLASHES.0, (w - 2.0 * PAD).max(0.0), CLASHES.0));
	let top = h - reserve(map) + DROP;
	let mut plugs = Vec::new();
	for (g, column) in table.columns.iter().enumerate() {
		let cards: Vec<&Entry> = entries
			.iter()
			.filter(|e| e.group.index() == g && e.edits)
			.collect();
		let center = column.left + table.width / 2.0;
		let first = center - (cards.len().max(1) - 1) as f32 * PLUG_GAP / 2.0;
		plugs.extend(cards.iter().enumerate().map(|(j, card)| Plug {
			pane: card.pane,
			at:   [first + j as f32 * PLUG_GAP, column.foot],
		}));
	}
	let plug = |pane: u64| plugs.iter().find(|p| p.pane == pane).map(|p| p.at);
	// Each folder wants to sit under the plug of the card that changed it
	// most; the row keeps that order and parts those that would overlap.
	let n = map.folders.len();
	let width = ((w - 2.0 * PAD - FOLDER_GAP * (n - 1) as f32) / n as f32).clamp(0.0, FOLDER[0]);
	let anchor = |f: usize| {
		map.folders[f]
			.shares
			.first()
			.and_then(|share| plug(share.pane))
			.map_or(w / 2.0, |at| at[0])
	};
	let mut order: Vec<usize> = (0..n).collect();
	order.sort_by(|&a, &b| {
		anchor(a)
			.total_cmp(&anchor(b))
			.then(map.folders[b].lines().cmp(&map.folders[a].lines()))
	});
	let mut lefts: Vec<f32> = order.iter().map(|&f| anchor(f) - width / 2.0).collect();
	let mut least = PAD;
	for left in &mut lefts {
		*left = left.max(least);
		least = *left + width + FOLDER_GAP;
	}
	let mut most = w - PAD - width;
	for left in lefts.iter_mut().rev() {
		*left = left.min(most);
		most = *left - width - FOLDER_GAP;
	}
	let mut folders = vec![Rect::default(); n];
	for (&f, &left) in order.iter().zip(&lefts) {
		folders[f] = Rect::new(left, top, width, folder_height(map));
	}
	// A folder's threads land apart, in their plugs' order.
	let mut threads = Vec::new();
	for (f, folder) in map.folders.iter().enumerate() {
		let mut from: Vec<(u64, [f32; 2], u32)> = folder
			.shares
			.iter()
			.filter_map(|share| Some((share.pane, plug(share.pane)?, share.lines)))
			.collect();
		from.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
		let parts = (from.len() + 1) as f32;
		for (j, &(pane, at, lines)) in from.iter().enumerate() {
			let x = folders[f].x + width * (j + 1) as f32 / parts;
			threads.push(Thread {
				pane,
				folder: f,
				from: [at[0], at[1] + PLUG / 2.0],
				to: [x, top],
				width: (lines as f32 / WEIGHT.0).clamp(WEIGHT.1, WEIGHT.2),
			});
		}
	}
	// A plug's threads leave side by side, in the order they land.
	for plug in &plugs {
		let mut own: Vec<usize> = (0..threads.len())
			.filter(|&t| threads[t].pane == plug.pane)
			.collect();
		own.sort_by(|&a, &b| threads[a].to[0].total_cmp(&threads[b].to[0]));
		let first = -((own.len().max(1) - 1) as f32) * STRAND / 2.0;
		for (k, &t) in own.iter().enumerate() {
			threads[t].from[0] += (first + k as f32 * STRAND).clamp(-PLUG, PLUG);
		}
	}
	Wiring { folders, plugs, threads, clashes }
}

#[cfg(test)]
mod tests {
	use std::path::{Path, PathBuf};

	use super::{
		super::{
			digest::Edit,
			map::{self, Touch},
		},
		*,
	};

	fn entry(pane: u64, group: Group) -> Entry {
		Entry { pane, group, height: 190.0, edits: false }
	}

	/// Which of `table`'s cards are open.
	fn opens(table: &Table) -> Vec<bool> {
		table.slots.iter().map(|s| s.open).collect()
	}

	#[test]
	fn every_standing_keeps_a_column_on_a_wide_stage() {
		let entries = [entry(1, Group::Waiting), entry(2, Group::Idle)];
		let table = deal([1280.0, 800.0], &entries, [None; 5], KEYS);
		assert!(table.columns.iter().all(|c| c.shown));
		let (first, last) = (table.columns[0], table.columns[4]);
		assert!((first.left - (1280.0 - last.left - table.width)).abs() < 0.01, "centered");
		assert!((COLUMN.0..=COLUMN.1).contains(&table.width));
		assert_eq!(table.slots[0].left, first.left);
		assert_eq!(table.slots[1].left, last.left);
		assert_eq!((table.columns[1].cards, table.columns[1].foot), (0, TOP + HEAD));
	}

	#[test]
	fn a_narrow_stage_shows_only_the_columns_with_cards() {
		let entries = [entry(1, Group::Failed), entry(2, Group::Idle)];
		let table = deal([520.0, 700.0], &entries, [None; 5], KEYS);
		let shown: Vec<bool> = table.columns.iter().map(|c| c.shown).collect();
		assert_eq!(shown, [false, true, false, false, true]);
		assert!((table.width - (520.0 - 2.0 * PAD - GAP) / 2.0).abs() < 0.01);
		assert!(table.slots[0].left < table.slots[1].left);
	}

	#[test]
	fn a_column_with_room_stands_its_cards_open() {
		let entries = [1, 2, 3].map(|pane| entry(pane, Group::Working));
		let top = TOP + HEAD;
		let table = deal([1280.0, 800.0], &entries, [None; 5], KEYS);
		let tops: Vec<f32> = table.slots.iter().map(|s| s.top).collect();
		assert_eq!(tops, [top, top + 190.0 + LEAD, top + 2.0 * (190.0 + LEAD)]);
		assert_eq!(opens(&table), [true; 3]);
		assert_eq!(table.columns[2].foot, top + 3.0 * 190.0 + 2.0 * LEAD);
	}

	#[test]
	fn a_column_short_of_room_shuts_the_cards_it_cannot_open() {
		let entries = [1, 2, 3].map(|pane| entry(pane, Group::Working));
		let top = TOP + HEAD;
		// Room for two open cards and a shut one.
		let room = 2.0 * (190.0 + LEAD) + SHUT;
		let stage = [1280.0, top + room + KEYS];
		// From the top: the first two open, the last shut under them.
		let table = deal(stage, &entries, [None; 5], KEYS);
		assert_eq!(opens(&table), [true, true, false]);
		let tops: Vec<f32> = table.slots.iter().map(|s| s.top).collect();
		assert_eq!(tops, [top, top + 190.0 + LEAD, top + 2.0 * (190.0 + LEAD)]);
		assert_eq!(table.slots[2].height, SHUT);
		assert_eq!(table.columns[2].foot, top + room);
		// The picked card opens whatever the room: the second shuts for it,
		// showing its top above it.
		let picked = [None, None, Some(3), None, None];
		let table = deal(stage, &entries, picked, KEYS);
		assert_eq!(opens(&table), [true, false, true]);
		let tops: Vec<f32> = table.slots.iter().map(|s| s.top).collect();
		assert_eq!(tops, [top, top + 190.0 + LEAD, top + 190.0 + LEAD + PITCH.1]);
		assert_eq!(table.columns[2].foot, top + 190.0 + LEAD + PITCH.1 + 190.0);
	}

	#[test]
	fn a_crowded_column_shows_names_alone_then_leaves_some_out() {
		let top = TOP + HEAD;
		let many = |n: u64| -> Vec<Entry> { (0..n).map(|p| entry(p, Group::Working)).collect() };
		// Six cards in 190 + 150 px: the first open, no room for the shut
		// ones' lines, nor for the last two.
		let stage = [1280.0, top + 190.0 + 150.0 + KEYS];
		let table = deal(stage, &many(6), [None; 5], KEYS);
		assert_eq!(opens(&table), [true, false, false, false, false, false]);
		let shown: Vec<bool> = table.slots.iter().map(|s| s.shown).collect();
		assert_eq!(shown, [true, true, true, true, false, false]);
		assert_eq!(table.slots[2].top - table.slots[1].top, PITCH.0);
		assert_eq!(table.columns[2].hidden, 2);
		assert_eq!(table.columns[2].foot, top + 190.0 + LEAD + 2.0 * PITCH.0 + SHUT);
		// Twenty, the last picked: it and the five before it that 150 px
		// hold by their names.
		let picked = [None, None, Some(19), None, None];
		let table = deal(stage, &many(20), picked, KEYS);
		let shown = table.slots.iter().filter(|s| s.shown).count();
		assert_eq!(shown, 6);
		assert_eq!(table.columns[2].hidden, 20 - shown);
		assert!(table.slots[19].shown && table.slots[19].open && !table.slots[0].shown);
		assert!(table.columns[2].foot <= stage[1] - KEYS);
	}

	#[test]
	fn folders_sit_under_the_cards_that_changed_them() {
		let edit =
			|path: &str, lines| Edit { path: PathBuf::from(path), added: lines, removed: 0 };
		let (one, two) = ([edit("/r/session/a.rs", 240), edit("/r/session/s.rs", 60)], [
			edit("/r/docs/a.md", 48),
			edit("/r/session/s.rs", 6),
		]);
		let root = Path::new("/r");
		let touches = [Touch { pane: 1, root, edits: &one }, Touch { pane: 2, root, edits: &two }];
		let map = map::map(&touches, 6);
		let stage = [1280.0, 800.0];
		let entries = [
			Entry { edits: true, ..entry(1, Group::Waiting) },
			Entry { edits: true, ..entry(2, Group::Idle) },
			entry(3, Group::Idle),
		];
		let table = deal(stage, &entries, [None; 5], reserve(&map));
		let wiring = wire(stage, &entries, &table, &map);
		// One plug a card with edits, at its column's foot.
		let plugs: Vec<u64> = wiring.plugs.iter().map(|p| p.pane).collect();
		assert_eq!(plugs, [1, 2]);
		assert_eq!(wiring.plugs[0].at[1], table.columns[0].foot);
		// session/ under the first column, docs/ under the last.
		let (session, docs) = (wiring.folders[0], wiring.folders[1]);
		assert_eq!((map.folders[0].dir.as_str(), map.folders[1].dir.as_str()), ("session/", "docs/"));
		assert!((session.x + session.w / 2.0 - wiring.plugs[0].at[0]).abs() < 0.01);
		assert!((docs.x + docs.w / 2.0 - wiring.plugs[1].at[0]).abs() < 0.01);
		assert!(docs.x + docs.w <= stage[0] - PAD + 0.01);
		assert_eq!(session.y + session.h + CLASHES.1 + CLASHES.0 + KEYS, stage[1]);
		assert!(session.y - table.columns[0].foot >= DROP, "the threads have room to fall");
		// A thread a card and folder; the heavier one is wider, and the two
		// into session/ land apart, in their plugs' order.
		assert_eq!(wiring.threads.len(), 3);
		let into: Vec<&Thread> = wiring.threads.iter().filter(|t| t.folder == 0).collect();
		assert_eq!((into[0].pane, into[1].pane), (1, 2));
		assert!(into[0].to[0] < into[1].to[0]);
		assert_eq!((into[0].width, into[1].width), (WEIGHT.2, WEIGHT.1));
		assert!(wiring.clashes.is_some());
		assert_eq!(wire(stage, &entries, &table, &Map::default()), Wiring::default());
	}

	#[test]
	fn a_row_too_full_parts_its_folders_inside_the_stage() {
		let edits: Vec<Edit> = (0..6)
			.map(|i| Edit {
				path:    PathBuf::from(format!("/r/d{i}/a.rs")),
				added:   10 + i,
				removed: 0,
			})
			.collect();
		let map = map::map(&[Touch { pane: 1, root: Path::new("/r"), edits: &edits }], 6);
		let stage = [900.0, 700.0];
		let entries = [Entry { edits: true, ..entry(1, Group::Waiting) }];
		let table = deal(stage, &entries, [None; 5], reserve(&map));
		let wiring = wire(stage, &entries, &table, &map);
		let mut boxes = wiring.folders;
		boxes.sort_by(|a, b| a.x.total_cmp(&b.x));
		assert!(boxes[0].x >= PAD - 0.01 && boxes[5].x + boxes[5].w <= stage[0] - PAD + 0.01);
		assert!(boxes.is_sorted_by(|a, b| a.x + a.w + FOLDER_GAP <= b.x + 0.01));
	}
}
