//! The draft editor's attachments: the composer's chips
//! ([`stencil_surface::Attachment`]) as pills in its text, a peek at one
//! under the pointer, a strip of cards in its foot, and pictures or files
//! pasted or dropped on it, attached by the program.
//!
//! **Pills.** Each attachment's label (`📷 #1`) is an atom of the text
//! ([`FileView::set_atoms`](stencil_editor::FileView::set_atoms)): drawn as
//! a token, deleted whole, the caret never inside. The labels are set when
//! the editor opens and again whenever the composer's chips change.
//!
//! **Peek.** The pointer resting [`PEEK_MS`] on a pill shows a popover at
//! it (`.tn-draft-peek`): the picture, or pasted text's first lines. It
//! goes when the pointer leaves the pill, on an edit and with the editor.
//!
//! **Strip.** The foot holds a card per attachment (`.tn-draft-att`), as the
//! composer's chips row does: its picture or first lines, its label and
//! caption. A card whose label is gone from the text is dimmed (`.gone`):
//! the attachment is dropped once the draft goes back. A click puts the
//! label back at the caret, or selects it (scrolled to) while it is there.
//!
//! **Pasted text.** Pasted text the program sends whole (`expansion`) is
//! no pill: the editor takes it in place of its label ([`Attach::unfold`]),
//! in the draft it opens with and in a paste the program takes, as omp's own
//! ⌃G hands the draft to `$EDITOR`. It is text then, no attachment, and its
//! card hides.
//!
//! **Paste and drop.** A picture pasted into the editor, or files or
//! pictures dropped on it, go to the program as a paste into its pane
//! does ([`super::super::window`]): omp attaches them and inserts their
//! labels in its composer. The composer's text at that moment is kept; once
//! the program's frames change it, what was inserted there lands at the
//! editor's caret, pasted text unfolded. Nothing within [`WATCH_MS`]: a
//! toast says the program didn't take it.
//!
//! Pictures decode off the window's thread (once per blob while the editor
//! is open; [`poll`] takes them in).

use std::{cmp::Reverse, sync::Arc};

use stencil_code::{Atom, AtomHover, AtomKind, Mode};
use stencil_editor::Position;
use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_kit::ToastLevel;
use stencil_surface::{Attachment, AttachmentKind, Wave};
use stencil_textbuf::{ChangeSet, EditKind, Selection, Selections, Transaction};
use stencil_ui::{
	Event, EventKind, ImageKey, NodeId, PaintCx, Painted, TimerId, gfx,
	gfx::{ImageData, ImageFormat},
	ui,
};

use super::super::{Tern, woken::Source};

/// How long the pointer rests on a pill before its peek shows (ms).
const PEEK_MS: f64 = 350.0;
/// How long a paste or drop waits for the program's composer to change
/// (ms).
const WATCH_MS: f64 = 3000.0;
/// The longest side a decoded picture keeps (px).
const THUMB_SIDE: u32 = 512;
/// The largest box a peek's picture fills (px).
const PEEK_BOX: (f32, f32) = (280.0, 200.0);
/// The pictures a peek or card decodes at most.
const LIMITS: stencil_image::Limits =
	stencil_image::Limits { side: 16_384, pixels: 64 * 1024 * 1024 };

/// The open editor's attachments.
pub(super) struct Attach {
	/// The composer's attachments, as it last showed them.
	list:     Vec<Attachment>,
	/// The live surface's frame they were read at.
	seq:      Option<u64>,
	/// The foot (`.tn-gl-foot`), `.has-strip` while a card shows.
	foot:     NodeId,
	/// The strip (`.tn-draft-strip`).
	strip:    NodeId,
	/// Its cards, in the list's order.
	cards:    Vec<Card>,
	/// Labels [`Attach::unfold`] replaced with their pasted text: their
	/// cards hide while the label is gone.
	expanded: HashSet<String>,
	/// Decoded pictures by blob id.
	thumbs:   HashMap<String, Thumb>,
	/// The peek.
	peek:     Peek,
	/// A paste or drop the program has yet to take.
	watch:    Option<Watch>,
}

