//! The text-input document the view shows the input system: only the IME's
//! marked text (the app's fields keep their own text), addressed by UTF-16
//! offsets wrapped in `UITextPosition` / `UITextRange` subclasses.

use objc2::{
	AnyThread, DefinedClass, define_class, msg_send,
	rc::Retained,
	runtime::{Bool, NSObjectProtocol},
};
use objc2_foundation::NSString;

use super::uikit::{UITextPosition, UITextRange};

define_class!(
	// SAFETY:
	// - UITextPosition is an abstract NSObject subclass meant for subclassing;
	//   it has no requirements.
	// - `TextPosition` does not implement `Drop`.
	#[unsafe(super(UITextPosition))]
	#[ivars = usize]
	pub struct TextPosition;

	// SAFETY: `NSObjectProtocol` has no safety requirements.
	unsafe impl NSObjectProtocol for TextPosition {}
);

impl TextPosition {
	/// The position `offset` UTF-16 units into the document.
	pub fn new(offset: usize) -> Retained<Self> {
		let this = Self::alloc().set_ivars(offset);
		// SAFETY: `NSObject`'s designated initializer.
		unsafe { msg_send![super(this), init] }
	}

	/// Its offset.
	pub fn offset(&self) -> usize {
		*self.ivars()
	}
}

/// The ends of a [`TextRange`].
#[derive(Clone, Copy, Debug)]
pub struct Span {
	/// First offset.
	pub start: usize,
	/// Offset past the end.
	pub end:   usize,
}

define_class!(
	// SAFETY:
	// - UITextRange is an abstract NSObject subclass whose `start`, `end`
	//   and `isEmpty` subclasses provide.
	// - `TextRange` does not implement `Drop`.
	#[unsafe(super(UITextRange))]
	#[ivars = Span]
	pub struct TextRange;

	// SAFETY: `NSObjectProtocol` has no safety requirements.
	unsafe impl NSObjectProtocol for TextRange {}

	// SAFETY: the signatures match `UITextRange`'s properties.
	impl TextRange {
		#[unsafe(method_id(start))]
		fn start(&self) -> Retained<UITextPosition> {
			Retained::into_super(TextPosition::new(self.ivars().start))
		}

		#[unsafe(method_id(end))]
		fn end(&self) -> Retained<UITextPosition> {
			Retained::into_super(TextPosition::new(self.ivars().end))
		}

		#[unsafe(method(isEmpty))]
		fn is_empty(&self) -> Bool {
			Bool::new(self.ivars().start == self.ivars().end)
		}
	}
);

impl TextRange {
	/// The range from `a` to `b` (in either order).
	pub fn new(a: usize, b: usize) -> Retained<Self> {
		let this = Self::alloc().set_ivars(Span { start: a.min(b), end: a.max(b) });
		// SAFETY: `NSObject`'s designated initializer.
		unsafe { msg_send![super(this), init] }
	}

	/// Its ends.
	pub fn span(&self) -> Span {
		*self.ivars()
	}
}

/// The offset of `position`, when it is one of ours.
pub fn offset_of(position: Option<&UITextPosition>) -> Option<usize> {
	position?
		.downcast_ref::<TextPosition>()
		.map(TextPosition::offset)
}

/// The ends of `range`, when it is one of ours.
pub fn span_of(range: Option<&UITextRange>) -> Option<Span> {
	range?.downcast_ref::<TextRange>().map(TextRange::span)
}

/// `text`'s length in UTF-16 code units.
pub fn utf16_len(text: &str) -> usize {
	text.chars().map(char::len_utf16).sum()
}

/// The part of `text` between UTF-16 offsets `start` and `end`.
pub fn utf16_slice(text: &str, start: usize, end: usize) -> &str {
	let from = crate::input::utf16_to_byte(text, start);
	let to = crate::input::utf16_to_byte(text, end.max(start));
	&text[from..to]
}

/// An `NSString` of `text`.
pub fn ns(text: &str) -> Retained<NSString> {
	NSString::from_str(text)
}
