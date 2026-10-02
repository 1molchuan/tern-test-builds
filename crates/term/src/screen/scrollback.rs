//! The scrollback's storage: a hot tail of recent lines kept as they are and
//! cold pages of older lines kept packed ([`super::pack`]) and compressed, on
//! the packer thread ([`super::packer`]).
//!
//! A [`Line`] costs 24 bytes a cell in memory; a packed page of ordinary
//! output costs about one, so a long scrollback stays small.
//! Reading a cold line (scrolling back, selecting) unpacks its page once and
//! keeps it unpacked until the next page is sealed; changing one unpacks it
//! for good until it is sealed again. Passes over every line (finding,
//! marking, renumbering hyperlinks, restoring) take a page at a time
//! ([`Scrollback::visit`], [`Scrollback::scan`],
//! [`Scrollback::for_each_mut`]), so they never hold the scrollback
//! unpacked, and moving every line elsewhere (a resize rewrapping them, a
//! restore prepending to them) drains a page at a time
//! ([`Scrollback::into_lines`]); [`Scrollback::clear`] gives all of its
//! storage back. Every
//! page holds [`PAGE`] lines; the first may have
//! lost its oldest ones to the scrollback limit (`skip`). A page also notes
//! which of its lines anchor surfaces, so lines leave through
//! [`Scrollback::drop_front`] without being unpacked.
//!
//! Sealing a page visits only the pages that need it: those unpacked since
//! the last seal and those whose packing is still out, so the cost of a seal
//! does not grow with the length of the scrollback.

use std::{
	cell::{OnceCell, RefCell},
	collections::VecDeque,
};