/// One strip card.
struct Card {
	/// Its attachment's label.
	label: String,
	/// Its `.tn-draft-att`.
	root:  NodeId,
	/// Its main button, titled by what a click does.
	main:  NodeId,
	/// Whether it shows as gone (its label out of the text).
	gone:  bool,
}

/// A blob's picture.
enum Thumb {
	/// Decoding; these nodes paint it once it lands.
	Loading(Vec<NodeId>),
	/// Uploaded.
	Ready(Pic),
	/// No such blob, or no picture.
	Missing,
}

/// The pill peek.
#[derive(Default)]
struct Peek {
	/// The pill's label, while the pointer rests on it.
	label: Option<String>,
	/// The rest before it shows.
	timer: Option<TimerId>,
	/// Its popover.
	node:  Option<NodeId>,
	/// Its picture element, sized once the picture lands.
	pic:   Option<NodeId>,
}

/// A paste or drop handed to the program.
struct Watch {
	/// The composer's text when it was.
	before: String,
	/// Its time limit.
	timer:  TimerId,
}

/// A decoded picture coming from a worker: the blob id, its pixels.
type Decoded = (String, Option<Raster>);

/// A decoded picture: premultiplied RGBA rows.
struct Raster {
	/// Width (px).
	w:      u32,
	/// Height (px).
	h:      u32,
	/// The pixels.
	pixels: Vec<u8>,
}

/// The decoders' channel, made at the first decode.
#[derive(Default)]
pub struct Decoder(Option<(flume::Sender<Decoded>, flume::Receiver<Decoded>)>);

/// An uploaded picture painted contained in its element, centered.
#[derive(Clone, Copy)]
struct Pic {
	/// The image.
	key: ImageKey,
	/// Its width (px).
	w:   f32,
	/// Its height (px).
	h:   f32,
}

impl Painted for Pic {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Some(image) = cx.image(self.key) else {
			return;
		};
		let r = cx.content;
		if self.w <= 0.0 || self.h <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
			return;
		}
		let s = (r.w / self.w).min(r.h / self.h);
		let (w, h) = (self.w * s, self.h * s);
		let rect = gfx::Rect { x: r.x + (r.w - w) / 2.0, y: r.y + (r.h - h) / 2.0, w, h };
		cx.scene
			.image(rect, gfx::Radii::all(3.0), image, 1.0, gfx::Sampling::Linear);
	}
}

impl Attach {
	/// The attachments `list` of an editor whose foot is `foot` and strip
	/// `strip`, before [`start`] shows them.
	pub(super) fn new(foot: NodeId, strip: NodeId, list: Vec<Attachment>) -> Self {
		Self {
			list,
			seq: None,
			foot,
			strip,
			cards: Vec::new(),
			expanded: HashSet::default(),
			thumbs: HashMap::default(),
			peek: Peek::default(),
			watch: None,
		}
	}

	/// The edit putting the pasted text the program sent whole in place of
	/// each of its labels in `text` (the draft the editor opens with, a
	/// paste the program took); their cards hide while the labels are gone.
	pub(super) fn unfold(&mut self, text: &str) -> ChangeSet {
		let mut hits: Vec<(usize, &str, &str)> = self
			.list
			.iter()
			.filter(|a| a.kind == AttachmentKind::Text)
			.filter_map(|a| Some((a.label.as_str(), a.expansion.as_deref()?)))
			.flat_map(|(label, whole)| {
				text
					.match_indices(label)
					.map(move |(at, _)| (at, label, whole))
			})
			.collect();
		// A label that begins a longer one (`📄 #1`, `📄 #12`) yields to it.
		hits.sort_unstable_by_key(|&(at, label, _)| (at, Reverse(label.len())));
		let mut changes = ChangeSet::builder(text.len());
		let mut end = 0;
		for (at, label, whole) in hits {
			if at < end {
				continue;
			}
			end = at + label.len();
			changes.replace(at..end, whole);
			self.expanded.insert(label.to_owned());
		}
		changes.finish()
	}
}

