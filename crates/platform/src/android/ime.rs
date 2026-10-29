//! The Java input connection's edits, delivered on the native event loop,
//! and the window insets the activity pushes for input handling.
//! Keyboard commits and its explicit keys share one queue: Enter must not
//! overtake the text the keyboard just committed.

use std::{
	cell::Cell,
	ffi::c_void,
	sync::{
		OnceLock,
		atomic::{AtomicBool, AtomicI32, Ordering},
	},
};

use android_activity::{
	AndroidApp, AndroidAppWaker,
	input::{Keycode, MetaState},
};
use jni::{
	EnvUnowned, JavaVM, NativeMethod,
	errors::ThrowRuntimeExAndDefault,
	jni_sig, jni_str,
	objects::{JClass, JObject, JString, JValue},
	sys::{jboolean, jint, jlong},
};

use super::input::VirtualKey;
use crate::{EditCommand, input::utf16_to_byte};

/// The most Backspace or Delete presses one [`Edit::Delete`] side replays.
const MAX_DELETE: usize = 64;

/// One editing operation, in the keyboard's order.
pub(super) enum Edit {
	/// Committed text, not synthetic key presses; a lone newline outside a
	/// composition is the keyboard's Return, delivered as Enter.
	Text(String),
	/// Composition and its UTF-8 selection.
	Preedit { text: String, cursor: (usize, usize) },
	/// Backspace (`before`) and Delete (`after`) presses for a deletion
	/// reaching past the input connection's composing buffer, as keys since
	/// terminals need them. The connection converts the input method's
	/// UTF-16 units or code points into characters over the text it
	/// committed itself, and counts one press per unit beyond that. Each side
	/// is clamped to [`MAX_DELETE`], since an input method may ask for any
	/// count up to `Integer.MAX_VALUE`.
	Delete { before: usize, after: usize },
	/// An input connection's context-menu action.
	Command(EditCommand),
	/// An explicit IME key (Backspace, Enter, arrows, or a shortcut).
	Key(VirtualKey),
}

/// An operation from one particular input connection.
struct Pending {
	generation: i64,
	edit:       Edit,
}

/// Java callbacks can only enqueue work; they never enter the native UI.
/// Opened links ride the same bridge on their own queue: they belong to no
/// input connection.
struct Bridge {
	sender: flume::Sender<Pending>,
	urls:   flume::Sender<String>,
	wake:   AndroidAppWaker,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

/// The software keyboard is visible, as the activity last pushed it.
static KEYBOARD_VISIBLE: AtomicBool = AtomicBool::new(false);

/// The system Back gesture's left and right insets in device pixels, as the
/// activity last pushed them (zero with button navigation).
static BACK_INSETS: [AtomicI32; 2] = [AtomicI32::new(0), AtomicI32::new(0)];

/// Actual software keyboard visibility, not a stale show request after the
/// system hid it.
pub(super) fn keyboard_visible() -> bool {
	KEYBOARD_VISIBLE.load(Ordering::Relaxed)
}

/// The system Back gesture's `[left, right]` insets in device pixels.
pub(super) fn back_insets() -> [i32; 2] {
	BACK_INSETS
		.each_ref()
		.map(|inset| inset.load(Ordering::Relaxed))
}

/// The native side of the activity's text input connection.
pub(super) struct Ime {
	receiver:      flume::Receiver<Pending>,
	/// Links the activity's VIEW intents carried, in delivery order.
	urls:          flume::Receiver<String>,
	generation:    Cell<i64>,
	/// The focused input's element id while text input is on.
	input:         Cell<Option<u64>>,
	shown:         Cell<bool>,
	/// Whether the native document currently displays a composition.
	pub composing: Cell<bool>,
}

impl Ime {
	/// Registers the native callbacks on the activity subclass loaded by the
	/// APK.
	pub fn new(activity: &AndroidApp) -> jni::errors::Result<Self> {
		let (sender, receiver) = flume::unbounded();
		let (url_sender, urls) = flume::unbounded();
		// SAFETY: the activity owns the VM for the process's lifetime.
		let vm = unsafe { JavaVM::from_raw(activity.vm_as_ptr().cast()) };
		vm.attach_current_thread(|env| -> jni::errors::Result<()> {
			// SAFETY: the activity glue owns this global reference; this
			// borrow neither deletes it nor escapes the attachment.
			let object = unsafe { JObject::from_raw(env, activity.activity_as_ptr().cast()) };
			let class = env.get_object_class(&object)?;
			// SAFETY: nativeEdit, nativeInsets and nativeOpenUrl are static
			// and their Java signatures exactly match native_edit's,
			// native_insets' and native_open_url's JNI arguments and void
			// returns.
			unsafe {
				env.register_native_methods(class, &[
					NativeMethod::from_raw_parts(
						jni_str!("nativeEdit"),
						jni_str!("(JILjava/lang/String;II)V"),
						native_edit as *mut c_void,
					),
					NativeMethod::from_raw_parts(
						jni_str!("nativeInsets"),
						jni_str!("(ZII)V"),
						native_insets as *mut c_void,
					),
					NativeMethod::from_raw_parts(
						jni_str!("nativeOpenUrl"),
						jni_str!("(Ljava/lang/String;)V"),
						native_open_url as *mut c_void,
					),
				])?;
			}
			Ok(())
		})?;
		assert!(
			BRIDGE
				.set(Bridge { sender, urls: url_sender, wake: activity.create_waker() })
				.is_ok(),
			"only one NativeActivity input connection may run"
		);
		// The launch intent's link waits in Java until nativeOpenUrl exists.
		let app = activity.clone();
		activity.run_on_java_main_thread(Box::new(move || {
			// SAFETY: the activity's VM lives for the process.
			let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
			let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
				// SAFETY: the activity glue owns the global reference; only
				// a borrow is used for this call.
				let object = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
				env.call_method(&object, jni_str!("nativeOpenUrlReady"), jni_sig!("()V"), &[])?;
				Ok(())
			});
			if let Err(error) = result {
				tracing::error!(%error, "cannot take Android's opened links");
			}
		}));
		Ok(Self {
			receiver,
			urls,
			generation: Cell::new(0),
			input: Cell::new(None),
			shown: Cell::new(false),
			composing: Cell::new(false),
		})
	}

	/// Keeps focus and keyboard visibility in step without restarting a
	/// composition each frame. `input` is the focused input's element id
	/// while text input is on: turning input on or off, or moving focus to
	/// another input, starts a new connection, so a composition never
	/// commits into a field other than its own. A tap forces another show
	/// request after the user dismissed the keyboard with Back. Returns a
	/// canceled composition.
	pub fn sync(
		&self,
		activity: &AndroidApp,
		input: Option<u64>,
		shown: bool,
		tapped: bool,
	) -> bool {
		let restart = self.input.replace(input) != input;
		let visibility = self.shown.replace(shown) != shown;
		if !restart && !visibility && !tapped {
			return false;
		}
		if restart {
			self
				.generation
				.update(|generation| generation.wrapping_add(1));
		}
		// The old connection's own cancel arrives under its stale generation.
		let canceled = restart && self.composing.replace(false);
		let enabled = input.is_some();
		let generation = self.generation.get();
		let app = activity.clone();
		activity.run_on_java_main_thread(Box::new(move || {
			// SAFETY: the activity's VM lives for the process.
			let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
			let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
				// SAFETY: the activity glue owns the global reference; only
				// a borrow is used for this call.
				let object = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
				env.call_method(&object, jni_str!("setTextInput"), jni_sig!("(JZZ)V"), &[
					JValue::Long(generation),
					JValue::Bool(enabled),
					JValue::Bool(shown),
				])?;
				Ok(())
			});
			if let Err(error) = result {
				tracing::error!(%error, "cannot update Android text input");
			}
		}));
		canceled
	}

	/// The next link a VIEW intent opened.
	pub fn next_url(&self) -> Option<String> {
		self.urls.try_recv().ok()
	}

	/// Discards callbacks from connections invalidated by blur or suspend.
	pub fn next(&self) -> Option<Edit> {
		while let Ok(pending) = self.receiver.try_recv() {
			if self.input.get().is_some() && pending.generation == self.generation.get() {
				return Some(pending.edit);
			}
		}
		None
	}
}

