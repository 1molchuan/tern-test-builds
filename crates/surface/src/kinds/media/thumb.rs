//! Thumbnails: blob pictures a kind draws into an element of its own (an
//! attachment's tile, an avatar, a carousel's strip), sharing the view's
//! [`ImageCache`] with `image` nodes: one decode and upload per blob, decoded
//! off the UI thread, landing when ready and drawn again when a blob that was
//! absent arrives ([`super::arrived`]).
//!
//! [`thumb`] mounts `img.sf-thumb` (the painted frame, natural size the
//! decoded px) into the host and flags the host `.sf-thumb-ready` while the
//! pixels show; the caller's CSS sizes the frame (`width/height: 100%`,
//! `object-fit: cover`, or one side set and the other following the ratio)
//! and shows its own fallback until the flag is set.
//! Each thumbnail has a view-wide `key` (e.g. `"<node id>#thumb"`); the
//! caller releases it with [`thumb_release`] when its node unmounts.

use super::*;

/// One mounted thumbnail.
pub struct Host {
	/// The element it draws into.
	el:      NodeId,
	/// The blob id.
	blob:    String,
	/// Corner radius of the painted frame (px).
	radius:  f32,
	/// The pending decode's generation.
	loading: Option<u64>,
	/// The mounted frame.
	img:     Option<NodeId>,
	/// Holds a cache reference (false while the blob is absent).
	raster:  bool,
}

/// Shows blob `blob` in `host` as thumbnail `key` with `radius` px corners;
/// `None` (or empty) removes it. Unchanged calls do nothing.
pub fn thumb<A: HasUi>(
	cx: &mut Cx<'_, A>,
	key: &str,
	host: NodeId,
	blob: Option<&str>,
	radius: f32,
) {
	let blob = blob.filter(|b| !b.is_empty());
	if let Some(h) = cx.st.resources.images.thumbs.get(key)
		&& h.el == host
		&& Some(h.blob.as_str()) == blob
		&& h.radius.to_bits() == radius.to_bits()
		&& (h.raster || cx.env.surfaces.blob(&h.blob).is_none())
	{
		return;
	}
	release(cx.ui, &mut cx.st.resources.images, key);
	let Some(blob) = blob else {
		return;
	};
	let mut h =
		Host { el: host, blob: blob.to_owned(), radius, loading: None, img: None, raster: false };
	if let Some(bytes) = cx.env.surfaces.blob(blob) {
		h.raster = true;
		match cx.st.resources.images.acquire(blob, key, bytes.shared()) {
			Acquired::Ready(upload) => show(cx.ui, &mut h, &upload),
			Acquired::Loading { epoch, start } => {
				h.loading = Some(epoch);
				if start {
					poll_image(cx.ui, Rc::downgrade(cx.rc), blob.to_owned(), epoch);
				}
			},
			Acquired::Missing(_) => {},
		}
	}
	cx.ui.toggle_class(host, "sf-thumb-ready", h.img.is_some());
	cx.st.resources.images.thumbs.insert(key.to_owned(), h);
}

/// Removes thumbnail `key` and lets go of its upload (a node unmounting).
pub fn thumb_release<A: 'static>(ui: &mut Ui<A>, st: &mut State, key: &str) {
	release(ui, &mut st.resources.images, key);
}

/// Removes thumbnail `key`'s frame and cache reference.
fn release<A: 'static>(ui: &mut Ui<A>, cache: &mut ImageCache, key: &str) {
	let Some(h) = cache.thumbs.remove(key) else {
		return;
	};
	if let Some(img) = h.img
		&& ui.contains(img)
	{
		ui.remove(img);
	}
	if ui.contains(h.el) {
		ui.remove_class(h.el, "sf-thumb-ready");
	}
	if h.raster {
		cache.release(ui, &h.blob, key);
	}
}

/// Mounts `upload`'s frame into `h`'s host.
fn show<A: 'static>(ui: &mut Ui<A>, h: &mut Host, upload: &Upload) {
	let img = painted(ui, Rc::clone(&upload.frames), upload.pixels, h.radius);
	ui.add_class(img, "sf-thumb");
	ui.set_attr(img, "aria-hidden", "true");
	ui.append(h.el, img);
	h.img = Some(img);
}

/// Lands decode `epoch` of blob `id` on subscriber `key` if it is a
/// thumbnail; returns whether it was.
pub(super) fn land<A: 'static>(
	ui: &mut Ui<A>,
	st: &mut State,
	id: &str,
	epoch: u64,
	result: &Result<Upload, Missing>,
	key: &str,
) -> bool {
	let cache = &mut st.resources.images;
	let Some(h) = cache.thumbs.get_mut(key) else {
		return false;
	};
	if h.blob != id || h.loading != Some(epoch) || !ui.contains(h.el) {
		if h.blob != id {
			cache.release(ui, id, key);
		}
		return true;
	}
	h.loading = None;
	let absent = matches!(result, Err(Missing::Absent));
	match result {
		Ok(upload) => show(ui, h, upload),
		Err(_) => h.raster &= !absent,
	}
	ui.toggle_class(h.el, "sf-thumb-ready", h.img.is_some());
	if absent {
		cache.release(ui, id, key);
	}
	st.dirty = true;
	true
}

/// Draws again the thumbnails whose blob was absent and is in the store
/// now; returns whether any did.
pub(super) fn arrived<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let surfaces = cx.env.surfaces;
	let waiting: Vec<(String, NodeId, String, f32)> = cx
		.st
		.resources
		.images
		.thumbs
		.iter()
		.filter(|(_, h)| !h.raster && surfaces.blob(&h.blob).is_some())
		.map(|(key, h)| (key.clone(), h.el, h.blob.clone(), h.radius))
		.collect();
	for (key, el, blob, radius) in &waiting {
		thumb(cx, key, *el, Some(blob), *radius);
	}
	!waiting.is_empty()
}