/// What the control protocol's `state` says of the attachments: each card's
/// label, kind, whether it is gone from the text and whether it shows, and
/// the label whose peek shows.
pub(super) fn state(ui: &stencil_ui::Ui<Tern>, att: &Attach) -> serde_json::Value {
	let cards: Vec<serde_json::Value> = att
		.list
		.iter()
		.zip(&att.cards)
		.map(|(a, card)| {
			serde_json::json!({
				"label": a.label,
				"kind": match a.kind {
					AttachmentKind::Image => "image",
					AttachmentKind::Video => "video",
					AttachmentKind::Audio => "audio",
					AttachmentKind::Text => "text",
				},
				"gone": card.gone,
				"shown": !ui.has_class(card.root, "off"),
			})
		})
		.collect();
	let peek = att.peek.node.and(att.peek.label.as_deref());
	serde_json::json!({ "cards": cards, "peek": peek, "waiting": att.watch.is_some() })
}

/// The atom kind of an attachment of `kind`.
const fn atom_kind(kind: AttachmentKind) -> AtomKind {
	match kind {
		AttachmentKind::Image => AtomKind::Image,
		AttachmentKind::Video => AtomKind::Video,
		AttachmentKind::Audio => AtomKind::Audio,
		AttachmentKind::Text => AtomKind::Text,
	}
}

/// Shows the just opened editor's attachments: pills, strip, its drops.
pub(super) fn start(app: &mut Tern, root: NodeId) {
	let ui = &mut app.ui;
	ui.on(root, EventKind::DragEnter, |app: &mut Tern, ev: &mut Event| drag_over(app, ev));
	ui.on(root, EventKind::DragOver, |app: &mut Tern, ev: &mut Event| drag_over(app, ev));
	ui.on(root, EventKind::Drop, |app: &mut Tern, ev: &mut Event| dropped(app, ev));
	if let Some(open) = app.draft.open.as_mut() {
		open.att.seq = seq(app.session.pane(open.pane));
	}
	relist(app);
}

/// The open editor is closing: its timers stop, its peek and pictures go.
pub(super) fn close(ui: &mut stencil_ui::Ui<Tern>, att: &mut Attach) {
	hide_peek(ui, &mut att.peek);
	if let Some(watch) = att.watch.take() {
		ui.cancel_timer(watch.timer);
	}
	for (_, thumb) in att.thumbs.drain() {
		if let Thumb::Ready(pic) = thumb {
			ui.remove_image(pic.key);
		}
	}
}

/// The live surface's last frame in pane `pane`, if it shows one.
fn seq(pane: Option<&crate::session::Pane>) -> Option<u64> {
	pane?
		.term
		.as_ref()?
		.screen()
		.surfaces()
		.live()
		.map(stencil_term::Surface::seq)
}

/// After the stage synced: once the program drew a new frame, a paste it
/// took lands at the caret and a changed set of chips is shown anew.
pub(super) fn sync(app: &mut Tern) {
	let Some(open) = app.draft.open.as_mut() else {
		return;
	};
	let pane = open.pane;
	let now = seq(app.session.pane(pane));
	if now == open.att.seq && open.att.watch.is_none() {
		return;
	}
	open.att.seq = now;
	let Some(composer) = open.composer.as_ref() else {
		return;
	};
	let node = composer.node.clone();
	let text = composer_text(app, pane, &node);
	let Some(open) = app.draft.open.as_mut() else {
		return;
	};
	let mut landed = None;
	if let Some(text) = text
		&& let Some(composer) = open.composer.as_mut()
		&& let Some(watch) = open.att.watch.take_if(|w| w.before != text)
	{
		app.ui.cancel_timer(watch.timer);
		landed = Some(inserted(&watch.before, &text).to_owned());
		// The composer holds what it inserted too, wherever its caret was:
		// the close puts the draft back whatever it holds then.
		composer.was = (text, usize::MAX);
	}
	let attachments = super::draft(app, pane).map(|d| d.attachments);
	let Some(open) = app.draft.open.as_mut() else {
		return;
	};
	let relisted = attachments
		.filter(|list| *list != open.att.list)
		.map(|list| {
			open.att.list = list;
		});
	if let Some(mut text) = landed.filter(|t| !t.is_empty()) {
		tracing::debug!(bytes = text.len(), "draft editor: the program took a paste");
		open.att.unfold(&text).apply_to_string(&mut text);
		insert(app, &text, EditKind::Paste);
	}
	if relisted.is_some() {
		relist(app);
	}
}