/// Called only by StencilActivity.nativeEdit. EnvUnowned catches Rust
/// panics before they could unwind through the JVM.
extern "system" fn native_edit<'local>(
	mut env: EnvUnowned<'local>,
	_class: JClass<'local>,
	generation: jlong,
	kind: jint,
	text: JString<'local>,
	start: jint,
	end: jint,
) {
	env.with_env(|env| -> jni::errors::Result<()> {
		let Some(bridge) = BRIDGE.get() else {
			return Ok(());
		};
		let count = |n: jint| usize::try_from(n).unwrap_or_default();
		let edit = match kind {
			0 => Edit::Text(text.mutf8_chars(env)?.to_str().into_owned()),
			1 => {
				let text = text.mutf8_chars(env)?.to_str().into_owned();
				let cursor = (utf16_to_byte(&text, count(start)), utf16_to_byte(&text, count(end)));
				Edit::Preedit { text, cursor }
			},
			2 => Edit::Delete {
				before: count(start).min(MAX_DELETE),
				after:  count(end).min(MAX_DELETE),
			},
			3 => Edit::Command(match start {
				16908319 => EditCommand::SelectAll,
				16908320 => EditCommand::Cut,
				16908321 => EditCommand::Copy,
				16908322 => EditCommand::Paste,
				_ => return Ok(()),
			}),
			4..=6 => Edit::Key(VirtualKey {
				code:   Keycode::from(start as u32),
				meta:   MetaState(end as u32),
				typed:  text.mutf8_chars(env)?.to_str().chars().next(),
				down:   kind != 5,
				repeat: kind == 6,
			}),
			_ => return Ok(()),
		};
		if bridge.sender.send(Pending { generation, edit }).is_ok() {
			bridge.wake.wake();
		}
		Ok(())
	})
	.resolve::<ThrowRuntimeExAndDefault>();
}

/// Called only by StencilActivity.nativeOpenUrl on its UI thread, once per
/// VIEW intent delivery (the launch intent's or `onNewIntent`'s).
extern "system" fn native_open_url<'local>(
	mut env: EnvUnowned<'local>,
	_class: JClass<'local>,
	url: JString<'local>,
) {
	env.with_env(|env| -> jni::errors::Result<()> {
		let Some(bridge) = BRIDGE.get() else {
			return Ok(());
		};
		let url = url.mutf8_chars(env)?.to_str().into_owned();
		if bridge.urls.send(url).is_ok() {
			bridge.wake.wake();
		}
		Ok(())
	})
	.resolve::<ThrowRuntimeExAndDefault>();
}

/// Called only by StencilActivity.nativeInsets on its UI thread, whenever
/// keyboard visibility or the Back gesture insets change.
extern "system" fn native_insets<'local>(
	_env: EnvUnowned<'local>,
	_class: JClass<'local>,
	keyboard: jboolean,
	left: jint,
	right: jint,
) {
	KEYBOARD_VISIBLE.store(keyboard, Ordering::Relaxed);
	BACK_INSETS[0].store(left, Ordering::Relaxed);
	BACK_INSETS[1].store(right, Ordering::Relaxed);
}
