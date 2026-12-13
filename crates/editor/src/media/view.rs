//! [`MediaView`]: the one media viewer every host shows a file's media in.
//!
//! Given what a file holds ([`Media`]), it shows the matching view and
//! hides the others: rasters and SVG drawings in an [`ImageView`] (zoom,
//! pan, `ⓘ` facts), 3D models in a [`ModelView`], PDFs in an
//! [`ExternalView`] (the platform's reader), audio in an [`AudioView`] (the
//! GPU player: a waveform to scrub, transport, speed, loop, volume), video in
//! a [`VideoView`] (the GPU player: a timeline to scrub, frame stepping,
//! speed, loop, volume), and anything else as a card (an icon, a title, a
//! detail).
//! Views mount on first need and keep
//! their state while hidden, so switching back is instant; showing what
//! shows already costs nothing (the same bytes by [`Arc::ptr_eq`], the same
//! path, the same card text).
//!
//! Who uses it: [`FileView`](crate::FileView)'s Image, Model and External
//! modes (the SVG preview beside its source included), Tern's git compare
//! (two viewers on one [`Link`], the old and new side), and Tern's host for
//! the Tern Surface Protocol's `media` nodes. Hosts tick their viewers with
//! [`tick`], which moves linked pictures as one ([`super::link`]); the
//! views' event handlers reach their viewer through
//! [`EditorHost::media`] (and [`EditorHost::image`]) by the id it was made
//! with.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use stencil_code::Kind;
use stencil_icons::{AnyIcon, Icon};
use stencil_thread::Wake;
use stencil_ui::{Component, NodeId, Ui, ui};

use super::{ExternalView, ImageFacts, ImageView, Link, ModelFacts, ModelView, link};
use crate::{AudioView, EditorHost, VideoView};