/// Composer editor `node`'s text as pane `pane`'s program last drew it
/// (its frames, ahead of the view drawing them).
fn composer_text(app: &Tern, pane: u64, node: &str) -> Option<String> {
	let term = app.session.pane(pane)?.term.as_ref()?;
	let surface = term.screen().surfaces().live()?;
	Some(surface.doc().get(node)?.text().to_owned())
}

/// What `now` holds that `before` did not: what lies between their common
/// start and end.
fn inserted<'a>(before: &str, now: &'a str) -> &'a str {
	let mut start = 0;
	for ((at, a), b) in before.char_indices().zip(now.chars()) {
		if a != b {
			break;
		}
		start = at + a.len_utf8();
	}
	let (was, is) = (&before[start..], &now[start..]);
	let mut end = 0;
	for (a, b) in was.chars().rev().zip(is.chars().rev()) {
		if a != b {
			break;
		}
		end += a.len_utf8();
	}
	&is[..is.len() - end]
}

/// Sets the pills and builds the strip from the attachments list.
fn relist(app: &mut Tern) {
	let Tern { ui, draft, .. } = app;
	let Some(open) = draft.open.as_mut() else {
		return;
	};
	let atoms = open
		.att
		.list
		.iter()
		.map(|a| Atom { label: a.label.clone(), kind: atom_kind(a.kind) })
		.collect();
	open.view.set_atoms(ui, Some(&open.doc), atoms);
	for card in open.att.cards.drain(..) {
		if ui.contains(card.root) {
			ui.remove(card.root);
		}
	}
	let strip = open.att.strip;
	let mut pics = Vec::new();
	for a in &open.att.list {
		let label = a.label.clone();
		let r = ui!(ui, strip =>
			<div class="tn-draft-att" role="listitem">
				<button ref=main class="tn-draft-att-main"
					on:click={move |app: &mut Tern, _: &mut Event| pick(app, &label)}>
					<span ref=pic class="tn-draft-att-pic" aria-hidden="true"/>
					<span class="tn-draft-att-text">
						<span class="tn-draft-att-label">{a.label.as_str()}</span>
						<span ref=cap class="tn-draft-att-cap"/>
					</span>
				</button>
			</div>
		);
		match (a.kind, &a.blob, &a.preview) {
			(AttachmentKind::Audio, ..) => {
				ui.add_class(r.pic, "wave");
				ui.set_painted(r.pic, Wave::from_u8_peaks(&a.peaks));
			},
			(_, Some(blob), _) => pics.push((blob.clone(), r.pic)),
			(_, None, Some(lines)) => {
				ui.add_class(r.pic, "lines");
				ui.set_text(r.pic, lines);
			},
			(_, None, None) => ui.add_class(r.pic, "none"),
		}
		match &a.caption {
			Some(caption) => ui.set_text(r.cap, caption),
			None => ui.remove(r.cap),
		}
		open.att.cards.push(Card {
			label: a.label.clone(),
			root:  r.root,
			main:  r.main,
			gone:  true,
		});
	}
	for (blob, node) in pics {
		paint(app, &blob, node);
	}
	marks(app);
}

/// The draft's text changed (an edit here, typed or not): the peek goes
/// and the cards follow their labels.
pub(super) fn edited(app: &mut Tern) {
	let Tern { ui, draft, .. } = app;
	if let Some(open) = draft.open.as_mut() {
		hide_peek(ui, &mut open.att.peek);
	}
	marks(app);
}

/// Marks each card gone or not as its label is in the text, hides those
/// [`Attach::unfold`] replaced, and shows the strip while a card shows.
fn marks(app: &mut Tern) {
	let Tern { ui, draft, .. } = app;
	let Some(open) = draft.open.as_mut() else {
		return;
	};
	let text = open.doc.text.to_string();
	let mut shown = false;
	for card in &mut open.att.cards {
		let gone = !text.contains(&card.label);
		let off = gone && open.att.expanded.contains(&card.label);
		ui.toggle_class(card.root, "off", off);
		shown |= !off;
		if gone == card.gone {
			continue;
		}
		card.gone = gone;
		ui.toggle_class(card.root, "gone", gone);
		let title = if gone {
			tr!("blocks.draft.label_is_not_in_the_text_it_is_dropped", label = &card.label)
		} else {
			tr!("blocks.draft.select_label_in_the_text", label = &card.label)
		};
		ui.set_attr(card.main, "title", title);
	}
	ui.toggle_class(open.att.foot, "has-strip", shown);
}

