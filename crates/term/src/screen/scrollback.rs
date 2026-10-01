//! The scrollback's storage: a hot tail of recent lines kept as they are and
//! cold pages of older lines kept packed ([`super::pack`]) and deflated, on
//! the packer thread ([`super::packer`]).
//!
//! A [`Line`] costs a few dozen bytes a cell in memory; a packed page of
//! ordinary output costs well under one, so a long scrollback stays small.
//! Reading a cold line (scrolling back, searching, selecting) unpacks its
//! page once and keeps it unpacked until the next page is sealed; changing
//! a cold line (marks, hyperlink renumbering) unpacks it for good until it
//! is sealed again. Every page holds [`PAGE`] lines; the first may have
//! lost its oldest ones to the scrollback limit (`skip`). A page also notes
//! which of its lines anchor surfaces, so lines leave through
//! [`Scrollback::drop_front`] without being unpacked.

use std::{cell::OnceCell, collections::VecDeque};

use super::{
	pack::{self, Corrupt, Reader, Writer},
	packer::Packed,
};
use crate::{
	cell::{Cell, Line},
	surface::SurfaceId,
};

/// Lines per cold page.
pub(crate) const PAGE: usize = 128;
/// Recent lines kept unpacked (the tail holds up to `HOT + PAGE`).
const HOT: usize = 128;

/// A cold page.
#[derive(Clone, Debug, Default)]
struct Page {
	/// The packed lines; `None` once they changed while unpacked.
	packed:  Option<Packed>,
	/// The unpacked lines, while someone looks at them.
	lines:   OnceCell<Vec<Line>>,
	/// The packed lines' surface anchors (line index, surface); `None` when
	/// unknown (a restored page).
	anchors: Option<Box<[(u8, SurfaceId)]>>,
}

impl Page {
	/// A page packing `lines`.
	fn new(lines: Vec<Line>) -> Self {
		let anchors = Some(anchors(&lines));
		Self { packed: Some(Packed::lines(lines)), lines: OnceCell::new(), anchors }
	}

	/// The surface line `index` anchors, unpacking only a page whose anchors
	/// are unknown.
	fn anchor(&self, index: usize) -> Option<SurfaceId> {
		match (self.lines.get(), &self.anchors) {
			(None, Some(anchors)) => anchors
				.iter()
				.find(|(at, _)| usize::from(*at) == index)
				.map(|(_, key)| *key),
			_ => self.lines()[index].surface,
		}
	}

	/// The page's lines, unpacked on first use. A page that fails to
	/// unpack (a corrupt snapshot) reads as blank lines.
	fn lines(&self) -> &[Line] {
		self.lines.get_or_init(|| {
			self
				.packed
				.as_ref()
				.and_then(|p| pack::unpack_lines(p.bytes()).ok())
				.filter(|lines| lines.len() == PAGE)
				.unwrap_or_else(|| vec![Line::default(); PAGE])
		})
	}

	/// The lines, unpacked for changing.
	fn lines_mut(&mut self) -> &mut Vec<Line> {
		self.lines();
		self.packed = None;
		self.lines.get_mut().expect("unpacked just now")
	}

	/// Packs changed lines and drops unpacked ones.
	fn seal(&mut self) {
		if let Some(lines) = self.lines.take()
			&& self.packed.is_none()
		{
			*self = Self::new(lines);
		}
	}

	/// The packed bytes, packing changed lines on the way.
	fn packed(&self) -> Box<[u8]> {
		match (&self.packed, self.lines.get()) {
			(Some(packed), _) => packed.bytes().into(),
			(None, Some(lines)) => pack::pack_lines(lines),
			(None, None) => pack::pack_lines(&[]),
		}
	}
}

/// The surface anchors among `lines`, by index.
fn anchors(lines: &[Line]) -> Box<[(u8, SurfaceId)]> {
	(0u8..)
		.zip(lines)
		.filter_map(|(at, line)| Some((at, line.surface?)))
		.collect()
}

/// Scrollback lines, oldest first (see the module docs).
#[derive(Clone, Debug, Default)]
pub(crate) struct Scrollback {
	/// Cold pages, oldest first.
	pages:  VecDeque<Page>,
	/// Lines of the first page already dropped.
	skip:   usize,
	/// Recent lines, unpacked.
	hot:    VecDeque<Line>,
	/// Blank cell buffers of packed lines, for rows scrolling in
	/// ([`Scrollback::spare`]).
	spares: Vec<Vec<Cell>>,
}

impl Scrollback {
	/// An empty scrollback.
	pub(crate) const fn new() -> Self {
		Self { pages: VecDeque::new(), skip: 0, hot: VecDeque::new(), spares: Vec::new() }
	}

	/// A blank row of `cols` default cells from a packed line's buffer, when
	/// the packer has returned one that wide.
	pub(crate) fn spare(&mut self, cols: usize) -> Option<Vec<Cell>> {
		while let Some(cells) = self.spares.pop() {
			if cells.len() == cols {
				return Some(cells);
			}
		}
		None
	}

