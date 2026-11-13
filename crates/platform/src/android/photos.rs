//! The photo picker on Android: an [`OpenDialog`](crate::OpenDialog) asking
//! for [`photos`](crate::OpenDialog::photos) opens the system's photo picker
//! (`MediaStore.ACTION_PICK_IMAGES` from Android 13, else the image
//! chooser), which needs no storage permission. The activity reads the
//! chosen pictures off its UI thread, a type programs don't read (HEIC)
//! re-encoded as JPEG (`StencilActivity.pickPhotos`), and hands them back
//! (`nativePhotosPicked`); the native loop answers the dialog with them as
//! blobs.

use std::{
	ffi::c_void,
	sync::{Arc, OnceLock},
};

use android_activity::{AndroidApp, AndroidAppWaker};
use jni::{
	EnvUnowned, JavaVM, NativeMethod,
	errors::ThrowRuntimeExAndDefault,
	jni_sig, jni_str,
	objects::{JByteArray, JClass, JObject, JObjectArray, JString, JValue},
	sys::jlong,
};

use crate::{Blob, DialogId};

/// Java callbacks only enqueue the pictures; the native loop delivers them.
struct Bridge {
	picked: flume::Sender<(DialogId, Vec<Blob>)>,
	wake:   AndroidAppWaker,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

/// The pictures the photo picker answered with, by request.
pub(super) struct Photos {
	receiver: flume::Receiver<(DialogId, Vec<Blob>)>,
}

impl Photos {
	/// Registers the native callback on the activity subclass the APK loads.
	pub fn new(activity: &AndroidApp) -> jni::errors::Result<Self> {
		let (picked, receiver) = flume::unbounded();
		// SAFETY: the activity owns the VM for the process's lifetime.
		let vm = unsafe { JavaVM::from_raw(activity.vm_as_ptr().cast()) };
		vm.attach_current_thread(|env| -> jni::errors::Result<()> {
			// SAFETY: the activity glue owns this global reference; this
			// borrow neither deletes it nor escapes the attachment.
			let object = unsafe { JObject::from_raw(env, activity.activity_as_ptr().cast()) };
			let class = env.get_object_class(&object)?;
			// SAFETY: nativePhotosPicked is a static method of that class
			// whose Java signature exactly matches native_photos_picked's
			// JNI arguments and void return.
			unsafe {
				env.register_native_methods(class, &[NativeMethod::from_raw_parts(
					jni_str!("nativePhotosPicked"),
					jni_str!("(J[Ljava/lang/String;[Ljava/lang/String;[[B)V"),
					native_photos_picked as *mut c_void,
				)])?;
			}
			Ok(())
		})?;
		assert!(
			BRIDGE
				.set(Bridge { picked, wake: activity.create_waker() })
				.is_ok(),
			"only one NativeActivity may pick photos"
		);
		Ok(Self { receiver })
	}

	/// The next request answered, with the pictures chosen (none: canceled).
	pub fn next(&self) -> Option<(DialogId, Vec<Blob>)> {
		self.receiver.try_recv().ok()
	}
}

/// Opens the photo picker for request `id` (several pictures when
/// `multiple`); [`Photos::next`] answers it.
pub(super) fn pick(activity: &AndroidApp, id: DialogId, multiple: bool) {
	let Ok(request) = jlong::try_from(id.0) else {
		return;
	};
	super::ime::on_ui_thread(activity, "show the photo picker", move |env, activity| {
		env.call_method(activity, jni_str!("pickPhotos"), jni_sig!("(JZ)V"), &[
			JValue::Long(request),
			JValue::Bool(multiple),
		])?;
		Ok(())
	});
}

/// Called only by StencilActivity.nativePhotosPicked, on the thread that
/// read the pictures: request `id`'s pictures, each its name, MIME type and
/// bytes (empty arrays: canceled). EnvUnowned catches Rust panics before
/// they could unwind through the JVM.
extern "system" fn native_photos_picked<'local>(
	mut env: EnvUnowned<'local>,
	_class: JClass<'local>,
	id: jlong,
	names: JObjectArray<'local, JString<'local>>,
	mimes: JObjectArray<'local, JString<'local>>,
	data: JObjectArray<'local, JByteArray<'local>>,
) {
	env.with_env(|env| -> jni::errors::Result<()> {
		let Some(bridge) = BRIDGE.get() else {
			return Ok(());
		};
		let count = data.len(env)?;
		let mut blobs = Vec::with_capacity(count);
		for at in 0..count {
			let name = names.get_element(env, at)?;
			let name = name.mutf8_chars(env)?.to_str().into_owned();
			let mime = mimes.get_element(env, at)?;
			let mime = mime.mutf8_chars(env)?.to_str().into_owned();
			let bytes = data.get_element(env, at)?;
			let bytes = env.convert_byte_array(&bytes)?;
			blobs.push(Blob { name, mime, bytes: Arc::from(bytes) });
		}
		let id = DialogId(u64::try_from(id).unwrap_or_default());
		tracing::debug!(id = id.0, chosen = blobs.len(), "photo picker answered");
		if bridge.picked.send((id, blobs)).is_ok() {
			bridge.wake.wake();
		}
		Ok(())
	})
	.resolve::<ThrowRuntimeExAndDefault>();
}
