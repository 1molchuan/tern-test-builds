//! The Java input connection's edits, delivered on the native event loop.
//! Keyboard commits and its explicit keys share one queue: Enter must not
//! overtake the text the keyboard just committed.

use std::{cell::Cell, ffi::c_void, sync::OnceLock};

use android_activity::{
	AndroidApp, AndroidAppWaker,
	input::{Keycode, MetaState},
};
use jni::{
	EnvUnowned, JavaVM, NativeMethod,
	errors::ThrowRuntimeExAndDefault,
	jni_sig, jni_str,
	objects::{JClass, JObject, JString, JValue},
	sys::{jint, jlong},
};

use super::input::VirtualKey;
use crate::{EditCommand, input::utf16_to_byte};

/// One editing operation, in the keyboard's order.
pub(super) enum Edit {
	/// Committed text, not synthetic key presses.
	Text(String),
	/// Composition and its UTF-8 selection.
	Preedit { text: String, cursor: (usize, usize) },
	/// Delete-key requests outside the input connection's composing buffer.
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
struct Bridge {
	sender: flume::Sender<Pending>,
	wake:   AndroidAppWaker,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

/// The native side of the activity's text input connection.
pub(super) struct Ime {
	receiver:      flume::Receiver<Pending>,
	generation:    Cell<i64>,
	/// The focused input's element id while text input is on.
	input:         Cell<Option<u64>>,
	shown:         Cell<bool>,
	/// Whether the native document currently displays a composition.
	pub composing: Cell<bool>,
}

impl Ime {
	/// Registers the callback on the activity subclass loaded by the APK.
	pub fn new(activity: &AndroidApp) -> jni::errors::Result<Self> {
		let (sender, receiver) = flume::unbounded();
		// SAFETY: the activity owns the VM for the process's lifetime.
		let vm = unsafe { JavaVM::from_raw(activity.vm_as_ptr().cast()) };
		vm.attach_current_thread(|env| -> jni::errors::Result<()> {
			// SAFETY: the activity glue owns this global reference; this
			// borrow neither deletes it nor escapes the attachment.
			let object = unsafe { JObject::from_raw(env, activity.activity_as_ptr().cast()) };
			let class = env.get_object_class(&object)?;
			// SAFETY: nativeEdit is static and its Java signature exactly
			// matches native_edit's JNI arguments and void return.
			unsafe {
				env.register_native_methods(class, &[NativeMethod::from_raw_parts(
					jni_str!("nativeEdit"),
					jni_str!("(JILjava/lang/String;II)V"),
					native_edit as *mut c_void,
				)])?;
			}
			Ok(())
		})?;
		assert!(
			BRIDGE
				.set(Bridge { sender, wake: activity.create_waker() })
				.is_ok(),
			"only one NativeActivity input connection may run"
		);
		Ok(Self {
			receiver,
			generation: Cell::new(0),
			input: Cell::new(None),
			shown: Cell::new(false),
			composing: Cell::new(false),
		})
	}

	/// Actual IME visibility, not a stale show request after Android hid it.
	/// Java caches this on its UI thread; the native thread reads only the
	/// volatile flag, never the view hierarchy.
	pub fn keyboard_visible(&self, activity: &AndroidApp) -> bool {
		// SAFETY: the activity owns the VM for the process's lifetime.
		let vm = unsafe { JavaVM::from_raw(activity.vm_as_ptr().cast()) };
		let result = vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
			// SAFETY: borrow the glue's global reference without deleting it.
			let object = unsafe { JObject::from_raw(env, activity.activity_as_ptr().cast()) };
			let result = env
				.get_field(&object, jni_str!("keyboardVisible"), jni_sig!("Z"))
				.and_then(|value| value.z());
			if result.is_err() && env.exception_check() {
				env.exception_clear();
			}
			result
		});
		match result {
			Ok(visible) => visible,
			Err(error) => {
				tracing::warn!(%error, "cannot read Android keyboard visibility");
				false
			},
		}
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
			self.generation.set(self.generation.get().wrapping_add(1));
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
			2 => Edit::Delete { before: count(start), after: count(end) },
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
