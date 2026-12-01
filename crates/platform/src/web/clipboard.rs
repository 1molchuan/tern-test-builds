//! The clipboard in the browser: pages read the system clipboard only
//! inside a paste event, so the host keeps what the last paste carried (text,
//! HTML, a decoded image and the other string flavors by media type) and
//! writes through the copy or cut event being handled, else through the
//! asynchronous Clipboard API.

use std::{
	cell::{Cell, RefCell},
	sync::Arc,
};

use js_sys::{Array, Function, Object, Promise, Reflect, Uint8ClampedArray};
use stencil_color::Rgba8;
use wasm_bindgen::{Clamped, JsCast, JsValue, closure::Closure};
use web_sys::{
	Blob, BlobPropertyBag, CanvasRenderingContext2d, ClipboardItem, DataTransfer, Document, File,
	HtmlCanvasElement, ImageBitmap, ImageData,
};

use super::{host::Host, shared::Shared};
use crate::{ClipboardData, EditCommand, Event, Image};

/// The clipboard as the page last saw it.
#[derive(Default)]
pub struct Clipboard {
	/// What the last paste carried, or what the page last wrote.
	data:   RefCell<ClipboardData>,
	/// Counts pastes, so an image decoded late never replaces a newer
	/// paste.
	pastes: Cell<u64>,
}

impl Clipboard {
	/// Replaces the remembered contents.
	fn set(&self, data: ClipboardData) {
		self.data.replace(data);
	}

	/// The remembered flavors' media types, distinct: `text/plain` and
	/// `text/html` when present, then the custom ones.
	fn types(&self) -> Vec<String> {
		let data = self.data.borrow();
		let mut types: Vec<String> = [("text/plain", &data.text), ("text/html", &data.html)]
			.into_iter()
			.filter(|(_, text)| text.is_some())
			.map(|(kind, _)| kind.to_owned())
			.collect();
		for kind in data.custom_types() {
			if !types.contains(&kind) {
				types.push(kind);
			}
		}
		types
	}

	/// The bytes of each of `types` among the remembered flavors, in
	/// [`Self::types`] order (the first of each).
	fn flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)> {
		let data = self.data.borrow();
		let mut found: Vec<(String, Vec<u8>)> =
			[("text/plain", &data.text), ("text/html", &data.html)]
				.into_iter()
				.filter(|(kind, _)| types.contains(kind))
				.filter_map(|(kind, text)| {
					Some((kind.to_owned(), text.as_deref()?.as_bytes().to_vec()))
				})
				.collect();
		for (kind, bytes) in data.flavors(types) {
			if !found.iter().any(|(k, _)| *k == kind) {
				found.push((kind, bytes));
			}
		}
		found
	}
}

impl Host {
	/// Plain text from the last paste into the canvas (or the last
	/// [`Self::set_clipboard_text`] / [`Self::set_clipboard`]). The browser
	/// only exposes the system clipboard synchronously inside a paste event,
	/// so this is current while handling [`EditCommand::Paste`] and stale (or
	/// `None`) otherwise.
	pub fn clipboard_text(&self) -> Option<String> {
		self.shared.clipboard.data.borrow().text.clone()
	}

	/// Replaces the clipboard's contents with plain text, like
	/// [`Self::set_clipboard`] with only `text`.
	pub fn set_clipboard_text(&mut self, text: &str) {
		write(&self.shared, &ClipboardData {
			text: Some(text.to_owned()),
			..ClipboardData::default()
		});
	}

	/// Every flavor of the last paste into the canvas (or of the last
	/// [`Self::set_clipboard`] / [`Self::set_clipboard_text`]): its plain
	/// text, HTML and first image file, decoded to RGBA (1 pixel per point).
	/// Like [`Self::clipboard_text`] it is current while handling
	/// [`EditCommand::Paste`] and stale otherwise: a paste carrying an image
	/// delivers its `Paste` only once the image is decoded (an undecodable
	/// one leaves `image` `None`). Pages see no file paths: `files` is always
	/// empty. Custom flavors are read with [`Self::clipboard_flavors`].
	pub fn clipboard(&self) -> ClipboardData {
		let data = self.shared.clipboard.data.borrow();
		ClipboardData {
			text:   data.text.clone(),
			html:   data.html.clone(),
			image:  data.image.clone(),
			files:  data.files.clone(),
			custom: Vec::new(),
		}
	}