/// A card's click: selects its label in the text and scrolls to it, or
/// puts it back at the caret when it is gone.
fn pick(app: &mut Tern, label: &str) {
	let place = {
		let Tern { ui, draft, .. } = app;
		let Some(open) = draft.open.as_mut() else {
			return;
		};
		let text = open.doc.text.to_string();
		let caret = open
			.view
			.position(ui, &open.doc)
			.map_or(0, |p| p.selection.head.min(text.len()));
		let at = text
			.get(caret..)
			.and_then(|rest| rest.find(label))
			.map(|at| caret + at)
			.or_else(|| text.find(label));
		at.map(|at| {
			let sel = Selection::new(at, at + label.len());
			select(ui, open, sel);
		})
	};
	if place.is_none() {
		insert(app, label, EditKind::Replace);
	}
	app.render();
}

/// Selects `sel` in the open editor, scrolled to, the keys its.
fn select(ui: &mut stencil_ui::Ui<Tern>, open: &mut super::Open, sel: Selection) {
	if matches!(open.view.mode(), Mode::Source | Mode::Text)
		&& let Some(code) = open.view.code_mut()
	{
		code.set_selections(ui, &open.doc, Selections::single(sel));
		code.reveal(ui, &open.doc, sel.anchor, true);
	} else {
		let y = open.view.position(ui, &open.doc).map_or(0.0, |p| p.y);
		open
			.view
			.restore(ui, Some(&open.doc), Position { selection: sel, top: sel.anchor, y });
	}
	open.view.focus(ui);
}

/// Inserts `text` at the caret (over the selection) as one undo step, a
/// space either side where it would touch a word.
fn insert(app: &mut Tern, text: &str, kind: EditKind) {
	let edit = {
		let Tern { ui, draft, .. } = app;
		let Some(open) = draft.open.as_mut() else {
			return;
		};
		let all = open.doc.text.to_string();
		let sel = open
			.view
			.position(ui, &open.doc)
			.map_or_else(|| Selection::caret(all.len()), |p| p.selection);
		let (from, to) =
			(sel.anchor.min(sel.head).min(all.len()), sel.anchor.max(sel.head).min(all.len()));
		let word = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
		let before = word(all[..from].chars().next_back()) && word(text.chars().next());
		let after = word(all[to..].chars().next()) && word(text.chars().next_back());
		let mut put = String::with_capacity(text.len() + 2);
		if before {
			put.push(' ');
		}
		put.push_str(text);
		if after {
			put.push(' ');
		}
		let end = from + put.len();
		(ChangeSet::replace(all.len(), from..to, put), Selection::caret(end))
	};
	apply(app, edit.0, edit.1, kind);
}

/// Applies `changes` to the draft as one undo step, the selection `after`,
/// as the view's own edits are; the editor follows it ([`super::edited`]).
fn apply(app: &mut Tern, changes: ChangeSet, after: Selection, kind: EditKind) {
	{
		let Tern { ui, draft, .. } = app;
		let Some(open) = draft.open.as_mut() else {
			return;
		};
		let pos = open.view.position(ui, &open.doc);
		let before = pos.map_or_else(|| Selection::caret(0), |p| p.selection);
		let tx = Transaction {
			changes,
			before: Selections::single(before),
			after: Selections::single(after),
			kind,
			at_ms: ui.now,
		};
		if matches!(open.view.mode(), Mode::Source | Mode::Text)
			&& let Some(code) = open.view.code_mut()
		{
			code.apply(ui, &mut open.doc, &tx);
		} else {
			open.doc.apply(&tx);
			let y = pos.map_or(0.0, |p| p.y);
			open
				.view
				.restore(ui, Some(&open.doc), Position { selection: after, top: after.head, y });
		}
		open.view.focus(ui);
	}
	super::edited(app);
}