/// What a [`MediaView`] shows.
#[derive(Clone, Copy, Debug)]
pub enum Media<'a> {
	/// A raster image's or SVG document's encoded bytes (`ImageView`).
	Picture(&'a Arc<[u8]>),
	/// A 3D model file's bytes, gzip ones too (`ModelView`).
	Model(&'a Arc<[u8]>),
	/// A PDF (or another file the platform reads) at this path on this
	/// machine (`ExternalView`).
	External(&'a Path),
	/// An audio file at this path on this machine (`AudioView`, streamed from
	/// disk).
	Audio(&'a Path),
	/// A video file at this path on this machine (`VideoView`, streamed from
	/// disk).
	Video(&'a Path),
	/// No built-in preview is available for this kind of file.
	NoPreview(Kind),
	/// Nothing to draw: a card with `icon`, `title` and `detail` (binary, too
	/// large, missing, failed).
	Card {
		/// The card's icon, from any app's set.
		icon:   AnyIcon,
		/// Its title line.
		title:  &'a str,
		/// The line under it.
		detail: &'a str,
	},
}

impl<'a> Media<'a> {
	/// The media of a file classified as `kind` ([`crate::sniff`]):
	/// Image/Vector → Picture, Model → Model, External, Audio and Video shown
	/// from `local` when it is given (else a Card saying it needs a local
	/// copy), anything else → a "No preview" Card naming the kind.
	pub fn of(kind: Kind, bytes: &'a Arc<[u8]>, local: Option<&'a Path>) -> Self {
		match kind {
			Kind::Image | Kind::Vector => Self::Picture(bytes),
			Kind::Model => Self::Model(bytes),
			Kind::External | Kind::Audio | Kind::Video => {
				local.map_or(Self::NoPreview(kind), |path| Self::on_disk(kind, path))
			},
			_ => Self::NoPreview(kind),
		}
	}

	/// A file of `kind` shown from `path` on this machine, never read whole:
	/// audio and video in their players, anything else (a PDF) in the
	/// platform's reader.
	pub const fn on_disk(kind: Kind, path: &'a Path) -> Self {
		match kind {
			Kind::Audio => Self::Audio(path),
			Kind::Video => Self::Video(path),
			_ => Self::External(path),
		}
	}
}

/// The facts of what a [`MediaView`] shows ([`MediaView::facts`]).
#[derive(Clone, Debug, PartialEq)]
pub enum MediaFacts {
	/// A picture's.
	Image(ImageFacts),
	/// A 3D model's.
	Model(ModelFacts),
}

/// Which of a [`MediaView`]'s views shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shown {
	/// None: the host shows something else.
	#[default]
	None,
	/// The image view.
	Picture,
	/// The model view.
	Model,
	/// The external view (or the card standing in for it).
	External,
	/// The audio player.
	Audio,
	/// The video player.
	Video,
	/// The card.
	Card,
}

/// The card: `.ed-mcard` holding an `.ed-meta` (the file view's metadata
/// card look).
struct Card {
	/// `.ed-mcard`.
	root:   NodeId,
	/// `.ed-meta`: hosts may add an action row.
	body:   NodeId,
	/// `.ed-meta-ic`.
	icon:   NodeId,
	/// `.ed-meta-t`.
	title:  NodeId,
	/// `.ed-meta-note`.
	detail: NodeId,
	/// What it shows.
	shown:  Option<(AnyIcon, String, String)>,
}

impl Card {
	/// Mounts an empty card into `parent`.
	fn mount<A: 'static>(ui: &mut Ui<A>, parent: NodeId) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-mcard">
				<div ref=body class="ed-meta" role="status">
					<span ref=icon class="ed-meta-ic"/>
					<div ref=title class="ed-meta-t"/>
					<div ref=detail class="ed-meta-note"/>
				</div>
			</div>
		);
		Self {
			root:   r.root,
			body:   r.body,
			icon:   r.icon,
			title:  r.title,
			detail: r.detail,
			shown:  None,
		}
	}

	/// Shows `icon`, `title` and `detail` unless they show already.
	fn set<A: 'static>(&mut self, ui: &mut Ui<A>, icon: AnyIcon, title: &str, detail: &str) {
		if self
			.shown
			.as_ref()
			.is_some_and(|(i, t, d)| *i == icon && t == title && d == detail)
		{
			return;
		}
		ui.clear_children(self.icon);
		Component::<A>::mount(icon, ui, self.icon);
		ui.set_text(self.title, title);
		ui.set_text(self.detail, detail);
		ui.set_attr(
			self.body,
			"aria-label",
			stencil_i18n::tr!("media_preview.card_aria", title = title, detail = detail),
		);
		self.shown = Some((icon, title.to_owned(), detail.to_owned()));
	}
}

/// The common media viewer (see the module docs).
pub struct MediaView {
	/// The host's id for the views (their handlers ask the host with it).
	id:            u64,
	/// Where the views mount.
	parent:        NodeId,
	/// Where their controls mount (zoom menu, `ⓘ`).
	tools:         NodeId,
	/// The image view, mounted on first need.
	image:         Option<ImageView>,
	/// The model view, mounted on first need.
	model:         Option<ModelView>,
	/// The external view, mounted on first need.
	external:      Option<ExternalView>,
	/// The audio player, mounted on first need.
	audio:         Option<AudioView>,
	/// The video player, mounted on first need.
	video:         Option<VideoView>,
	/// The players play into a silent deterministic sink (a host's ephemeral
	/// session: headless shots).
	headless:      bool,
	/// The card, mounted on first need.
	card:          Option<Card>,
	/// Which view shows.
	shown:         Shown,
	/// The bytes the image view shows.
	picture:       Option<Arc<[u8]>>,
	/// The bytes the model view shows.
	model_bytes:   Option<Arc<[u8]>>,
	/// The path the external view shows.
	path:          Option<PathBuf>,
	/// The external file's name (its card's title when it cannot show).
	name:          String,
	/// The link the picture joins (now and when it mounts).
	link:          Option<Link>,
	/// An external file that cannot show here swaps in the card (off: the
	/// host shows its own, as the file view's metadata card).
	external_card: bool,
	/// The model facts last seen (their change is reported).
	model_facts:   Option<ModelFacts>,
	/// What shows changed since the host last asked.
	facts_changed: bool,
	/// A finger drives the views ([`MediaView::set_touch`]).
	touch:         bool,
	/// The image view keeps its pointer readout ([`MediaView::with_readout`]).
	readout:       bool,
}