	/// Every flavor on the clipboard but the image, left `None`: what a
	/// paste that hands the picture on as it was copied reads
	/// ([`Clipboard::data_undecoded`](crate::Clipboard::data_undecoded)),
	/// without copying the decoded image out of the last paste.
	///
	/// Web: [`Self::clipboard`] with `image` dropped.
	pub fn clipboard_undecoded(&self) -> ClipboardData {
		let data = self.shared.clipboard.data.borrow();
		ClipboardData {
			text:   data.text.clone(),
			html:   data.html.clone(),
			image:  None,
			files:  data.files.clone(),
			custom: Vec::new(),
		}
	}

	/// The type names present on the clipboard, distinct, in pasteboard
	/// order: what to look up prefixed types in before
	/// [`Self::clipboard_flavors`].
	///
	/// Web: the media types of the last paste into the canvas (or of the
	/// last [`Self::set_clipboard`]): `text/plain` and `text/html` when
	/// present, then the custom flavors' types. Current while handling
	/// [`EditCommand::Paste`] and stale otherwise, like [`Self::clipboard`].
	pub fn clipboard_types(&self) -> Vec<String> {
		self.shared.clipboard.types()
	}

	/// The raw bytes of each of `types` present on the clipboard, in
	/// pasteboard order (the first occurrence of each type wins; absent types
	/// are skipped).
	///
	/// Web: served from the last paste into the canvas (or the last
	/// [`Self::set_clipboard`]), in [`Self::clipboard_types`] order: plain
	/// text and HTML as UTF-8, a paste's other flavors as the strings the
	/// browser exposed (UTF-8), written custom flavors as written.
	pub fn clipboard_flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)> {
		self.shared.clipboard.flavors(types)
	}

	/// Replaces the clipboard's contents with `data`'s flavors (all of them
	/// empty clears it). Inside the copy or cut event being handled, text
	/// and HTML are written through the event; otherwise (or with an image)
	/// through `navigator.clipboard.write` with a `ClipboardItem` holding
	/// `text/plain`, `text/html` and `image/png` (encoded through a canvas),
	/// which browsers may refuse outside a user gesture or insecure context
	/// (silently: the write is asynchronous). Browsers without
	/// `ClipboardItem` get the text only. Files are not written: pages cannot
	/// name them. Custom flavors are remembered (for
	/// [`Self::clipboard_flavors`] until the next paste) and, inside a copy
	/// or cut event, written through it when they are UTF-8 (a
	/// `DataTransfer` carries strings); the Clipboard API cannot carry
	/// arbitrary types, so they never reach it.
	pub fn set_clipboard(&mut self, data: &ClipboardData) {
		write(&self.shared, data);
	}
}

/// A paste into the canvas carrying `transfer`: remembers its flavors and
/// delivers [`EditCommand::Paste`], after decoding its first image file when
/// it has one.
pub fn paste(shared: &Shared, transfer: Option<DataTransfer>) {
	let paste = shared.clipboard.pastes.get().wrapping_add(1);
	shared.clipboard.pastes.set(paste);
	let flavor = |kind: &str| {
		transfer
			.as_ref()
			.and_then(|data| data.get_data(kind).ok())
			.filter(|text| !text.is_empty())
	};
	let custom: Vec<(String, Vec<u8>)> = transfer.as_ref().map_or_default(|data| {
		data
			.types()
			.iter()
			.filter_map(|kind| kind.as_string())
			.filter(|kind| !matches!(kind.as_str(), "text/plain" | "text/html" | "Files"))
			.filter_map(|kind| {
				let text = flavor(&kind)?;
				Some((kind, text.into_bytes()))
			})
			.collect()
	});
	let data = ClipboardData {
		text: flavor("text/plain"),
		html: flavor("text/html"),
		custom,
		..ClipboardData::default()
	};
	let image = transfer
		.as_ref()
		.and_then(DataTransfer::files)
		.and_then(|files| {
			(0..files.length())
				.filter_map(|index| files.get(index))
				.find(|file| file.type_().starts_with("image/"))
		});
	shared.clipboard.set(data);
	let Some(file) = image else {
		shared.dispatch(Event::Command(EditCommand::Paste));
		return;
	};
	let weak = shared.weak();
	let (window, document) = (shared.window.clone(), shared.document.clone());
	wasm_bindgen_futures::spawn_local(async move {
		let image = decode(&window, &document, &file).await;
		if image.is_none() {
			tracing::debug!("cannot decode the pasted image");
		}
		let Some(shared) = weak.upgrade() else {
			return;
		};
		// A newer paste owns the clipboard (and its own `Paste`).
		if shared.clipboard.pastes.get() != paste {
			return;
		}
		shared.clipboard.data.borrow_mut().image = image;
		shared.dispatch(Event::Command(EditCommand::Paste));
	});
}

