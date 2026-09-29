//! Author avatars: an initials disc on a per-person gradient (the kit's
//! presence avatars), replaced by the fetched Gravatar / GitHub picture
//! once [`crate::avatars::Avatars`] resolves it.
//!
//! Every mounted disc registers under its email; when the picture arrives
//! it is uploaded once and each live disc repaints with it.

use std::{cell::RefCell, rc::Rc};

use rustc_hash::FxHashMap;
use stencil_ui::{
	ImageKey, NodeId, PaintCx, Tag, Ui,
	gfx::{self, ImageData, ImageFormat},
};

use super::Kraken;
use crate::{avatars, session::Waker};

/// Discs registered under one email before detached ones are pruned.
const PRUNE_AT: usize = 64;

/// Uploaded pictures by lowercase email, shared with the painters.
type Images = Rc<RefCell<FxHashMap<String, ImageKey>>>;

/// The avatar registry.
pub struct Avatars {
	/// The background fetcher.
	fetcher: avatars::Avatars,
	/// Uploaded pictures.
	images:  Images,
	/// Mounted discs by lowercase email (pruned as they detach).
	nodes:   FxHashMap<String, Vec<NodeId>>,
	/// The active repository's GitHub `(owner, repo)`, for the API
	/// fallback.
	github:  Option<(String, String)>,
}

impl Avatars {
	/// Starts the fetcher (pictures cached under the cache directory).
	pub fn new(waker: &Waker) -> Self {
		Self {
			fetcher: avatars::Avatars::new(crate::settings::cache_dir(), waker.callback()),
			images:  Rc::default(),
			nodes:   FxHashMap::default(),
			github:  None,
		}
	}

	/// Uploads pictures that arrived and repaints their discs; returns
	/// whether any arrived.
	pub fn poll(&mut self, ui: &mut Ui<Kraken>) -> bool {
		let arrived = self.fetcher.drain();
		for (email, avatar) in &arrived {
			let key = email.trim().to_lowercase();
			let image = ui.add_image(ImageData {
				width:  avatar.width,
				height: avatar.height,
				format: ImageFormat::Rgba8Premul,
				bytes:  bytemuck::cast_slice(&avatar.pixels).to_vec(),
			});
			self.images.borrow_mut().insert(key.clone(), image);
			if let Some(nodes) = self.nodes.get_mut(&key) {
				nodes.retain(|&n| ui.contains(n));
				for &n in nodes.iter() {
					ui.add_class(n, "has-img");
					ui.mark_paint(n);
				}
			}
		}
		!arrived.is_empty()
	}
}

/// Mounts an avatar disc for `name` <`email`> under `parent` with `class`
/// (sizes come from CSS: `.av-img` plus e.g. `.sm`).
pub fn mount(app: &mut Kraken, parent: NodeId, name: &str, email: &str, class: &str) -> NodeId {
	let key = email.trim().to_lowercase();
	let github = app.avatars.github.clone();
	app.avatars.fetcher.request(email, github);
	let ui = &mut app.ui;
	let root = ui.create(Tag::Span);
	ui.add_class(root, "av-img");
	for c in class.split_whitespace() {
		ui.add_class(root, c);
	}
	ui.set_attr(root, "title", format!("{name} <{email}>"));
	ui.set_style_prop(
		root,
		"background",
		&stencil_kit::avatar_background(if key.is_empty() { name } else { &key }),
	);
	ui.append_text(root, &stencil_kit::initials(name));
	let images = Rc::clone(&app.avatars.images);
	let painted = key.clone();
	ui.set_painter(
		root,
		Some(Rc::new(move |cx: &mut PaintCx<'_>| {
			let Some(key) = images.borrow().get(&painted).copied() else {
				return;
			};
			let Some(image) = cx.image(key) else {
				return;
			};
			let size = cx.content.w.min(cx.content.h);
			let rect = gfx::Rect { x: cx.content.x, y: cx.content.y, w: size, h: size };
			cx.scene
				.image(rect, gfx::Radii::all(size / 2.0), image, 1.0, gfx::Sampling::Linear);
		})),
	);
	if app.avatars.images.borrow().contains_key(&key) {
		ui.add_class(root, "has-img");
	}
	ui.append(parent, root);
	let nodes = app.avatars.nodes.entry(key).or_default();
	if nodes.len() >= PRUNE_AT {
		// Virtualized rows remount discs as they scroll; drop the detached.
		nodes.retain(|&n| app.ui.contains(n));
	}
	nodes.push(root);
	root
}

/// Points the GitHub fallback at the active repository's github.com
/// remote.
pub fn sync(app: &mut Kraken) {
	let github = app.session.repo().and_then(|r| {
		r.snap
			.remotes
			.iter()
			.find(|remote| remote.name == "origin")
			.or_else(|| r.snap.remotes.first())
			.and_then(|remote| avatars::github_repo(&remote.url))
	});
	app.avatars.github = github;
}