impl MediaView {
	/// An empty viewer for host id `id` ([`EditorHost::media`] and
	/// [`EditorHost::image`] are asked with it): views mount into `parent`
	/// on first need, their controls (zoom menu, `ⓘ`) into `tools`.
	pub const fn new(parent: NodeId, tools: NodeId, id: u64) -> Self {
		Self {
			id,
			parent,
			tools,
			image: None,
			model: None,
			external: None,
			audio: None,
			video: None,
			headless: false,
			card: None,
			shown: Shown::None,
			picture: None,
			model_bytes: None,
			path: None,
			name: String::new(),
			link: None,
			external_card: true,
			model_facts: None,
			facts_changed: false,
			touch: false,
			readout: false,
		}
	}

	/// The image view keeps the color under the pointer current, for a host
	/// that shows it ([`ImageView::set_readout`]).
	#[must_use]
	pub const fn with_readout(mut self) -> Self {
		self.readout = true;
		self
	}

	/// The players play into a silent deterministic sink when `headless`
	/// ([`AudioView::set_headless`], [`VideoView::set_headless`]): a host's
	/// ephemeral session.
	#[must_use]
	pub const fn with_headless(mut self, headless: bool) -> Self {
		self.headless = headless;
		self
	}

	/// Whether a finger drives the views (a phone): the image's and the
	/// model's phone parts in the tools slot ([`ImageView::set_touch`],
	/// [`ModelView::set_touch`]), now and as they mount.
	pub fn set_touch<A: EditorHost>(&mut self, ui: &mut Ui<A>, on: bool) {
		if self.touch == on {
			return;
		}
		self.touch = on;
		let id = self.id;
		if let Some(image) = self.image.as_mut() {
			image.set_touch(ui, on, id);
		}
		if let Some(model) = self.model.as_mut() {
			model.set_touch(ui, on);
		}
	}

	/// The file view shows its own metadata card for an external file the
	/// platform cannot show here, so the viewer shows none.
	pub(crate) const fn without_external_card(mut self) -> Self {
		self.external_card = false;
		self
	}