/// `file` decoded by the browser (`createImageBitmap`) and read back through
/// a canvas as straight-alpha RGBA; `None` when the browser cannot decode it.
#[expect(clippy::future_not_send, reason = "DOM objects belong to the page's thread")]
async fn decode(window: &web_sys::Window, document: &Document, file: &File) -> Option<Image> {
	let promise = window.create_image_bitmap_with_blob(file).ok()?;
	let bitmap: ImageBitmap = wasm_bindgen_futures::JsFuture::from(promise)
		.await
		.ok()?
		.dyn_into()
		.ok()?;
	let (width, height) = (bitmap.width(), bitmap.height());
	let pixels = context(document, width, height).and_then(|context| {
		context
			.draw_image_with_image_bitmap(&bitmap, 0.0, 0.0)
			.ok()?;
		context
			.get_image_data(0.0, 0.0, f64::from(width), f64::from(height))
			.ok()
	});
	bitmap.close();
	let pixels = Reflect::get(pixels?.as_ref(), &JsValue::from_str("data"))
		.ok()?
		.dyn_into::<Uint8ClampedArray>()
		.ok()?;
	let len = pixels.length() as usize;
	if !len.is_multiple_of(4) {
		return None;
	}
	let mut rgba = Arc::<[Rgba8]>::new_uninit_slice(len / 4);
	let slice = Arc::get_mut(&mut rgba).expect("a new Arc is unique");
	// SAFETY: an `Rgba8` is 4 bytes with alignment 1, so the `len / 4`
	// uninitialized pixels are exactly `len` uninitialized bytes.
	let bytes = unsafe { std::slice::from_raw_parts_mut(slice.as_mut_ptr().cast(), len) };
	pixels.copy_to_uninit(bytes);
	// SAFETY: `copy_to_uninit` wrote every byte of the slice (it panics when
	// the lengths differ, and they are equal by construction).
	let pixels = unsafe { rgba.assume_init() };
	Some(Image { width, height, scale: 1.0, pixels, template: false })
}

/// A 2D context of a new `width` × `height` canvas (`None` when empty).
fn context(document: &Document, width: u32, height: u32) -> Option<CanvasRenderingContext2d> {
	if width == 0 || height == 0 {
		return None;
	}
	let canvas = document
		.create_element("canvas")
		.ok()?
		.dyn_into::<HtmlCanvasElement>()
		.ok()?;
	canvas.set_width(width);
	canvas.set_height(height);
	canvas.get_context("2d").ok()??.dyn_into().ok()
}