// ------------------------------------------------------------ pictures

/// Paints blob `blob`'s picture in `node` (`.has-pic`) now when decoded,
/// else once it is (decoding it the first time).
fn paint(app: &mut Tern, blob: &str, node: NodeId) {
	let wake = app.source_wake(Source::Drafts);
	let Tern { ui, draft, session, .. } = app;
	let Some(open) = draft.open.as_mut() else {
		return;
	};
	match open.att.thumbs.get_mut(blob) {
		Some(Thumb::Ready(pic)) => {
			ui.set_painted(node, *pic);
			ui.add_class(node, "has-pic");
			return;
		},
		Some(Thumb::Loading(nodes)) => {
			nodes.push(node);
			return;
		},
		Some(Thumb::Missing) => return,
		None => {},
	}
	let bytes = session
		.pane(open.pane)
		.and_then(|p| p.term.as_ref())
		.and_then(|t| {
			t.screen()
				.surfaces()
				.blob(blob)
				.map(stencil_term::Blob::shared)
		});
	let Some(bytes) = bytes else {
		open.att.thumbs.insert(blob.to_owned(), Thumb::Missing);
		return;
	};
	open
		.att
		.thumbs
		.insert(blob.to_owned(), Thumb::Loading(vec![node]));
	let (tx, _) = draft.decoder.0.get_or_insert_with(flume::unbounded);
	let (tx, id) = (tx.clone(), blob.to_owned());
	let job = move || {
		let _span = tracing::debug_span!("draft_thumb").entered();
		let raster = decode(&bytes);
		if tx.send((id, raster)).is_ok() {
			wake.wake();
		}
	};
	#[cfg(native)]
	stencil_thread::pool(stencil_thread::Qos::User).spawn(job);
	// No threads on the web: decode now, and `poll` takes it in as usual.
	#[cfg(not(native))]
	job();
}

/// Picture `bytes` decoded, halved until its longest side fits
/// [`THUMB_SIDE`]; `None` for no picture this decodes.
fn decode(bytes: &Arc<[u8]>) -> Option<Raster> {
	let format = stencil_image::Format::sniff(bytes)?;
	let bitmap = stencil_image::decode(format, bytes, LIMITS)
		.inspect_err(|error| tracing::debug!(%error, "draft editor: picture not decoded"))
		.ok()?;
	let mut small = bitmap.premultiply();
	while small.width.max(small.height) > THUMB_SIDE {
		small = stencil_image::halve(&small);
	}
	Some(Raster {
		w:      small.width,
		h:      small.height,
		pixels: small.pixels.iter().flat_map(|p| p.0).collect(),
	})
}

/// Takes in decoded pictures: uploads them and paints the cards and the
/// peek waiting on them.
pub fn poll(app: &mut Tern) {
	let Tern { ui, draft, .. } = app;
	let Some((_, rx)) = draft.decoder.0.as_ref() else {
		return;
	};
	let landed: Vec<Decoded> = rx.try_iter().collect();
	if landed.is_empty() {
		return;
	}
	let Some(open) = draft.open.as_mut() else {
		return;
	};
	for (blob, raster) in landed {
		let Some(Thumb::Loading(nodes)) = open.att.thumbs.remove(&blob) else {
			continue;
		};
		let Some(raster) = raster else {
			open.att.thumbs.insert(blob, Thumb::Missing);
			continue;
		};
		let key = ui.add_image(ImageData {
			width:  raster.w,
			height: raster.h,
			format: ImageFormat::Rgba8Premul,
			bytes:  raster.pixels,
		});
		#[expect(clippy::cast_precision_loss, reason = "a picture's side, well under 2^24")]
		let pic = Pic { key, w: raster.w as f32, h: raster.h as f32 };
		for node in nodes {
			ui.set_painted(node, pic);
			ui.add_class(node, "has-pic");
			if open.att.peek.pic == Some(node) {
				size_peek(ui, node, pic);
			}
		}
		open.att.thumbs.insert(blob, Thumb::Ready(pic));
	}
	app.render();
}

// ------------------------------------------------------------ peek

