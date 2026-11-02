//! What a document takes from its host and hands back to it: the host's
//! settings and capabilities ([`HostConfig`]), the one-shot requests it
//! makes of the host ([`HostRequest`]), and the stage state drivers read.

use crate::{
	Dirty, Document, FlushTimes, Node, PaintCounts, anim,
	input::{self, DragOut, EditMenu, InputState, PointerType},
	layout, paint, style,
};

/// The host's settings and capabilities a document's input follows: the
/// driver sets the platform's capabilities, the app the user's preferences
/// ([`Document::set_host_config`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostConfig {
	/// Whether scrolling rubber-bands past a scroll container's ends (touch
	/// pans here; trackpad views like terminal grids and code views consult
	/// it too). On by default.
	pub rubber_band:       bool,
	/// Whether the engine coasts trackpad scrolls on after the fingers lift
	/// (momentum-phase Wheel events): for hosts whose platform ends them
	/// without momentum, where kinetic scrolling is the client's job
	/// (Wayland's `axis_stop`, an iPad trackpad's pan). Off by default:
	/// AppKit, Windows and browsers supply the momentum themselves.
	pub kinetic_wheel:     bool,
	/// Whether pens touch the screen they point at (iOS, Android): a pen
	/// pressed while no finger is down then pans, taps and long-presses as a
	/// finger does and starts no text selection, though it still hovers
	/// ([`crate::input`]'s touch rules). Off by default: a desktop tablet's
	/// pen is a precise pointer, like a mouse.
	pub direct_pens:       bool,
	/// Whether the host shows the system edit menu
	/// ([`Document::show_edit_menu`], iOS and Android): a long press that
	/// selects text offers Copy there when the finger lifts; without one it
	/// opens the context menu instead. Off by default.
	pub edit_menus:        bool,
	/// Whether the host's own text interaction edits the focused text field
	/// (iOS `UITextInteraction`): it draws the field's caret, selection,
	/// handles and loupe, and touches on the field place its caret, select
	/// and open the edit menu. The document then paints neither caret nor
	/// selection in the focused field and leaves long presses on it to the
	/// host; an app drawing the text it keeps for an input
	/// ([`Document::set_host_text`]) hides its own caret and selection
	/// there. Off by default.
	pub text_interaction:  bool,
	/// The drag handles a selection made by touch shows at its ends
	/// (Android, and iOS outside the field its text interaction edits):
	/// dragging one moves that end while the host's loupe
	/// ([`HostRequest::Loupe`]) magnifies it. None by default.
	pub selection_handles: SelectionHandles,
	/// Whether fingers moving together that never scroll (three on a trackpad,
	/// two on a touch screen, and discrete three-finger swipes) are offered as
	/// [`crate::EventKind::Swipe`]s; off, they do nothing. On by default.
	pub finger_swipes:     bool,
	/// What wheel and trackpad scroll travel is multiplied by before it is
	/// dispatched (a user's scroll speed): every Wheel event's handlers and
	/// default scrolling see the scaled delta. 1 by default.
	pub wheel_scale:       f32,
	/// Whether discrete mouse-wheel travel glides with [`crate::WheelScroll`].
	/// On by default; precise trackpad/touch deltas stay direct. Reduced
	/// motion overrides this preference. Disabling it resolves pending wheel
	/// travel on the next [`Document::update`] instead of discarding distance.
	pub smooth_scroll:     bool,
}

impl Default for HostConfig {
	fn default() -> Self {
		Self {
			rubber_band:       true,
			kinetic_wheel:     false,
			direct_pens:       false,
			edit_menus:        false,
			text_interaction:  false,
			selection_handles: SelectionHandles::None,
			finger_swipes:     true,
			wheel_scale:       1.0,
			smooth_scroll:     true,
		}
	}
}

/// The platform look of the drag handles at a touch selection's ends
/// ([`HostConfig::selection_handles`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionHandles {
	/// No handles: a touch selection cannot be dragged wider.
	#[default]
	None,
	/// iOS's: a bar the height of the line at each end, a dot above the
	/// start's and below the end's.
	Lollipop,
	/// Android's: a teardrop hanging below each end, pointing at it.
	Teardrop,
}

/// A one-shot request a document makes of its host, which drivers take
/// with [`Document::drain_host_requests`] after every turn and carry out
/// (or drop, where the platform has no such thing).
#[derive(Clone, Debug, PartialEq)]
pub enum HostRequest {
	/// Read the system primary selection and deliver it to the focused edit
	/// context exactly like a paste, at its caret (a middle click; platforms
	/// without a primary selection ignore it).
	PastePrimary,
	/// A finger or pen tapped (its press clicked): hosts with a software
	/// keyboard bring it up for the focused field now, not when a touch pans
	/// or long-presses.
	Tapped(PointerType),
	/// Show the system edit menu ([`Document::show_edit_menu`]), replacing
	/// one shown; hosts without one drop it.
	EditMenu(EditMenu),
	/// Magnify the document around a viewport point with the system loupe
	/// (a selection handle being dragged), or (`None`) put it away; hosts
	/// without one drop it.
	Loupe(Option<[f32; 2]>),
	/// Put `text` on the clipboard, with `html` as its HTML flavor when set.
	Clipboard {
		/// The plain-text flavor.
		text: String,
		/// The HTML flavor (rendered Markdown, a table).
		html: Option<String>,
	},
	/// A view's selected text for the system primary selection (what a
	/// middle click pastes in other apps): Linux owns `PRIMARY` with it,
	/// other platforms drop it.
	PrimarySelection(String),
	/// A view took typing: hide the system pointer until the mouse moves,
	/// where the platform does so while typing.
	HidePointer,
	/// Start the drag out of the window requested with
	/// [`Document::start_drag`] (hosts that drag nothing out of the window
	/// call [`crate::Ui::drag_inside`] before draining instead).
	StartDrag(DragOut),
}