/// [`Host::set_clipboard`]: remembers `data` (without files) and writes it
/// through the copy or cut event being handled when it has no image (with
/// its UTF-8 custom flavors), else through the Clipboard API (without
/// custom flavors).
pub fn write(shared: &Shared, data: &ClipboardData) {
	shared
		.clipboard
		.set(ClipboardData { files: Vec::new(), ..data.clone() });
	if data.image.is_none() {
		let transfer = shared
			.clipboard_event
			.borrow()
			.as_ref()
			.and_then(web_sys::ClipboardEvent::clipboard_data);
		if let Some(transfer) = transfer {
			let _ = transfer.clear_data();
			let flavors = [("text/plain", &data.text), ("text/html", &data.html)];
			let written = flavors.into_iter().all(|(kind, text)| {
				text
					.as_deref()
					.is_none_or(|text| transfer.set_data(kind, text).is_ok())
			});
			if written {
				let custom = data
					.custom
					.iter()
					.enumerate()
					.filter(|&(index, (kind, _))| !data.custom[..index].iter().any(|(k, _)| k == kind))
					.filter_map(|(_, (kind, bytes))| Some((kind, std::str::from_utf8(bytes).ok()?)));
				for (kind, text) in custom {
					let _ = transfer.set_data(kind, text);
				}
				shared.clipboard_wrote.set(true);
				return;
			}
		}
	}
	// `navigator.clipboard` is undefined outside secure contexts.
	let Some(clipboard) = Reflect::get(&shared.window.navigator(), &JsValue::from_str("clipboard"))
		.ok()
		.filter(|clipboard| !clipboard.is_undefined())
		.map(JsCast::unchecked_into::<web_sys::Clipboard>)
	else {
		tracing::debug!("the clipboard API is unavailable");
		return;
	};
	let text = data.text.as_deref().unwrap_or_default();
	let rich = data.html.is_some() || data.image.is_some();
	let item = if rich {
		item(&shared.document, data)
	} else {
		None
	};
	let written = match item {
		Some(item) => clipboard.write(&Array::of1(&item)),
		None => clipboard.write_text(text),
	};
	// Awaiting settles the promise quietly when the browser refuses.
	wasm_bindgen_futures::spawn_local(async move {
		if wasm_bindgen_futures::JsFuture::from(written).await.is_err() {
			tracing::debug!("the browser refused the clipboard write");
		}
	});
}

/// A `ClipboardItem` holding `data`'s text, HTML and image (as a promised
/// PNG); `None` when the browser has no `ClipboardItem`.
fn item(document: &Document, data: &ClipboardData) -> Option<ClipboardItem> {
	let window = web_sys::window()?;
	if !Reflect::has(&window, &JsValue::from_str("ClipboardItem")).unwrap_or(false) {
		return None;
	}
	let record = Object::new();
	for (kind, text) in [("text/plain", &data.text), ("text/html", &data.html)] {
		let Some(text) = text else {
			continue;
		};
		let options = BlobPropertyBag::new();
		options.set_type(kind);
		if let Ok(blob) =
			Blob::new_with_str_sequence_and_options(&Array::of1(&JsValue::from_str(text)), &options)
		{
			let _ = Reflect::set(&record, &JsValue::from_str(kind), &blob);
		}
	}
	if let Some(png) = data.image.as_ref().and_then(|image| png(document, image)) {
		let _ = Reflect::set(&record, &JsValue::from_str("image/png"), &png);
	}
	ClipboardItem::new_with_record_from_str_to_blob_promise(&record).ok()
}

/// `image` encoded as PNG through a canvas (`toBlob`): a promise of the
/// `Blob` (a promise keeps the clipboard write inside the user gesture while
/// it encodes). `None` when the pixel data does not match the size.
fn png(document: &Document, image: &Image) -> Option<Promise> {
	let (width, height) = (image.width, image.height);
	let len = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
	if image.pixels.len() != len {
		return None;
	}
	let context = context(document, width, height)?;
	let bytes: &[u8] = bytemuck::cast_slice(&image.pixels);
	let pixels = ImageData::new_with_u8_clamped_array_and_sh(Clamped(bytes), width, height).ok()?;
	context.put_image_data(&pixels, 0.0, 0.0).ok()?;
	let canvas = context.canvas()?;
	Some(Promise::new(&mut |resolve: Function, reject: Function| {
		let failed = reject.clone();
		let done = Closure::once_into_js(move |blob: JsValue| {
			let _ = if blob.is_null() {
				reject.call1(&JsValue::UNDEFINED, &JsValue::from_str("PNG encoding failed"))
			} else {
				resolve.call1(&JsValue::UNDEFINED, &blob)
			};
		});
		if let Err(error) = canvas.to_blob(done.unchecked_ref()) {
			let _ = failed.call1(&JsValue::UNDEFINED, &error);
		}
	}))
}
