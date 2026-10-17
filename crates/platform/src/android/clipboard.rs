//! Android's primary clipboard, accessed directly on the calling thread.
//!
//! Text and HTML use the first `ClipData.Item`; Android's `coerceToText`
//! also gives URI/intent clips their platform-defined text representation.
//! MIME enumeration reports the real `ClipDescription`, but raw reads and
//! writes support only UTF-8 `text/plain` and `text/html`. Images, files and
//! arbitrary provider-backed formats are not transferred. No synchronous
//! dispatch to the Java UI thread is needed for `ClipboardManager`.

use android_activity::AndroidApp;
use jni::{
	Env, JavaVM,
	errors::Result,
	jni_sig, jni_str,
	objects::{JObject, JString, JValue},
};

use crate::ClipboardData;

/// Runs a clipboard operation within an attached JNI frame. Java exceptions
/// are cleared before leaving the frame so a denied access cannot poison the
/// next host operation; attachment failures are logged too.
fn access<T>(
	app: &AndroidApp,
	operation: &'static str,
	f: impl FnOnce(&mut Env<'_>, &JObject<'_>, &JObject<'_>) -> Result<T>,
) -> Option<T> {
	// SAFETY: AndroidApp's VM pointer is valid for the process lifetime.
	let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
	let result = vm.attach_current_thread(|env| -> Result<T> {
		let result = (|| {
			// SAFETY: the glue owns this global reference for the activity's
			// lifetime. JObject borrows it without deleting it.
			let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
			let service = env.new_string("clipboard")?;
			let manager = env
				.call_method(
					&activity,
					jni_str!("getSystemService"),
					jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
					&[JValue::Object(&service)],
				)?
				.l()?;
			f(env, &activity, &manager)
		})();
		if result.is_err() {
			env.exception_clear();
		}
		result
	});
	match result {
		Ok(value) => Some(value),
		Err(error) => {
			tracing::warn!(%error, operation, "Android clipboard access failed");
			None
		},
	}
}

/// The first item's text, including an explicitly empty string.
pub(super) fn text(app: &AndroidApp) -> Option<String> {
	access(app, "read text", |env, activity, manager| {
		let clip = primary_clip(env, manager)?;
		let Some(item) = first_item(env, &clip)? else {
			return Ok(None);
		};
		item_text(env, activity, &item)
	})
	.flatten()
}

/// Replaces the primary clip with plain text, including empty text.
pub(super) fn set_text(app: &AndroidApp, text: &str) {
	access(app, "write text", |env, _, manager| put_text(env, manager, Some(text), None));
}

/// Reads the first item's coerced text and HTML. Other representations are
/// intentionally left empty; raw text flavors are available through `flavors`.
pub(super) fn read(app: &AndroidApp) -> ClipboardData {
	access(app, "read", |env, activity, manager| {
		let clip = primary_clip(env, manager)?;
		let Some(item) = first_item(env, &clip)? else {
			return Ok(ClipboardData::default());
		};
		Ok(ClipboardData {
			text: item_text(env, activity, &item)?,
			html: item_html(env, &item)?,
			..ClipboardData::default()
		})
	})
	.unwrap_or_default()
}

/// All advertised MIME types, including types this bridge cannot transfer.
pub(super) fn types(app: &AndroidApp) -> Vec<String> {
	access(app, "read MIME types", |env, _, manager| {
		let description = env
			.call_method(
				manager,
				jni_str!("getPrimaryClipDescription"),
				jni_sig!("()Landroid/content/ClipDescription;"),
				&[],
			)?
			.l()?;
		description_types(env, &description)
	})
	.unwrap_or_default()
}

/// Requested, advertised text flavors, in clipboard MIME order. Unsupported
/// types and absent values are omitted rather than returned as empty bytes.
pub(super) fn flavors(app: &AndroidApp, requested: &[&str]) -> Vec<(String, Vec<u8>)> {
	if !requested
		.iter()
		.any(|kind| matches!(*kind, "text/plain" | "text/html"))
	{
		return Vec::new();
	}
	access(app, "read flavors", |env, activity, manager| {
		let clip = primary_clip(env, manager)?;
		let Some(item) = first_item(env, &clip)? else {
			return Ok(Vec::new());
		};
		let description = env
			.call_method(
				&clip,
				jni_str!("getDescription"),
				jni_sig!("()Landroid/content/ClipDescription;"),
				&[],
			)?
			.l()?;
		let mut found = Vec::new();
		for kind in description_types(env, &description)? {
			if !requested.contains(&kind.as_str()) {
				continue;
			}
			let value = match kind.as_str() {
				"text/plain" => item_text(env, activity, &item)?,
				"text/html" => item_html(env, &item)?,
				_ => None,
			};
			if let Some(value) = value {
				found.push((kind, value.into_bytes()));
			}
		}
		Ok(found)
	})
	.unwrap_or_default()
}

/// Writes text and HTML together as one item. Standard fields take priority
/// over equivalent UTF-8 custom flavors. Empty data clears the primary clip;
/// unsupported-only data leaves it unchanged and is logged.
pub(super) fn write(app: &AndroidApp, data: &ClipboardData) {
	if data.is_empty() {
		access(app, "clear", |env, _, manager| {
			env.call_method(manager, jni_str!("clearPrimaryClip"), jni_sig!("()V"), &[])?;
			Ok(())
		});
		return;
	}
	let text = data
		.text
		.as_deref()
		.or_else(|| custom_text(data, "text/plain"));
	let html = data
		.html
		.as_deref()
		.or_else(|| custom_text(data, "text/html"));
	if data.image.is_some()
		|| !data.files.is_empty()
		|| data.custom.iter().any(|(kind, bytes)| {
			!matches!(kind.as_str(), "text/plain" | "text/html") || std::str::from_utf8(bytes).is_err()
		}) {
		tracing::warn!("Android clipboard writes support only UTF-8 text/plain and text/html");
	}
	if text.is_none() && html.is_none() {
		return;
	}
	access(app, "write", |env, _, manager| put_text(env, manager, text, html));
}

/// The first readable UTF-8 custom representation of `kind`.
fn custom_text<'a>(data: &'a ClipboardData, kind: &str) -> Option<&'a str> {
	data.custom.iter().find_map(|(name, bytes)| {
		if name == kind {
			std::str::from_utf8(bytes).ok()
		} else {
			None
		}
	})
}