	/// Lines in the cold pages.
	fn cold(&self) -> usize {
		(self.pages.len() * PAGE).saturating_sub(self.skip)
	}

	/// Lines kept.
	pub(crate) fn len(&self) -> usize {
		self.cold() + self.hot.len()
	}

	/// Line `index` (0 is the oldest).
	pub(crate) fn get(&self, index: usize) -> Option<&Line> {
		let cold = self.cold();
		if index < cold {
			let at = index + self.skip;
			return self.pages.get(at / PAGE).map(|p| &p.lines()[at % PAGE]);
		}
		self.hot.get(index - cold)
	}

	/// Line `index` for changing; a cold one's page stays unpacked until it
	/// is sealed again.
	pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut Line> {
		let cold = self.cold();
		if index < cold {
			let at = index + self.skip;
			return self
				.pages
				.get_mut(at / PAGE)
				.map(|p| &mut p.lines_mut()[at % PAGE]);
		}
		self.hot.get_mut(index - cold)
	}

	/// Every line, oldest first (cold pages unpack as they are reached).
	pub(crate) fn iter(&self) -> impl Iterator<Item = &Line> {
		(0..self.len()).filter_map(|i| self.get(i))
	}

	/// Appends the newest line, sealing a page once the tail is long.
	pub(crate) fn push_back(&mut self, line: Line) {
		self.hot.push_back(line);
		if self.hot.len() >= HOT + PAGE {
			let page: Vec<Line> = self.hot.drain(..PAGE).collect();
			for p in &mut self.pages {
				p.seal();
				if let Some(packed) = &mut p.packed
					&& let Some(spares) = packed.poll()
				{
					self.spares.extend(spares);
				}
			}
			// The pages in flight return a page's worth each: keep two.
			self.spares.truncate(2 * PAGE);
			self.pages.push_back(Page::new(page));
		}
	}

	/// Removes the oldest line.
	pub(crate) fn pop_front(&mut self) -> Option<Line> {
		if self.pages.is_empty() {
			return self.hot.pop_front();
		}
		let line = self.pages[0].lines()[self.skip].clone();
		self.advance_front();
		Some(line)
	}

	/// Removes the oldest line, returning the surface it anchored: a
	/// [`Scrollback::pop_front`] that unpacks no page for the line itself.
	pub(crate) fn drop_front(&mut self) -> Option<SurfaceId> {
		if self.pages.is_empty() {
			return self.hot.pop_front()?.surface;
		}
		let anchor = self.pages[0].anchor(self.skip);
		self.advance_front();
		anchor
	}

	/// Steps past the first cold page's oldest line.
	fn advance_front(&mut self) {
		self.skip += 1;
		if self.skip == PAGE {
			self.pages.pop_front();
			self.skip = 0;
		}
	}

	/// Removes the newest line.
	pub(crate) fn pop_back(&mut self) -> Option<Line> {
		if self.hot.is_empty()
			&& let Some(mut page) = self.pages.pop_back()
		{
			let skip = if self.pages.is_empty() {
				std::mem::take(&mut self.skip)
			} else {
				0
			};
			let lines = std::mem::take(page.lines_mut());
			self.hot.extend(lines.into_iter().skip(skip));
		}
		self.hot.pop_back()
	}

	/// Forgets every line.
	pub(crate) fn clear(&mut self) {
		self.pages.clear();
		self.skip = 0;
		self.hot.clear();
	}

	/// Takes every line out, oldest first.
	pub(crate) fn take_all(&mut self) -> Vec<Line> {
		let mut out = Vec::with_capacity(self.len());
		let skip = std::mem::take(&mut self.skip);
		for (i, mut page) in std::mem::take(&mut self.pages).into_iter().enumerate() {
			let lines = std::mem::take(page.lines_mut());
			out.extend(lines.into_iter().skip(if i == 0 { skip } else { 0 }));
		}
		out.extend(self.hot.drain(..));
		out
	}

	/// A scrollback holding `lines`, oldest first.
	pub(crate) fn from_lines(lines: Vec<Line>) -> Self {
		let mut out = Self::new();
		for line in lines {
			out.push_back(line);
		}
		out
	}

	/// Runs `f` on every line, oldest first, unpacking cold pages for good
	/// until they are sealed again.
	pub(crate) fn for_each_mut(&mut self, mut f: impl FnMut(&mut Line)) {
		let skip = self.skip;
		for (i, page) in self.pages.iter_mut().enumerate() {
			let from = if i == 0 { skip } else { 0 };
			page.lines_mut()[from..].iter_mut().for_each(&mut f);
		}
		self.hot.iter_mut().for_each(f);
	}

	/// The scrollback as bytes: the cold pages as they are stored, then the
	/// hot tail as one more page (see [`Scrollback::restore`]).
	pub(crate) fn save(&self, w: &mut Writer) {
		w.size(self.skip);
		w.size(self.pages.len());
		for page in &self.pages {
			w.bytes(&page.packed());
		}
		w.size(self.hot.len());
		w.bytes(&pack::pack_lines(&self.hot));
	}

