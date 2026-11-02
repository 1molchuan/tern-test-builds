//! Author avatars.
//!
//! An initials disc on a per-person gradient (the kit's
//! presence avatars), replaced by the fetched Gravatar / GitHub picture
//! once the followed repository's host resolved it
//! ([`stencil_git::repos::Repos::avatar`]: in process here, by the host's
//! daemon elsewhere).
//!
//! Every mounted disc registers under its email; when the picture arrives
//! it is uploaded once and each live disc repaints with it.

use std::{cell::RefCell, rc::Rc};

use rustc_hash::FxHashMap;
use stencil_git::{avatars, repos::Repos};
use stencil_ui::{
	ImageKey, NodeId, PaintCx, Painted, Tag, Ui,
	css::Property as P,
	gfx::{self, ImageData, ImageFormat},
};

use crate::view::Tern;

/// Discs registered under one email before detached ones are pruned.
const PRUNE_AT: usize = 64;

/// Uploaded pictures by lowercase email, shared with the painters.
type Images = Rc<RefCell<FxHashMap<String, ImageKey>>>;

/// The avatar registry.
#[derive(Default)]
pub struct Avatars {
	/// Uploaded pictures.
	images: Images,
	/// Mounted discs by lowercase email (pruned as they detach).
	nodes:  FxHashMap<String, Vec<NodeId>>,
	/// The followed repository's host, which fetches the pictures.
	host:   u8,
	/// The followed repository's GitHub `(owner, repo)`, for the API
	/// fallback.
	github: Option<(String, String)>,
}

impl Avatars {
	/// Uploads pictures that arrived from `repos`' hosts and repaints their
	/// discs; returns whether any arrived.
	pub fn poll(&mut self, ui: &mut Ui<Tern>, repos: &Repos) -> bool {
		let arrived = repos.avatars();
		for (email, avatar) in &arrived {
			let key = email.trim().to_lowercase();
			let image = ui.add_image(ImageData {
				width:  avatar.width,
				height: avatar.height,
				format: ImageFormat::Rgba8Premul,
				bytes:  avatar.pixels.iter().flat_map(|px| px.0).collect(),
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
pub fn mount(app: &mut Tern, parent: NodeId, name: &str, email: &str, class: &str) -> NodeId {
	let key = email.trim().to_lowercase();
	let avatars = &mut app.git.avatars;
	app.session
		.repos
		.avatar(avatars.host, email, avatars.github.clone());
	let ui = &mut app.ui;
	let root = ui.create(Tag::Span);
	ui.add_class(root, "av-img");
	for c in class.split_whitespace() {
		ui.add_class(root, c);
	}
	ui.set_attr(root, "title", format!("{name} <{email}>"));
	ui.style(root).text(
		P::Background,
		&stencil_kit::avatar_background(if key.is_empty() { name } else { &key }),
	);
	ui.append_text(root, &stencil_kit::initials(name));
	ui.set_painted(root, Disc { images: Rc::clone(&avatars.images), email: key.clone() });
	if avatars.images.borrow().contains_key(&key) {
		ui.add_class(root, "has-img");
	}
	ui.append(parent, root);
	let nodes = avatars.nodes.entry(key).or_default();
	if nodes.len() >= PRUNE_AT {
		// Virtualized rows remount discs as they scroll; drop the detached.
		nodes.retain(|&n| ui.contains(n));
	}
	nodes.push(root);
	root
}

/// One disc's picture, once uploaded.
struct Disc {
	images: Images,
	email:  String,
}

impl Painted for Disc {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Some(key) = self.images.borrow().get(&self.email).copied() else {
			return;
		};
		let Some(image) = cx.image(key) else {
			return;
		};
		let size = cx.content.w.min(cx.content.h);
		let rect = gfx::Rect { x: cx.content.x, y: cx.content.y, w: size, h: size };
		cx.scene
			.image(rect, gfx::Radii::all(size / 2.0), image, 1.0, gfx::Sampling::Linear);
	}
}

/// Points the pictures at the host of the repository the Files tabs follow
/// ([`super::focused_root`]: the focused git block's), and the GitHub
/// fallback at its github.com remote.
pub fn sync(app: &mut Tern) {
	let root = super::focused_root(app);
	if let Some(root) = &root {
		app.git.avatars.host = root.host;
	}
	let github = root
		.and_then(|root| app.session.repos.get(&root))
		.and_then(|r| {
			r.snap
				.remotes
				.iter()
				.find(|remote| remote.name == "origin")
				.or_else(|| r.snap.remotes.first())
				.and_then(|remote| avatars::github_repo(&remote.url))
		});
	app.git.avatars.github = github;
}