/// A nullable primary clip: background/denied reads can return null.
fn primary_clip<'local>(env: &mut Env<'local>, manager: &JObject<'_>) -> Result<JObject<'local>> {
	env.call_method(
		manager,
		jni_str!("getPrimaryClip"),
		jni_sig!("()Landroid/content/ClipData;"),
		&[],
	)?
	.l()
}

/// The first item only; an absent clip is distinct from an empty text item.
fn first_item<'local>(
	env: &mut Env<'local>,
	clip: &JObject<'_>,
) -> Result<Option<JObject<'local>>> {
	if clip.is_null()
		|| env
			.call_method(clip, jni_str!("getItemCount"), jni_sig!("()I"), &[])?
			.i()?
			== 0
	{
		return Ok(None);
	}
	let item = env
		.call_method(clip, jni_str!("getItemAt"), jni_sig!("(I)Landroid/content/ClipData$Item;"), &[
			JValue::Int(0),
		])?
		.l()?;
	Ok((!item.is_null()).then_some(item))
}

/// Converts a nullable Java String using JNI's modified-UTF-8 decoder.
fn string(env: &mut Env<'_>, value: JObject<'_>) -> Result<Option<String>> {
	if value.is_null() {
		return Ok(None);
	}
	let value = env.cast_local::<JString>(value)?;
	value.try_to_string(env).map(Some)
}

/// Android's text conversion, including URI/intent fallback text.
fn item_text(
	env: &mut Env<'_>,
	activity: &JObject<'_>,
	item: &JObject<'_>,
) -> Result<Option<String>> {
	let text = env
		.call_method(
			item,
			jni_str!("coerceToText"),
			jni_sig!("(Landroid/content/Context;)Ljava/lang/CharSequence;"),
			&[JValue::Object(activity)],
		)?
		.l()?;
	if text.is_null() {
		return Ok(None);
	}
	let text = env
		.call_method(&text, jni_str!("toString"), jni_sig!("()Ljava/lang/String;"), &[])?
		.l()?;
	string(env, text)
}

/// Actual stored HTML, not HTML synthesized from another representation.
fn item_html(env: &mut Env<'_>, item: &JObject<'_>) -> Result<Option<String>> {
	let html = env
		.call_method(item, jni_str!("getHtmlText"), jni_sig!("()Ljava/lang/String;"), &[])?
		.l()?;
	string(env, html)
}

/// Distinct MIME names in Android's description order.
fn description_types(env: &mut Env<'_>, description: &JObject<'_>) -> Result<Vec<String>> {
	if description.is_null() {
		return Ok(Vec::new());
	}
	let count = env
		.call_method(description, jni_str!("getMimeTypeCount"), jni_sig!("()I"), &[])?
		.i()?;
	let mut types = Vec::new();
	for index in 0..count {
		// Each iteration has its own frame even for externally supplied clips
		// with many MIME types, so local references do not accumulate.
		let kind = env.with_local_frame(4, |env| -> Result<Option<String>> {
			let kind = env
				.call_method(
					description,
					jni_str!("getMimeType"),
					jni_sig!("(I)Ljava/lang/String;"),
					&[JValue::Int(index)],
				)?
				.l()?;
			string(env, kind)
		})?;
		if let Some(kind) = kind {
			if !types.contains(&kind) {
				types.push(kind);
			}
		}
	}
	Ok(types)
}

/// Builds one item without discarding plain text when HTML is also supplied.
fn put_text(
	env: &mut Env<'_>,
	manager: &JObject<'_>,
	text: Option<&str>,
	html: Option<&str>,
) -> Result<()> {
	let label = env.new_string("")?;
	let clip = if let Some(html) = html {
		let html = env.new_string(html)?;
		let text = if let Some(text) = text {
			env.new_string(text)?.into()
		} else {
			// Android requires a plain-text representation alongside HTML.
			// Use its parser rather than exposing markup as plain text.
			env.call_static_method(
				jni_str!("android/text/Html"),
				jni_str!("fromHtml"),
				jni_sig!("(Ljava/lang/String;I)Landroid/text/Spanned;"),
				&[JValue::Object(&html), JValue::Int(0)],
			)?
			.l()?
		};
		env.call_static_method(
			jni_str!("android/content/ClipData"),
			jni_str!("newHtmlText"),
			jni_sig!(
				"(Ljava/lang/CharSequence;Ljava/lang/CharSequence;Ljava/lang/String;)Landroid/content/\
				 ClipData;"
			),
			&[JValue::Object(&label), JValue::Object(&text), JValue::Object(&html)],
		)?
		.l()?
	} else {
		let text = env.new_string(text.unwrap_or_default())?;
		env.call_static_method(
			jni_str!("android/content/ClipData"),
			jni_str!("newPlainText"),
			jni_sig!("(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;"),
			&[JValue::Object(&label), JValue::Object(&text)],
		)?
		.l()?
	};
	env.call_method(
		manager,
		jni_str!("setPrimaryClip"),
		jni_sig!("(Landroid/content/ClipData;)V"),
		&[JValue::Object(&clip)],
	)?;
	Ok(())
}