	/// A scrollback [`Scrollback::save`] wrote. Cold pages stay packed until
	/// read.
	pub(crate) fn restore(r: &mut Reader<'_>) -> Result<Self, Corrupt> {
		let skip = r.size()?;
		let count = r.size()?;
		if skip >= PAGE.max(1) && count > 0 {
			return Err(Corrupt);
		}
		let mut pages = VecDeque::with_capacity(count.min(4096));
		for _ in 0..count {
			let packed = Some(Packed::new(Box::from(r.bytes()?)));
			pages.push_back(Page { packed, lines: OnceCell::new(), anchors: None });
		}
		let hot_len = r.size()?;
		let hot = pack::unpack_lines(r.bytes()?)?;
		if hot.len() != hot_len {
			return Err(Corrupt);
		}
		let skip = if count == 0 { 0 } else { skip };
		let mut out = Self { pages, skip, ..Self::new() };
		for line in hot {
			out.push_back(line);
		}
		Ok(out)
	}

	/// Puts `older` before these lines.
	pub(crate) fn prepend(&mut self, mut older: Self) {
		for line in self.take_all() {
			older.push_back(line);
		}
		*self = older;
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::cell::{Cell, Color};

	/// A one-cell line reading `n`'s last digit.
	fn line(n: usize) -> Line {
		let mut l = Line::blank(1, Color::Default);
		l.cells[0] = Cell {
			ch: char::from(b'0' + u8::try_from(n % 10).unwrap_or(0)),
			..Cell::blank(Color::Default)
		};
		l.wrapped = n.is_multiple_of(3);
		l
	}

	#[test]
	fn behaves_like_a_deque_across_page_boundaries() {
		let mut sb = Scrollback::new();
		let mut model: VecDeque<Line> = VecDeque::new();
		for n in 0..(PAGE * 5 + 17) {
			sb.push_back(line(n));
			model.push_back(line(n));
		}
		assert!(sb.pages.len() >= 3, "old lines are paged");
		for _ in 0..(PAGE + 3) {
			assert_eq!(sb.pop_front(), model.pop_front());
		}
		for _ in 0..(HOT + PAGE + 5) {
			assert_eq!(sb.pop_back(), model.pop_back());
		}
		// Reuse a removed tail page's number, modify a cold row, and cross
		// two more seals before saving while packing may still be pending.
		sb.get_mut(7).expect("cold row").cells[0].pen.bg = Color::Indexed(4);
		model[7].cells[0].pen.bg = Color::Indexed(4);
		for n in 0..(HOT + 2 * PAGE) {
			sb.push_back(line(n));
			model.push_back(line(n));
		}
		assert_eq!(sb.len(), model.len());
		for (i, expected) in model.iter().enumerate() {
			assert_eq!(sb.get(i), Some(expected));
		}
		sb.for_each_mut(|l| l.wrapped = true);
		model.iter_mut().for_each(|l| l.wrapped = true);
		let mut w = Writer::default();
		sb.save(&mut w);
		let mut restored = Scrollback::restore(&mut Reader::new(&w.0)).expect("restores");
		assert_eq!(restored.take_all(), Vec::from(model.clone()));
		assert_eq!(sb.take_all(), Vec::from(model));
	}

	#[test]
	fn dropping_reports_the_surfaces_lines_anchored() {
		let total = PAGE * 4;
		let key = |n: usize| SurfaceId::new(u32::try_from(n + 1).unwrap_or(1));
		let mut sb = Scrollback::new();
		for n in 0..total {
			let mut l = line(n);
			l.surface = key(n).filter(|_| n.is_multiple_of(7));
			sb.push_back(l);
		}
		// A cold anchor removed in place, then its page sealed again by more
		// lines arriving.
		sb.get_mut(14).expect("cold line").surface = None;
		let mut w = Writer::default();
		sb.save(&mut w);
		let mut restored = Scrollback::restore(&mut Reader::new(&w.0)).expect("restores");
		let expected: Vec<_> = (0..total)
			.map(|n| key(n).filter(|_| n.is_multiple_of(7) && n != 14))
			.collect();
		for s in [&mut sb, &mut restored] {
			// Decode restored anchors, release that cache at a seal, then
			// cross another complete page before eviction reaches them.
			assert_eq!(s.get(7).expect("cold anchor").surface, key(7));
			for n in 0..(HOT + 2 * PAGE) {
				s.push_back(line(n));
			}
			let dropped: Vec<_> = (0..total).map(|_| s.drop_front()).collect();
			assert_eq!(dropped, expected);
			let remaining: Vec<_> = (0..(HOT + 2 * PAGE)).map(line).collect();
			assert_eq!(s.take_all(), remaining);
		}
	}

	#[test]
	fn prepending_keeps_the_older_lines_first() {
		let mut older = Scrollback::new();
		for n in 0..=(PAGE * 2) {
			older.push_back(line(n));
		}
		let mut newer = Scrollback::from_lines(vec![line(7), line(8)]);
		newer.prepend(older);
		let all = newer.take_all();
		assert_eq!(all.len(), PAGE * 2 + 3);
		assert_eq!(all[0], line(0));
		assert_eq!(all[all.len() - 1], line(8));
	}
}