	/// Shows `media` named `name` (the file's path or name: decoders, menus,
	/// labels; models resolve their sibling files against it); cheap when it
	/// is what shows already ([`Arc::ptr_eq`] on bytes, the same path, the
	/// same card text). Hides the other views (they keep their state).
	pub fn show<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		media: Media<'_>,
		name: &str,
		waker: &Wake,
	) {
		match media {
			Media::Picture(bytes) => {
				self.reveal(ui, Shown::Picture);
				if self.picture.as_ref().is_some_and(|s| Arc::ptr_eq(s, bytes)) {
					return;
				}
				self.picture = Some(Arc::clone(bytes));
				self
					.ensure_image(ui)
					.load(ui, Arc::clone(bytes), name, waker);
			},
			Media::Model(bytes) => {
				self.reveal(ui, Shown::Model);
				if self
					.model_bytes
					.as_ref()
					.is_some_and(|s| Arc::ptr_eq(s, bytes))
				{
					return;
				}
				self.model_bytes = Some(Arc::clone(bytes));
				self
					.ensure_model(ui)
					.load(ui, Arc::clone(bytes), name, waker);
			},
			Media::External(path) => {
				self.reveal(ui, Shown::External);
				if self.external.is_some() && self.path.as_deref() == Some(path) {
					return;
				}
				self.path = Some(path.to_owned());
				name.clone_into(&mut self.name);
				self.ensure_external(ui).show(
					ui,
					Some(path),
					name,
					&stencil_i18n::tr!("media_preview.not_local"),
				);
				self.sync_external(ui);
			},
			Media::Audio(path) => {
				self.reveal(ui, Shown::Audio);
				name.clone_into(&mut self.name);
				self.ensure_audio(ui, waker).show_path(ui, path, name);
			},
			Media::Video(path) => {
				self.reveal(ui, Shown::Video);
				name.clone_into(&mut self.name);
				self.ensure_video(ui, waker).show_path(ui, path);
			},
			Media::NoPreview(kind) => {
				let (icon, detail) = match kind {
					Kind::External => (Icon::File.any(), stencil_i18n::tr!("media_preview.not_local")),
					Kind::Code | Kind::Markdown | Kind::Markup => {
						(kind.icon().any(), stencil_i18n::tr!("media_preview.text"))
					},
					Kind::Hex => (kind.icon().any(), stencil_i18n::tr!("media_preview.binary")),
					Kind::Document => (kind.icon().any(), stencil_i18n::tr!("media_preview.word")),
					Kind::Archive => (kind.icon().any(), kind.label()),
					Kind::Diagram => (kind.icon().any(), kind.label()),
					Kind::Slides => (kind.icon().any(), kind.label()),
					Kind::Font => (kind.icon().any(), kind.label()),
					Kind::Audio | Kind::Video => (kind.icon().any(), kind.label()),
					_ => (kind.icon().any(), stencil_i18n::tr!("media_preview.unsupported")),
				};
				self.show_card(ui, icon, &stencil_i18n::tr!("media_preview.title"), &detail);
			},
			Media::Card { icon, title, detail } => self.show_card(ui, icon, title, detail),
		}
	}

	/// Mounts or updates the metadata card and clears the previous source.
	fn show_card<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		icon: AnyIcon,
		title: &str,
		detail: &str,
	) {
		let parent = self.parent;
		self
			.card
			.get_or_insert_with(|| Card::mount(ui, parent))
			.set(ui, icon, title, detail);
		self.reveal(ui, Shown::Card);
		// A card stands in for whatever showed: showing that again
		// loads it again.
		self.picture = None;
		self.model_bytes = None;
		self.path = None;
	}

	/// Hides everything (the host shows something else in `parent`, e.g.
	/// the file view's text modes).
	pub fn hide<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.reveal(ui, Shown::None);
	}

	/// Shows view `shown`, hiding the others (they keep their state); views
	/// not mounted yet take their visibility as they mount.
	pub(crate) fn reveal<A: 'static>(&mut self, ui: &mut Ui<A>, shown: Shown) {
		if self.shown != shown {
			// A hidden player falls silent.
			if self.shown == Shown::Audio
				&& let Some(audio) = &self.audio
			{
				audio.pause();
			}
			if self.shown == Shown::Video
				&& let Some(video) = &self.video
			{
				video.pause();
			}
			self.shown = shown;
			self.facts_changed = true;
		}
		self.apply(ui);
	}

	/// Toggles every mounted view's `ed-off` by what shows.
	fn apply<A: 'static>(&self, ui: &mut Ui<A>) {
		if let Some(image) = &self.image {
			off(ui, [image.root(), image.tools()], self.shown != Shown::Picture);
		}
		if let Some(model) = &self.model {
			off(ui, [model.root(), model.tools()], self.shown != Shown::Model);
		}
		let unavailable = self
			.external
			.as_ref()
			.is_some_and(|e| e.unavailable().is_some());
		if let Some(external) = &self.external {
			ui.toggle_class(external.root(), "ed-off", self.shown != Shown::External || unavailable);
		}
		if let Some(audio) = &self.audio {
			ui.toggle_class(audio.root(), "ed-off", self.shown != Shown::Audio);
		}
		if let Some(video) = &self.video {
			ui.toggle_class(video.root(), "ed-off", self.shown != Shown::Video);
		}
		if let Some(card) = &self.card {
			ui.toggle_class(card.root, "ed-off", !self.card_shown(unavailable));
		}
	}

	/// Whether the card shows (`unavailable`: the external file cannot).
	fn card_shown(&self, unavailable: bool) -> bool {
		self.shown == Shown::Card
			|| (self.shown == Shown::External && unavailable && self.external_card)
	}

	/// Joins `link` (pan/zoom compare; `None`: on its own again); applies to
	/// the picture now and when it mounts later.
	pub fn link(&mut self, link: Option<&Link>) {
		self.link = link.cloned();
		if let Some(image) = self.image.as_mut() {
			image.link(link);
		}
	}

	/// The image view, when mounted.
	pub const fn image(&self) -> Option<&ImageView> {
		self.image.as_ref()
	}

	/// The image view, when mounted (hosts: [`EditorHost::image`], the SVG
	/// source preview, menus).
	pub const fn image_mut(&mut self) -> Option<&mut ImageView> {
		self.image.as_mut()
	}

	/// The bytes of the picture showing (Tern's surface media open them in
	/// its lightbox); `None` while a model, external file, card or nothing
	/// shows.
	pub fn picture(&self) -> Option<&Arc<[u8]>> {
		self
			.picture
			.as_ref()
			.filter(|_| self.shown == Shown::Picture)
	}

	/// Mounts the image view (on the viewer's link) unless it is there.
	pub fn ensure_image<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> &mut ImageView {
		let (parent, tools, id, readout) = (self.parent, self.tools, self.id, self.readout);
		let fresh = self.image.is_none();
		let link = self.link.as_ref();
		let image = self.image.get_or_insert_with(|| {
			let mut view = ImageView::mount(ui, parent, tools, id);
			view.link(link);
			view.set_readout(readout);
			view
		});
		if fresh {
			off(ui, [image.root(), image.tools()], self.shown != Shown::Picture);
			if self.touch {
				image.set_touch(ui, true, id);
			}
		}
		image
	}

	/// The model view, when mounted.
	pub const fn model(&self) -> Option<&ModelView> {
		self.model.as_ref()
	}

	/// The model view, when mounted.
	pub const fn model_mut(&mut self) -> Option<&mut ModelView> {
		self.model.as_mut()
	}

	/// Mounts the model view unless it is there.
	pub(crate) fn ensure_model<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> &mut ModelView {
		let (parent, tools, id) = (self.parent, self.tools, self.id);
		let fresh = self.model.is_none();
		let model = self
			.model
			.get_or_insert_with(|| ModelView::mount(ui, parent, tools, id));
		if fresh {
			off(ui, [model.root(), model.tools()], self.shown != Shown::Model);
			if self.touch {
				model.set_touch(ui, true);
			}
		}
		model
	}

	/// The external view, when mounted (the host's covering and focus policy
	/// for its page).
	pub const fn external(&self) -> Option<&ExternalView> {
		self.external.as_ref()
	}

	/// The external view, when mounted.
	pub const fn external_mut(&mut self) -> Option<&mut ExternalView> {
		self.external.as_mut()
	}

	/// Mounts the external view unless it is there.
	pub(crate) fn ensure_external<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> &mut ExternalView {
		let (parent, id) = (self.parent, self.id);
		let fresh = self.external.is_none();
		let shown = self.shown == Shown::External;
		let external = self
			.external
			.get_or_insert_with(|| ExternalView::mount(ui, parent, id));
		if fresh {
			ui.toggle_class(external.root(), "ed-off", !shown);
		}
		external
	}

	/// The audio player, when mounted (hosts: [`EditorHost::audio`]).
	pub const fn audio_mut(&mut self) -> Option<&mut AudioView> {
		self.audio.as_mut()
	}

	/// Mounts the audio player unless it is there.
	fn ensure_audio<A: EditorHost>(&mut self, ui: &mut Ui<A>, waker: &Wake) -> &mut AudioView {
		let (parent, id, headless) = (self.parent, self.id, self.headless);
		let fresh = self.audio.is_none();
		let shown = self.shown == Shown::Audio;
		let audio = self.audio.get_or_insert_with(|| {
			let mut view = AudioView::mount(ui, parent, id, waker);
			view.set_headless(headless);
			view
		});
		if fresh {
			ui.toggle_class(audio.root(), "ed-off", !shown);
		}
		audio
	}

	/// The video player, when mounted (hosts: [`EditorHost::video`]).
	pub const fn video_mut(&mut self) -> Option<&mut VideoView> {
		self.video.as_mut()
	}

	/// Mounts the video player unless it is there.
	fn ensure_video<A: EditorHost>(&mut self, ui: &mut Ui<A>, waker: &Wake) -> &mut VideoView {
		let (parent, id, headless) = (self.parent, self.id, self.headless);
		let fresh = self.video.is_none();
		let shown = self.shown == Shown::Video;
		let video = self.video.get_or_insert_with(|| {
			let mut view = VideoView::mount(ui, parent, id, waker);
			view.set_headless(headless);
			view
		});
		if fresh {
			ui.toggle_class(video.root(), "ed-off", !shown);
		}
		video
	}

	/// Swaps the card in or out when the external view's availability
	/// changed (the engine failed, or a page loaded); not for hosts showing
	/// their own card.
	fn sync_external<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if !self.external_card {
			return;
		}
		let Some(external) = self.external.as_mut() else {
			return;
		};
		if !external.take_changed() {
			return;
		}
		if let Some(reason) = external.unavailable() {
			let parent = self.parent;
			self
				.card
				.get_or_insert_with(|| Card::mount(ui, parent))
				.set(ui, Icon::File.any(), &self.name, reason);
		}
		self.apply(ui);
	}

	/// The shown card's `.ed-meta` node (hosts may add an action row, e.g.
	/// "Pull LFS objects"); `None` while no card shows.
	pub fn card(&self) -> Option<NodeId> {
		let unavailable = self
			.external
			.as_ref()
			.is_some_and(|e| e.unavailable().is_some());
		self
			.card
			.as_ref()
			.filter(|_| self.card_shown(unavailable))
			.map(|c| c.body)
	}

	/// A model's sibling file arrived (the host's answer to
	/// [`EditorHost::asset`]; `Err`: why it could not be read), as
	/// [`ModelView::asset`]. Ignored without a model view.
	pub fn asset<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		path: &str,
		bytes: Result<Arc<[u8]>, String>,
	) {
		if let Some(model) = self.model.as_mut() {
			model.asset(ui, path, bytes);
		}
	}

	/// The facts of what shows ([`ImageView::facts`], [`ModelView::facts`]);
	/// `None` for externals, audio, video, cards and nothing.
	pub fn facts(&self) -> Option<MediaFacts> {
		match self.shown {
			Shown::Picture => self.image.as_ref().map(|v| MediaFacts::Image(v.facts())),
			Shown::Model => self.model.as_ref().map(|v| MediaFacts::Model(v.facts())),
			Shown::None | Shown::External | Shown::Audio | Shown::Video | Shown::Card => None,
		}
	}

	/// Whether [`Self::facts`] changed since the last call (another view
	/// shows, a zoom, a frame, a pointer readout, a model parsed).
	pub fn take_facts_changed(&mut self) -> bool {
		let mut changed = std::mem::replace(&mut self.facts_changed, false);
		if self.shown == Shown::Picture
			&& let Some(image) = self.image.as_mut()
		{
			changed |= image.take_facts_changed();
		}
		changed
	}

	/// Whether what shows finished its background work: the picture decoded
	/// and on screen or failed ([`ImageView::settled`]), the model parsed
	/// with its files ([`ModelView::settled`]), the external page loaded or
	/// unavailable; trivially for cards and nothing.
	pub fn settled(&self) -> bool {
		match self.shown {
			Shown::Picture => self.image.as_ref().is_none_or(ImageView::settled),
			Shown::Model => self.model.as_ref().is_some_and(ModelView::settled),
			Shown::External => self
				.external
				.as_ref()
				.is_none_or(|e| e.loaded() || e.unavailable().is_some()),
			Shown::Audio => self.audio.as_ref().is_none_or(AudioView::settled),
			Shown::Video => self.video.as_ref().is_none_or(VideoView::settled),
			Shown::None | Shown::Card => true,
		}
	}

	/// Unmounts every view and the card, releasing textures.
	pub fn unmount<A: 'static>(self, ui: &mut Ui<A>) {
		if let Some(image) = self.image {
			image.unmount(ui);
		}
		if let Some(model) = self.model {
			model.unmount(ui);
		}
		if let Some(external) = self.external {
			external.unmount(ui);
		}
		if let Some(mut audio) = self.audio {
			audio.release(ui);
			if ui.contains(audio.root()) {
				ui.remove(audio.root());
			}
		}
		if let Some(mut video) = self.video {
			video.release(ui);
			if ui.contains(video.root()) {
				ui.remove(video.root());
			}
		}
		if let Some(card) = self.card
			&& ui.contains(card.root)
		{
			ui.remove(card.root);
		}
	}

	/// Advances what shows other than the picture ([`tick`] ticks pictures
	/// together): the model view, its facts, the external card swap.
	fn tick_own<A: EditorHost>(&mut self, ui: &mut Ui<A>, now: f64) -> bool {
		let mut more = false;
		if self.shown == Shown::Model
			&& let Some(model) = self.model.as_mut()
		{
			more |= model.tick(ui, now);
			let facts = model.facts();
			if self.model_facts.as_ref() != Some(&facts) {
				self.model_facts = Some(facts);
				self.facts_changed = true;
			}
		}
		if self.shown == Shown::Audio
			&& let Some(audio) = self.audio.as_mut()
		{
			more |= audio.tick(ui, now);
		}
		if self.shown == Shown::Video
			&& let Some(video) = self.video.as_mut()
		{
			more |= video.tick(ui, now);
		}
		self.sync_external(ui);
		more
	}

	/// The image view while it shows (the one [`tick`] ticks).
	fn ticking(view: &mut Self) -> Option<&mut ImageView> {
		if view.shown == Shown::Picture {
			view.image.as_mut()
		} else {
			None
		}
	}
}