/// The pointer moved onto a pill (`Some`) or off it: a rest shows its peek,
/// leaving hides it.
pub fn atom_hover(app: &mut Tern, hover: Option<AtomHover>) {
	let Tern { ui, draft, .. } = app;
	let Some(open) = draft.open.as_mut() else {
		return;
	};
	let peek = &mut open.att.peek;
	if let Some(h) = &hover
		&& peek.label.as_deref() == Some(h.label.as_str())
	{
		return;
	}
	hide_peek(ui, peek);
	let Some(AtomHover { label, rect, .. }) = hover else {
		app.render();
		return;
	};
	peek.label = Some(label.clone());
	peek.timer = Some(ui.after(PEEK_MS, move |app: &mut Tern| show_peek(app, &label, rect)));
}

/// Hides the peek and stops its rest.
fn hide_peek(ui: &mut stencil_ui::Ui<Tern>, peek: &mut Peek) {
	if let Some(timer) = peek.timer.take() {
		ui.cancel_timer(timer);
	}
	if let Some(node) = peek.node.take()
		&& ui.contains(node)
	{
		ui.remove(node);
	}
	peek.label = None;
	peek.pic = None;
}

/// Shows pill `label`'s peek by its box `rect` (viewport): above it where
/// there is room, else below.
fn show_peek(app: &mut Tern, label: &str, rect: gfx::Rect) {
	let stage = app.stage.root();
	let blob = {
		let Tern { ui, draft, .. } = app;
		let Some(open) = draft.open.as_mut() else {
			return;
		};
		open.att.peek.timer = None;
		let Some(a) = open.att.list.iter().find(|a| a.label == label).cloned() else {
			return;
		};
		let s = ui.rect(stage);
		let name = a.label.clone();
		let r = ui!(ui, stage =>
			<div class="tn-draft-peek" role="tooltip">
				<span ref=pic class="tn-draft-peek-pic" role="img" aria-label={name}/>
				<span ref=cap class="tn-draft-peek-cap"/>
			</div>
		);
		let left = (rect.x - s.x).clamp(8.0, (s.w - PEEK_BOX.0 - 8.0).max(8.0));
		let style = if rect.y - s.y > PEEK_BOX.1 + 40.0 {
			format!("left:{left:.1}px;bottom:{:.1}px", s.y + s.h - rect.y + 6.0)
		} else {
			format!("left:{left:.1}px;top:{:.1}px", rect.y + rect.h - s.y + 6.0)
		};
		ui.set_style(r.root, style);
		match (a.kind, &a.blob, &a.preview) {
			(AttachmentKind::Audio, ..) => {
				ui.add_class(r.pic, "wave");
				ui.set_painted(r.pic, Wave::from_u8_peaks(&a.peaks));
			},
			(_, Some(_), _) => {},
			(_, None, Some(lines)) => {
				ui.add_class(r.pic, "lines");
				ui.set_text(r.pic, lines);
			},
			(_, None, None) => ui.add_class(r.pic, "none"),
		}
		match &a.caption {
			Some(caption) => ui.set_text(r.cap, caption),
			None => ui.remove(r.cap),
		}
		open.att.peek.node = Some(r.root);
		a.blob.map(|blob| (blob, r.pic))
	};
	if let Some((blob, node)) = blob {
		if let Some(open) = app.draft.open.as_mut() {
			open.att.peek.pic = Some(node);
		}
		paint(app, &blob, node);
		let Tern { ui, draft, .. } = app;
		if let Some(Thumb::Ready(pic)) = draft.open.as_ref().and_then(|o| o.att.thumbs.get(&blob)) {
			size_peek(ui, node, *pic);
		}
	}
	app.render();
}

/// Sizes the peek's picture element to `pic` fitted in [`PEEK_BOX`].
fn size_peek(ui: &mut stencil_ui::Ui<Tern>, node: NodeId, pic: Pic) {
	if pic.w <= 0.0 || pic.h <= 0.0 {
		return;
	}
	let s = (PEEK_BOX.0 / pic.w).min(PEEK_BOX.1 / pic.h).min(1.0);
	ui.set_style(node, format!("width:{:.1}px;height:{:.1}px", pic.w * s, pic.h * s));
}

// ------------------------------------------------------------ paste, drop