impl Document {
	/// The host's settings and capabilities ([`HostConfig`]).
	pub const fn host_config(&self) -> &HostConfig {
		&self.host
	}

	/// Replaces the host's settings and capabilities: the driver's platform
	/// capabilities and the app's user preferences, read by the next input.
	pub const fn set_host_config(&mut self, config: HostConfig) {
		self.host = config;
	}

	/// Appends the requests made of the host since the last drain to `out`,
	/// in the order hosts carry them out ([`HostRequest`]).
	pub fn drain_host_requests(&mut self, out: &mut Vec<HostRequest>) {
		self.input.drain_host_requests(out);
	}

	/// Puts `text` on the clipboard: the host takes it after this turn,
	/// replacing what an earlier copy of the turn put there.
	pub fn copy(&mut self, text: String) {
		self.input.copied = Some(text);
		self.input.copied_html = None;
	}

	/// Puts `text` on the clipboard with its HTML flavor `html` (rendered
	/// Markdown, a table).
	pub fn copy_html(&mut self, text: String, html: String) {
		self.input.copied = Some(text);
		self.input.copied_html = Some(html);
	}

	/// The text copied this turn that the host has yet to take.
	pub fn copied(&self) -> Option<&str> {
		self.input.copied.as_deref()
	}

	/// Offers a view's selected `text` as the system primary selection
	/// ([`HostRequest::PrimarySelection`]).
	pub fn set_primary_selection(&mut self, text: String) {
		self.input.primary = Some(text);
	}

	/// Asks the host to paste the primary selection at the focused edit
	/// context's caret ([`HostRequest::PastePrimary`]).
	pub const fn paste_primary(&mut self) {
		self.input.paste_primary = true;
	}

	/// Asks the host to hide the system pointer while typing
	/// ([`HostRequest::HidePointer`]).
	pub const fn hide_pointer(&mut self) {
		self.input.hide_pointer = true;
	}

	/// Pointer, focus, selection and gesture state.
	pub const fn input(&self) -> &InputState {
		&self.input
	}

	/// Stylesheets and cascade state.
	pub const fn styles(&self) -> &style::Styles {
		&self.styles
	}

	/// Animation timeline state.
	pub const fn anim(&self) -> &anim::AnimState {
		&self.anim
	}

	/// Layout state.
	pub const fn layout(&self) -> &layout::LayoutState {
		&self.layout
	}

	/// Display list and layer caches.
	pub const fn paint(&self) -> &paint::PaintState {
		&self.paint
	}

	/// Style and layout time spent in [`Document::flush`] since a driver
	/// last took it ([`Document::take_flush_times`]).
	pub const fn flush_times(&self) -> &FlushTimes {
		&self.flush_times
	}

	/// Takes the style and layout time spent since the last take (frame
	/// profiling).
	pub fn take_flush_times(&mut self) -> FlushTimes {
		std::mem::take(&mut self.flush_times)
	}

	/// Takes the fragment work of the paints since the last take (the
	/// window's perf sampler).
	pub fn take_paint_counts(&mut self) -> PaintCounts {
		std::mem::take(&mut self.paint_counts)
	}

	/// The elements behind [`Document::flush_times`] recorded so far, while
	/// recording ([`Document::set_work_trace`]).
	#[cfg(feature = "inspect")]
	pub const fn work_trace(&self) -> Option<&crate::WorkTrace> {
		self.work_trace.as_ref()
	}

	/// Starts recording the elements behind [`Document::flush_times`] into
	/// a fresh trace (`on`), or stops (a driver's diagnostic).
	#[cfg(feature = "inspect")]
	pub fn set_work_trace(&mut self, on: bool) {
		self.work_trace = on.then(crate::WorkTrace::default);
	}

	/// Takes the trace recorded so far, recording on into a fresh one;
	/// `None` while not recording.
	#[cfg(feature = "inspect")]
	pub fn take_work_trace(&mut self) -> Option<crate::WorkTrace> {
		self.work_trace.as_mut().map(std::mem::take)
	}
}

impl Node {
	/// Cascade output.
	pub const fn style(&self) -> &style::NodeStyle {
		&self.style
	}

	/// Running transitions and animations.
	pub const fn anim(&self) -> &anim::NodeAnim {
		&self.anim
	}

	/// Box geometry.
	pub const fn layout(&self) -> &layout::NodeLayout {
		&self.layout
	}

	/// Paint caches and layer bookkeeping.
	pub const fn paint(&self) -> &paint::NodePaint {
		&self.paint
	}

	/// Text-field and pointer bookkeeping.
	pub const fn input(&self) -> &input::NodeInput {
		&self.input
	}

	/// Pending pipeline work.
	pub const fn dirty(&self) -> Dirty {
		self.dirty
	}
}