/// Toggles `ed-off` on `nodes`.
fn off<A: 'static>(ui: &mut Ui<A>, nodes: [NodeId; 2], hidden: bool) {
	for node in nodes {
		ui.toggle_class(node, "ed-off", hidden);
	}
}

/// Ticks `views` to `now` (ms): models, external cards, and the shown
/// pictures, linked ones moving together as [`link::tick`] moves them.
/// Returns whether frames are needed.
pub fn tick<A: EditorHost>(ui: &mut Ui<A>, views: &mut [&mut MediaView], now: f64) -> bool {
	let mut more = false;
	for view in views.iter_mut() {
		more |= view.tick_own(ui, now);
	}
	more |= link::tick_by(ui, views, now, |view| MediaView::ticking(view));
	// A touch zoom passed or landed on Fit or 100%: a light tick.
	if views
		.iter_mut()
		.filter_map(|view| view.image.as_mut())
		.fold(false, |any, image| image.take_detent() | any)
	{
		ui.after(0.0, |app: &mut A| app.feel(stencil_code::Feel::Light));
	}
	more
}

#[cfg(test)]
mod tests {
	use std::{path::Path, sync::Arc};

	use stencil_code::Kind;

	use super::Media;

	// Audio and video files used to fall through to the "No preview" card, so
	// a surface's `media` node never played them.
	#[test]
	fn audio_and_video_play_from_a_local_path_and_need_one() {
		let bytes: Arc<[u8]> = Arc::from(&b"\0\0\0\x18ftypmp42"[..]);
		let path = Path::new("/tmp/clip");
		assert!(matches!(Media::of(Kind::Audio, &bytes, Some(path)), Media::Audio(p) if p == path));
		assert!(matches!(Media::of(Kind::Video, &bytes, Some(path)), Media::Video(p) if p == path));
		assert!(matches!(Media::of(Kind::Audio, &bytes, None), Media::NoPreview(Kind::Audio)));
		assert!(matches!(Media::of(Kind::Video, &bytes, None), Media::NoPreview(Kind::Video)));
		assert!(
			matches!(Media::of(Kind::External, &bytes, Some(path)), Media::External(p) if p == path)
		);
		assert!(matches!(Media::on_disk(Kind::Audio, path), Media::Audio(_)));
		assert!(matches!(Media::on_disk(Kind::Video, path), Media::Video(_)));
		assert!(matches!(Media::on_disk(Kind::External, path), Media::External(_)));
	}
}
