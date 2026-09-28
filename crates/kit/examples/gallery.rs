//! Headless gallery of the content views: the seeded `auth-architecture` doc
//! in the page's doc view wrapper (`article.doc > h1.doc-title + div.md`) and
//! the request-flow diagram in a tile-preview-sized `.tl-prev`, rendered in
//! the light theme and then, on the same document, the dark theme (diagrams
//! re-render on the theme switch).
//!
//! `cargo run -p stencil-kit --example gallery` →
//! `target/kit-gallery-light.png` and `target/kit-gallery-dark.png`.

use std::{fs, path::PathBuf};

use stencil_kit::{DiagramFit, DiagramView, MarkdownView, Theme, assets};
use stencil_ui::{Component, HasUi, Tag, Ui, gfx};

/// Viewport width in CSS px (the doc XP's scroll area is 860 wide; the article
/// is 700).
const WIDTH: u32 = 760;
/// Viewport height in CSS px (fits the whole doc).
const HEIGHT: u32 = 1900;
/// Device pixels per CSS px.
const SCALE: f32 = 2.0;

/// stencil-app's `.tl-prev` rules (its `tiles.css`), which the tile previews
/// below borrow.
const TILE_PREVIEW_CSS: &str = "
.tl-prev{flex:1;min-height:0;margin:0 7px \
                                7px;border-radius:7px;background:var(--card);box-shadow:inset 0 0 \
                                0 1px var(--l1);overflow:hidden;position:relative}
[data-theme=dark] .tl-prev{background:#0b0b0c}
.tl-prev .mmd{position:absolute;inset:6px;display:grid;place-items:center}
.tl-prev .mmd svg{width:100%!important;height:100%!important;max-width:none!important}
";

/// The gallery app.
struct App {
	/// Its UI.
	ui: Ui<Self>,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

fn main() {
	let gpu = gfx::Gpu::new().expect("a GPU");
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut app = App { ui: Ui::new() };
	let ui = &mut app.ui;
	stencil_kit::install(ui);
	let errors = ui.add_sheet("gallery.css", TILE_PREVIEW_CSS, 10_000);
	assert!(errors.is_empty(), "{errors:?}");
	#[expect(clippy::cast_precision_loss, reason = "small viewport sizes")]
	ui.set_viewport(WIDTH as f32, HEIGHT as f32, SCALE);

	let seeds = assets::dir().join("seeds");
	let doc_src =
		fs::read_to_string(seeds.join("auth-architecture.md")).expect("auth-architecture seed");
	let tiles = ["request-flow.mmd", "session-lifecycle.mmd"]
		.map(|name| fs::read_to_string(seeds.join(name)).expect("diagram seed"));

	let body = ui.body();
	ui.set_style(body, "margin:0");
	// The doc XP's surface (`.xp-shell.settled{background:var(--xp-bg)}` over
	// the page).
	let surface = ui.create(Tag::Div);
	ui.set_style(surface, "background:var(--xp-bg);min-height:100vh;padding:1px 0 40px");
	ui.append(body, surface);
	let article = ui.create(Tag::Article);
	ui.add_class(article, "doc");
	ui.set_style(article, "padding-bottom:24px");
	ui.append(surface, article);
	let title = ui.create(Tag::H1);
	ui.add_class(title, "doc-title");
	ui.append_text(title, "Auth architecture");
	ui.append(article, title);
	let md = MarkdownView::default().source(doc_src).skip_title(true);
	let md = Component::mount(md, ui, article);

	// Tile previews (`.tl-prev` inside a 200px tile: 186x111.25), as the
	// page's shelf shows the seeded diagrams (wide flowchart: meet; state
	// diagram: slice from the top).
	let row = ui.create(Tag::Div);
	ui.set_style(row, "display:flex;gap:16px;padding:0 32px;justify-content:center");
	ui.append(surface, row);
	for src in tiles {
		let prev = ui.create(Tag::Div);
		ui.add_class(prev, "tl-prev");
		ui.set_style(prev, "flex:none;width:186px;height:111.25px;margin:0");
		ui.append(row, prev);
		Component::mount(DiagramView::default().source(src).fit(DiagramFit::Auto), ui, prev);
	}

	let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
	for (theme, now) in [(Theme::Light, 0.0), (Theme::Dark, 10_000.0)] {
		theme.apply(&mut app.ui);
		let ui = &mut app.ui;
		// Let the theme's color transitions (`body{transition:background .4s}`)
		// finish.
		ui.update(now);
		ui.update(now + 2_000.0);
		ui.scene(&gpu, &mut renderer);
		while stencil_kit::settle_diagrams() {
			ui.scene(&gpu, &mut renderer);
		}
		let scene = ui.scene(&gpu, &mut renderer).clone();
		let canvas = stencil_ui::paint::canvas_color(ui);
		let image = renderer.render_to_image(
			&gpu,
			&scene,
			&mut ui.glyph_source(),
			WIDTH * 2,
			HEIGHT * 2,
			SCALE,
			canvas,
		);
		let path = out.join(format!("kit-gallery-{}.png", theme.name()));
		image.save_png(&path).expect("write png");
		let root = ui.rect(md.root);
		println!(
			"{}: {} (md {:.1}x{:.1} at {:.1},{:.1})",
			theme.name(),
			path.display(),
			root.w,
			root.h,
			root.x,
			root.y
		);
		for (id, el) in &md.headings {
			let r = ui.rect(*el);
			println!("  h-{id}: y {:.1}", r.y);
		}
	}
}
