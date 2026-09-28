//! Media and binary changes: the old and new side side by side — image
//! previews (PNG, JPEG, GIF, WebP, SVG; LFS objects resolved from the
//! local store) on a checkerboard, and cards for binaries, files over the
//! size guard and LFS objects that are not fetched.

use std::rc::Rc;

use stencil_ui::{
	ImageKey, NodeId, PaintCx,
	gfx::{self, ImageData, ImageFormat},
	ui,
};

use super::Kraken;
use crate::git::{
	asset::{Assets, MAX_FILE_BYTES, Picture, Side},
	model::{LfsOp, short},
	ops::Op,
};

/// Uploaded previews of the shown change (released when it changes).
#[derive(Default)]
pub struct Media {
	/// Image keys to release.
	images: Vec<ImageKey>,
}

/// Releases the previews (the surface closed or shows something else).
pub fn clear(app: &mut Kraken) {
	for key in std::mem::take(&mut app.diff.media.images) {
		app.ui.remove_image(key);
	}
}

/// `1.2 KB`-style size.
pub fn bytes(n: u64) -> String {
	const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
	if n < 1024 {
		return format!("{n} B");
	}
	#[expect(clippy::cast_precision_loss, reason = "a display approximation")]
	let mut value = n as f64 / 1024.0;
	let mut unit = 0;
	while value >= 1024.0 && unit + 1 < UNITS.len() {
		value /= 1024.0;
		unit += 1;
	}
	if value < 10.0 {
		format!("{value:.1} {}", UNITS[unit])
	} else {
		format!("{value:.0} {}", UNITS[unit])
	}
}

/// Mounts both sides of `assets` into `parent` (the state area); `labels`
/// name the old and new side.
pub fn mount(app: &mut Kraken, parent: NodeId, assets: &Assets, labels: (String, String)) {
	clear(app);
	let r = ui!(&mut app.ui, parent =>
		<div class="kd-media">
			<div ref=old class="kd-mcol o"/>
			<div ref=new class="kd-mcol n"/>
		</div>
	);
	side(app, r.old, &assets.old, false, &labels.0);
	side(app, r.new, &assets.new, true, &labels.1);
}

/// One side: its label, the preview or card, and a metadata line.
fn side(app: &mut Kraken, col: NodeId, side: &Side, new: bool, label: &str) {
	let ui = &mut app.ui;
	let pm = if new { "+" } else { "−" };
	let r = ui!(ui, col =>
		<div class="kd-w">
			<div class="kd-mlab"><span class="pm">{pm}</span><span class="lb">{label.to_owned()}</span></div>
			<div ref=frame class="kd-mbox"/>
			<div ref=meta class="kd-mmeta"/>
		</div>
	);
	let lfs = side.lfs_oid().map(|oid| format!("LFS {}", short(oid)));
	let mut meta: Vec<String> = Vec::new();
	match side {
		Side::Empty => {
			let text = if new { "Deleted" } else { "Did not exist" };
			let hint = if new {
				"The file is gone on this side."
			} else {
				"The file is new on this side."
			};
			ui.add_class(r.frame, "none");
			ui!(ui, r.frame =>
				<div class="kd-mcard"><div class="t">{text}</div><div class="s">{hint}</div></div>
			);
		},
		Side::Text { size, .. } => {
			meta.push(String::from("Text"));
			meta.push(bytes(*size));
			ui!(ui, r.frame =>
				<div class="kd-mcard"><span class="kd-card-ic"><i:doc/></span><div class="t">"Text content"</div><div class="s">"Not comparable with the other side."</div></div>
			);
		},
		Side::Image { picture, size, .. } => {
			meta.push(picture.kind.label().to_owned());
			meta.push(format!("{}×{}", picture.width, picture.height));
			meta.push(bytes(*size));
			ui.add_class(r.frame, "img");
			let key = ui.add_image(ImageData {
				width:  picture.pw,
				height: picture.ph,
				format: ImageFormat::Rgba8Premul,
				bytes:  bytemuck::cast_slice(&picture.pixels).to_vec(),
			});
			app.diff.media.images.push(key);
			paint(app, r.frame, picture, key);
		},
		Side::Binary { size, .. } => {
			meta.push(String::from("Binary"));
			meta.push(bytes(*size));
			ui!(ui, r.frame =>
				<div class="kd-mcard"><span class="kd-card-ic"><i:box/></span><div class="t">"Binary file"</div><div class="s">"No preview for this format."</div></div>
			);
		},
		Side::TooLarge { size, .. } => {
			meta.push(bytes(*size));
			ui!(ui, r.frame =>
				<div class="kd-mcard warn">
					<span class="kd-card-ic"><i:warn/></span>
					<div class="t">"Too large to show"</div>
					<div class="s">{format!("{} is over the {} limit.", bytes(*size), bytes(MAX_FILE_BYTES))}</div>
				</div>
			);
		},
		Side::LfsMissing { oid, size } => {
			meta.push(bytes(*size));
			ui!(ui, r.frame =>
				<div class="kd-mcard lfs">
					<span class="kd-card-ic"><i:database/></span>
					<div class="t">"LFS object not fetched"</div>
					<div class="s mono">{format!("{} · {}", short(oid), bytes(*size))}</div>
					<button class="btn sm" title="git lfs pull"
						on:click={|app: &mut Kraken, _| { app.session.run(Op::Lfs(LfsOp::Pull)); app.render(); }}><i:download/>"Pull LFS objects"</button>
				</div>
			);
		},
	}
	let ui = &mut app.ui;
	meta.extend(lfs);
	for (i, part) in meta.iter().enumerate() {
		if i > 0 {
			ui!(ui, r.meta => <span class="sep">"·"</span>);
		}
		ui!(ui, r.meta => <span class="mono">{part.clone()}</span>);
	}
}

/// Paints `picture` (uploaded as `key`) centred in `frame`, fitted and
/// never scaled past its natural size.
fn paint(app: &mut Kraken, frame: NodeId, picture: &Picture, key: ImageKey) {
	#[expect(clippy::cast_precision_loss, reason = "preview sizes are at most 2048 px")]
	let (w, h, natural) = (picture.pw as f32, picture.ph as f32, picture.width as f32);
	// The preview may be downsampled: its natural size is the source's.
	let natural_scale = natural / w.max(1.0);
	app.ui.set_painter(
		frame,
		Some(Rc::new(move |cx: &mut PaintCx<'_>| {
			let Some(image) = cx.image(key) else {
				return;
			};
			let pad = 12.0;
			let (bw, bh) = ((cx.content.w - pad * 2.0).max(1.0), (cx.content.h - pad * 2.0).max(1.0));
			let scale = (bw / w).min(bh / h).min(natural_scale);
			let (dw, dh) = (w * scale, h * scale);
			let rect = gfx::Rect {
				x: cx.content.x + (cx.content.w - dw) / 2.0,
				y: cx.content.y + (cx.content.h - dh) / 2.0,
				w: dw,
				h: dh,
			};
			cx.scene.image(rect, gfx::Radii::all(2.0), image, 1.0);
		})),
	);
}

#[cfg(test)]
mod tests {
	use super::bytes;

	#[test]
	fn sizes_read_in_binary_units() {
		assert_eq!(bytes(512), "512 B");
		assert_eq!(bytes(1536), "1.5 KB");
		assert_eq!(bytes(40 * 1024 * 1024), "40 MB");
	}
}