/// A paste into the editor of clipboard `data`, its files or picture.
///
/// They go to the program as a paste into its pane does
/// ([`super::super::window`]), and the editor watches for what it inserts.
/// False when the editor is closed or `data` holds neither.
pub fn paste(app: &mut Tern, data: stencil_window::ClipboardData) -> bool {
	let Some(open) = app.draft.open.as_ref().filter(|o| o.composer.is_some()) else {
		return false;
	};
	if data.files.is_empty() && data.image.is_none() && data.custom.is_empty() {
		return false;
	}
	let pane = open.pane;
	watch(app);
	super::super::window::paste_pane(app, pane, data);
	true
}

/// A drag over the editor: files (or pictures by their bytes) are its to
/// attach.
fn drag_over(app: &Tern, ev: &mut Event) {
	if app.draft.open.is_none() || ev.kinds.files == 0 {
		return;
	}
	ev.stop();
	ev.set_drop_operation(Some(stencil_ui::DropOp::Copy));
}

/// Files or pictures dropped on the editor: the files go to the program
/// as a drop on its pane hands them over, pictures by their bytes as a
/// pasted image; the editor watches for what it inserts.
fn dropped(app: &mut Tern, ev: &mut Event) {
	let Some(pane) = app.draft.open.as_ref().map(|o| o.pane) else {
		return;
	};
	let Some(data) = ev.data.as_ref() else {
		return;
	};
	let files = data.files.clone();
	let pictures: Vec<(String, Vec<u8>)> = data
		.blobs
		.iter()
		.filter_map(|b| {
			stencil_filetype::clipboard::sniff_picture(&b.bytes)
				.map(|kind| (kind.mime().to_owned(), b.bytes.to_vec()))
		})
		.collect();
	if files.is_empty() && pictures.is_empty() {
		return;
	}
	ev.stop();
	ev.prevent();
	watch(app);
	// A browser's dropped files have no path; only their pictures attach.
	#[cfg(native)]
	if !files.is_empty() {
		super::super::window::paste_files(app, pane, files);
	}
	#[cfg(not(native))]
	drop(files);
	for picture in pictures {
		app.paste_into(pane, "", vec![picture]);
	}
	app.render();
}

/// Keeps the composer's text as it is before a paste or drop goes to the
/// program (the first one's, while one is waiting), and starts the time
/// it has to take it.
fn watch(app: &mut Tern) {
	let Some(open) = app.draft.open.as_ref() else {
		return;
	};
	let Some(composer) = open.composer.as_ref() else {
		return;
	};
	let before = composer_text(app, open.pane, &composer.node);
	let Tern { ui, draft, .. } = app;
	let Some(open) = draft.open.as_mut() else {
		return;
	};
	let Some(composer) = open.composer.as_ref() else {
		return;
	};
	let before = match open.att.watch.take() {
		Some(w) => {
			ui.cancel_timer(w.timer);
			w.before
		},
		None => before.unwrap_or_else(|| composer.was.0.clone()),
	};
	let timer = ui.after(WATCH_MS, expired);
	open.att.watch = Some(Watch { before, timer });
}

/// The program took nothing in time: a toast says so.
fn expired(app: &mut Tern) {
	if app
		.draft
		.open
		.as_mut()
		.and_then(|o| o.att.watch.take())
		.is_none()
	{
		return;
	}
	tracing::debug!("draft editor: the program took no paste");
	stencil_kit::toast_level(
		&mut app.ui,
		ToastLevel::Info,
		&tr!("blocks.draft.nothing_was_attached"),
		&tr!("blocks.draft.the_program_didn_t_take_what_was_pasted_or"),
	);
	app.render();
}

#[cfg(test)]
mod tests {
	use super::inserted;

	#[test]
	fn what_the_program_inserted_is_the_middle_that_changed() {
		assert_eq!(inserted("ab", "a📷 #3 b"), "📷 #3 ");
		assert_eq!(inserted("look", "look📷 #1 "), "📷 #1 ");
		assert_eq!(inserted("", "x"), "x");
		assert_eq!(inserted("aa", "aaa"), "a");
		assert_eq!(inserted("same", "same"), "");
	}
}