use super::{
	pack::{self, Codec, Corrupt, Reader, Writer},
	packer::{Buffer, Packed},
};
use crate::{cell::Line, surface::SurfaceId};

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
		self.lines.get_or_init(|| self.unpack())
	}

	/// The packed lines, decoded (blank lines for a page that does not
	/// unpack).
	fn unpack(&self) -> Vec<Line> {
		let _span = tracing::trace_span!("scrollback_unpack").entered();
		self
			.packed
			.as_ref()
			.and_then(|p| {
				let raw = p
					.raw()
					.inspect_err(|e| {
						tracing::warn!(error = %e, "cannot decompress scrollback page");
					})
					.ok()?;
				pack::decode_lines(&raw)
					.inspect_err(|e| {
						tracing::warn!(error = %e, "cannot decode scrollback page");
					})
					.ok()
			})
			.filter(|lines| {
				if lines.len() != PAGE {
					tracing::warn!(lines = lines.len(), "invalid scrollback page length");
				}
				lines.len() == PAGE
			})
			.unwrap_or_else(|| vec![Line::default(); PAGE])
	}

	/// The lines, unpacked unless they already are.
	fn into_lines(mut self) -> Vec<Line> {
		self.lines.take().unwrap_or_else(|| self.unpack())
	}

	/// The lines, unpacked for changing.
	fn lines_mut(&mut self) -> &mut Vec<Line> {
		self.lines();
		self.packed = None;
		self.lines.get_mut().expect("unpacked just now")
	}

	/// Packs changed lines and drops unpacked ones; true when the page went
	/// back to the packers.
	fn seal(&mut self) -> bool {
		if let Some(lines) = self.lines.take()
			&& self.packed.is_none()
		{
			*self = Self::new(lines);
			return true;
		}
		false
	}

	/// The page as snapshots store it (deflated), packing changed lines on
	/// the way.
	fn packed(&self) -> Box<[u8]> {
		match (&self.packed, self.lines.get()) {
			(Some(packed), _) => packed.deflated(),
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

/// The page named `name` (see [`Scrollback::base`]), if still kept.
fn page_mut(pages: &mut VecDeque<Page>, base: u64, name: u64) -> Option<&mut Page> {
	pages.get_mut(usize::try_from(name.checked_sub(base)?).ok()?)
}

/// Scrollback lines, oldest first (see the module docs).
#[derive(Clone, Debug, Default)]
pub(crate) struct Scrollback {
	/// Cold pages, oldest first.
	pages:   VecDeque<Page>,
	/// Lines of the first page already dropped.
	skip:    usize,
	/// Recent lines, unpacked.
	hot:     VecDeque<Line>,
	/// Blank cell buffers of packed lines, for rows scrolling in
	/// ([`Scrollback::spare`]).
	spares:  Vec<Buffer>,
	/// The number of `pages[0]` counting every page ever dropped from the
	/// front: pages are named by these numbers below, which stay valid as
	/// the front moves. A name past the end (a page popped from the back) is
	/// stale and skipped.
	base:    u64,
	/// Pages whose packer answer is not collected yet, oldest first.
	pending: VecDeque<u64>,
	/// Pages unpacked since the last seal.
	open:    RefCell<Vec<u64>>,
}

impl Scrollback {
	/// An empty scrollback.
	pub(crate) const fn new() -> Self {
		Self {
			pages:   VecDeque::new(),
			skip:    0,
			hot:     VecDeque::new(),
			spares:  Vec::new(),
			base:    0,
			pending: VecDeque::new(),
			open:    RefCell::new(Vec::new()),
		}
	}

	/// Page `page`'s lines, noting a page this unpacks.
	fn read(&self, page: usize) -> &[Line] {
		let p = &self.pages[page];
		if p.lines.get().is_none() {
			self.open.borrow_mut().push(self.base + page as u64);
		}
		p.lines()
	}

	/// Page `page`'s lines for changing, noting a page this unpacks.
	fn write(&mut self, page: usize) -> &mut Vec<Line> {
		let p = &mut self.pages[page];
		if p.lines.get().is_none() {
			self.open.get_mut().push(self.base + page as u64);
		}
		p.lines_mut()
	}

	/// A blank row of `cols` default cells in a packed line's buffer, when
	/// the packer has returned one that wide.
	pub(crate) fn spare(&mut self, cols: usize) -> Option<Line> {
		while let Some((cells, dirty)) = self.spares.pop() {
			if cells.len() == cols {
				return Some(Line::from_buffer(cells, dirty));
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
			return Some(&self.read(at / PAGE)[at % PAGE]);
		}
		self.hot.get(index - cold)
	}

	/// Line `index` for changing; a cold one's page stays unpacked until it
	/// is sealed again.
	pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut Line> {
		let cold = self.cold();
		if index < cold {
			let at = index + self.skip;
			return Some(&mut self.write(at / PAGE)[at % PAGE]);
		}
		self.hot.get_mut(index - cold)
	}

	/// Appends the newest line, sealing a page once the tail is long.
	pub(crate) fn push_back(&mut self, line: Line) {
		self.hot.push_back(line);
		if self.hot.len() >= HOT + PAGE {
			let page: Vec<Line> = self.hot.drain(..PAGE).collect();
			for name in self.open.get_mut().drain(..) {
				let Some(p) = page_mut(&mut self.pages, self.base, name) else {
					continue;
				};
				if p.seal() {
					self.pending.push_back(name);
				}
			}
			let (pages, spares) = (&mut self.pages, &mut self.spares);
			self.pending.retain(|&name| {
				let Some(packed) = page_mut(pages, self.base, name).and_then(|p| p.packed.as_mut())
				else {
					return false;
				};
				let Some(returned) = packed.poll() else {
					return true;
				};
				spares.extend(returned);
				false
			});
			// The pages in flight return a page's worth each: keep two.
			self.spares.truncate(2 * PAGE);
			self.pending.push_back(self.base + self.pages.len() as u64);
			self.pages.push_back(Page::new(page));
		}
	}

	/// Removes the oldest line.
	pub(crate) fn pop_front(&mut self) -> Option<Line> {
		if self.pages.is_empty() {
			return self.hot.pop_front();
		}
		let line = self.read(0)[self.skip].clone();
		self.advance_front();
		Some(line)
	}

	/// Removes the oldest line, returning the surface it anchored: a
	/// [`Scrollback::pop_front`] that unpacks no page for the line itself.
	pub(crate) fn drop_front(&mut self) -> Option<SurfaceId> {
		if self.pages.is_empty() {
			return self.hot.pop_front()?.surface;
		}
		if self.pages[0].anchors.is_none() {
			// The anchors of a restored page are only known unpacked.
			self.read(0);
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
			self.base += 1;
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

	/// Forgets every line, releasing the storage they took (pages, the hot
	/// tail's and the queues' capacity, the spare cell buffers).
	pub(crate) fn clear(&mut self) {
		*self = Self { base: self.base + self.pages.len() as u64, ..Self::new() };
	}

	/// Gives back the capacity lines that left no longer need (after many
	/// were dropped from the front).
	pub(crate) fn shrink_to_fit(&mut self) {
		self.pages.shrink_to_fit();
		self.hot.shrink_to_fit();
		self.pending.shrink_to_fit();
	}

	/// Visits every line, oldest first, without keeping pages unpacked: a
	/// cold page not unpacked already is decoded for the visit only, so
	/// reading a long scrollback through costs one page of lines at a time.
	/// Pages whose surface anchors were unknown (restored ones) learn them
	/// on the way, so dropping their lines later unpacks nothing.
	pub(crate) fn scan(&mut self, mut f: impl FnMut(&Line)) {
		let skip = self.skip;
		for (i, page) in self.pages.iter_mut().enumerate() {
			let from = if i == 0 { skip } else { 0 };
			if let Some(lines) = page.lines.get() {
				lines[from..].iter().for_each(&mut f);
				continue;
			}
			let lines = page.unpack();
			if page.anchors.is_none() {
				page.anchors = Some(anchors(&lines));
			}
			lines[from..].iter().for_each(&mut f);
		}
		self.hot.iter().for_each(f);
	}

	/// Every line, oldest first, each cold page unpacked only when the
	/// iterator reaches it and freed when it moves on: moving a long
	/// scrollback elsewhere (a resize rewrapping it, a restore prepending to
	/// it) never holds it all unpacked.
	pub(crate) fn into_lines(self) -> impl Iterator<Item = Line> {
		let skip = self.skip;
		self
			.pages
			.into_iter()
			.enumerate()
			.flat_map(move |(i, page)| page.into_lines().into_iter().skip(if i == 0 { skip } else { 0 }))
			.chain(self.hot)
	}

	/// The index of the newest line matching `pred`. Like
	/// [`Scrollback::visit`] it decodes a cold page not unpacked already for
	/// the search only, and it stops at the first match, so a match near the
	/// end costs a page at most.
	pub(crate) fn rposition(&self, mut pred: impl FnMut(&Line) -> bool) -> Option<usize> {
		if let Some(at) = self.hot.iter().rposition(&mut pred) {
			return Some(self.cold() + at);
		}
		for (i, page) in self.pages.iter().enumerate().rev() {
			let from = if i == 0 { self.skip } else { 0 };
			let found = match page.lines.get() {
				Some(lines) => lines[from..].iter().rposition(&mut pred),
				None => page.unpack()[from..].iter().rposition(&mut pred),
			};
			if let Some(at) = found {
				return Some(i * PAGE + from + at - self.skip);
			}
		}
		None
	}

	/// Runs `f` on every line, oldest first; `f` says whether it changed the
	/// line. A cold page not unpacked already is unpacked for it and, when a
	/// line of it changed, packed again on this thread before the next, so
	/// changing a long scrollback through (marking, renumbering hyperlinks)
	/// holds one page of lines at a time.
	pub(crate) fn for_each_mut(&mut self, mut f: impl FnMut(&mut Line) -> bool) {
		let skip = self.skip;
		let mut apply =
			|lines: &mut [Line]| lines.iter_mut().fold(false, |changed, l| f(l) | changed);
		for (i, page) in self.pages.iter_mut().enumerate() {
			let from = if i == 0 { skip } else { 0 };
			if let Some(lines) = page.lines.get_mut() {
				// Open already (so noted): sealed with the others.
				if apply(&mut lines[from..]) {
					page.packed = None;
				}
				continue;
			}
			let mut lines = page.unpack();
			if !apply(&mut lines[from..]) {
				continue;
			}
			let anchors = Some(anchors(&lines));
			let mut packed = Packed::here(lines);
			let room = (2 * PAGE).saturating_sub(self.spares.len());
			self
				.spares
				.extend(packed.poll().unwrap_or_default().into_iter().take(room));
			*page = Page { packed: Some(packed), lines: OnceCell::new(), anchors };
		}
		apply(self.hot.make_contiguous());
	}

	/// Visits every line, oldest first, without keeping pages unpacked: a
	/// cold page not unpacked already is decoded for the visit only.
	pub(crate) fn visit(&self, mut f: impl FnMut(&Line)) {
		let skip = self.skip;
		for (i, page) in self.pages.iter().enumerate() {
			let from = if i == 0 { skip } else { 0 };
			match page.lines.get() {
				Some(lines) => lines[from..].iter().for_each(&mut f),
				None => page.unpack()[from..].iter().for_each(&mut f),
			}
		}
		self.hot.iter().for_each(f);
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

	/// [`Scrollback::save`] of the newest lines only: the hot tail and as
	/// many of the newest cold pages as fit in `cap` bytes with it (whole
	/// pages, so the cost is that of the pages written, not of the whole
	/// scrollback). `cap` counts the length prefixes and counts too (at most
	/// a varint's 10 bytes each); the tail is written even when it alone is
	/// over `cap`.
	pub(crate) fn save_within(&self, w: &mut Writer, cap: usize) {
		const VARINT: usize = 10;
		let hot = pack::pack_lines(&self.hot);
		let mut left = cap.saturating_sub(hot.len() + 4 * VARINT);
		let mut newest = Vec::new();
		for page in self.pages.iter().rev() {
			let bytes = page.packed();
			let Some(rest) = left.checked_sub(bytes.len() + VARINT) else {
				break;
			};
			left = rest;
			newest.push(bytes);
		}
		w.size(if newest.len() == self.pages.len() {
			self.skip
		} else {
			0
		});
		w.size(newest.len());
		for bytes in newest.iter().rev() {
			w.bytes(bytes);
		}
		w.size(self.hot.len());
		w.bytes(&hot);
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
			let packed = Some(Packed::new(Box::from(r.bytes()?), Codec::Deflate));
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
		for line in std::mem::take(self).into_lines() {
			older.push_back(line);
		}
		*self = older;
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::cell::{Color, Pen};

	/// A one-cell line reading `n`'s last digit.
	fn line(n: usize) -> Line {
		let mut l = Line::blank(1, Color::Default);
		l.cells_mut()[0].set_ch(char::from(b'0' + u8::try_from(n % 10).unwrap_or(0)));
		l.wrapped = n.is_multiple_of(3);
		l
	}

	/// Every line of `sb`, oldest first.
	fn lines(sb: Scrollback) -> Vec<Line> {
		sb.into_lines().collect()
	}

	/// A scrollback holding `lines`, oldest first.
	fn of(lines: Vec<Line>) -> Scrollback {
		let mut sb = Scrollback::new();
		for line in lines {
			sb.push_back(line);
		}
		sb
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
		let blue = Pen { bg: Color::Indexed(4), ..Pen::default() };
		sb.get_mut(7).expect("cold row").cells_mut()[0].set_pen(&blue);
		model[7].cells_mut()[0].set_pen(&blue);
		for n in 0..(HOT + 2 * PAGE) {
			sb.push_back(line(n));
			model.push_back(line(n));
		}
		assert_eq!(sb.len(), model.len());
		for (i, expected) in model.iter().enumerate() {
			assert_eq!(sb.get(i), Some(expected));
		}
		sb.for_each_mut(|l| {
			l.wrapped = true;
			true
		});
		for l in &mut model {
			l.wrapped = true;
		}
		let mut w = Writer::default();
		sb.save(&mut w);
		let restored = Scrollback::restore(&mut Reader::new(&w.0)).expect("restores");
		assert_eq!(lines(restored), Vec::from(model.clone()));
		assert_eq!(lines(sb), Vec::from(model));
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
			assert_eq!(lines(std::mem::take(s)), remaining);
		}
	}

	#[test]
	fn passes_over_every_line_leave_the_pages_packed() {
		let mut sb = Scrollback::new();
		for n in 0..(PAGE * 4) {
			let mut l = line(n);
			l.surface = SurfaceId::new(5).filter(|_| n == PAGE + 3);
			sb.push_back(l);
		}
		let mut w = Writer::default();
		sb.save(&mut w);
		let mut restored = Scrollback::restore(&mut Reader::new(&w.0)).expect("restores");
		let packed = |s: &Scrollback| s.pages.iter().all(|p| p.lines.get().is_none());
		let mut seen = Vec::new();
		restored.scan(|l| seen.push(l.clone()));
		let all = lines(sb);
		assert_eq!(seen, all);
		assert!(packed(&restored));
		assert!(restored.pages.iter().all(|p| p.anchors.is_some()), "scanning learns anchors");
		seen.clear();
		restored.visit(|l| seen.push(l.clone()));
		assert_eq!(seen, all);
		restored.for_each_mut(|l| {
			l.wrapped = !l.wrapped;
			true
		});
		assert!(packed(&restored), "changed pages are packed again");
		let dropped: Vec<_> = (0..=PAGE + 3).map(|_| restored.drop_front()).collect();
		assert!(packed(&restored), "anchors are known without unpacking");
		assert_eq!(dropped[PAGE + 3], SurfaceId::new(5));
		let flipped: Vec<bool> = all[PAGE + 4..].iter().map(|l| !l.wrapped).collect();
		let wrapped: Vec<bool> = restored.into_lines().map(|l| l.wrapped).collect();
		assert_eq!(wrapped, flipped);
	}

	#[test]
	fn clearing_gives_the_storage_back() {
		let mut sb = Scrollback::new();
		for n in 0..(PAGE * 8) {
			sb.push_back(line(n));
		}
		let next = sb.base + sb.pages.len() as u64;
		sb.clear();
		assert_eq!(sb.len(), 0);
		assert_eq!(sb.base, next, "page names stay unique");
		assert_eq!(
			(sb.pages.capacity(), sb.hot.capacity(), sb.spares.capacity(), sb.pending.capacity()),
			(0, 0, 0, 0)
		);
		sb.push_back(line(1));
		assert_eq!(lines(sb), vec![line(1)]);
	}

	#[test]
	fn rposition_finds_the_newest_match_past_dropped_lines() {
		let tag = |n: usize| SurfaceId::new(u32::try_from(n + 1).unwrap_or(1));
		let total = PAGE * 4 + 9;
		let mut sb = Scrollback::new();
		for n in 0..total {
			let mut l = line(n);
			l.surface = tag(n);
			sb.push_back(l);
		}
		for _ in 0..5 {
			sb.drop_front();
		}
		let kept: Vec<usize> = (5..total).collect();
		// The first page past its dropped lines, a later cold page, the
		// first and last lines of the hot tail.
		for want in [5, 6, PAGE + 1, PAGE * 3, total - 1] {
			let at = sb.rposition(|l| l.surface == tag(want));
			assert_eq!(at, kept.iter().position(|&n| n == want), "line {want}");
		}
		assert_eq!(sb.rposition(|l| l.surface == tag(2)), None, "dropped lines are gone");
		let tenth = |l: &Line| l.surface.is_some_and(|s| s.get().is_multiple_of(10));
		assert_eq!(sb.rposition(tenth), kept.iter().rposition(|&n| (n + 1).is_multiple_of(10)));
	}

	#[test]
	fn saving_within_a_cap_keeps_the_newest_whole_pages() {
		let mut sb = Scrollback::new();
		let total = PAGE * 10 + 5;
		for n in 0..total {
			let mut l = Line::blank(40, Color::Default);
			for (i, cell) in l.cells_mut().iter_mut().enumerate() {
				cell.set_ch(char::from(b'a' + u8::try_from((n * 7 + i * 13) % 26).unwrap_or(0)));
			}
			sb.push_back(l);
		}
		let mut whole = Writer::default();
		sb.save(&mut whole);
		let mut w = Writer::default();
		sb.save_within(&mut w, whole.0.len() / 2);
		assert!(w.0.len() <= whole.0.len() / 2);
		let kept = Scrollback::restore(&mut Reader::new(&w.0)).expect("restores");
		let all = lines(sb);
		let n = kept.len();
		assert!(n > HOT + PAGE && n < all.len(), "kept {n} of {}", all.len());
		assert_eq!((all.len() - n) % PAGE, 0, "whole pages go");
		assert_eq!(lines(kept), all[all.len() - n..].to_vec());
		let mut everything = Writer::default();
		of(all.clone()).save_within(&mut everything, usize::MAX);
		let restored = Scrollback::restore(&mut Reader::new(&everything.0)).expect("restores");
		assert_eq!(lines(restored), all);
	}

	#[test]
	fn prepending_keeps_the_older_lines_first() {
		let mut older = Scrollback::new();
		for n in 0..=(PAGE * 2) {
			older.push_back(line(n));
		}
		let mut newer = of(vec![line(7), line(8)]);
		newer.prepend(older);
		let all = lines(newer);
		assert_eq!(all.len(), PAGE * 2 + 3);
		assert_eq!(all[0], line(0));
		assert_eq!(all[all.len() - 1], line(8));
	}
}
