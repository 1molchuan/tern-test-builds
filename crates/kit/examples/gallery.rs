//! Headless gallery of kit's views, each rendered in the light theme and then,
//! on the same document, the dark theme (diagrams re-render on the switch).
//!
//! - Content: the seeded `auth-architecture` doc in the page's doc view wrapper
//!   (`article.doc > h1.doc-title + div.md`) and the request-flow diagram in a
//!   tile-preview-sized `.tl-prev` → `target/kit-gallery-light.png` and
//!   `target/kit-gallery-dark.png`.
//! - Markdown features ([`FEATURES_MD`]): every construct beyond the
//!   prototype's (typeset math, h5/h6, loose and numbered lists, highlighted
//!   code, swatches, images, breaks, raw HTML) in the doc view wrapper →
//!   `target/kit-gallery-markdown-light.png` and
//!   `target/kit-gallery-markdown-dark.png`.
//! - Sidebar shapes ([`SHAPES`]): one app window per shape (topbar, sidebar,
//!   panel), open and collapsed, and the navigator beside a repository dock →
//!   `target/kit-gallery-shape-<name>-<theme>.png`.
//!
//! `cargo run -p stencil-kit --example gallery`.

use std::{
	fs,
	path::{Path, PathBuf},
};

use stencil_icons::Icon;
use stencil_kit::{
	Badge, DiagramFit, DiagramView, Dock, DockItem, DockPip, FlatRow, MarkdownView, NavGroup,
	NavKind, NavRow, NavToggle, Navigator, RowPool, RowView, TREE_ROW, Theme, ToggleMark, Tree,
	TreeItem, TreePane, assets, flatten,
};
use stencil_ui::{Component, HasUi, NodeId, Tag, Ui, gfx, ui};

/// Viewport width in CSS px (the doc XP's scroll area is 860 wide; the article
/// is 700).
const WIDTH: u32 = 760;
/// Viewport height in CSS px (fits the whole doc).
const HEIGHT: u32 = 1900;
/// Sidebar-shape window size in CSS px (a MacBook-sized app window).
const SHAPE_SIZE: (u32, u32) = (1440, 900);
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

/// The markdown-features page: one of each construct the prototype page does
/// not render.
const FEATURES_MD: &str = r#"Inline math sits on the baseline: $e^{i\pi}+1=0$, and the roots of $ax^2+bx+c=0$ are $x=\frac{-b\pm\sqrt{b^2-4ac}}{2a}$ in running text.

$$
x = \frac{-b \pm \sqrt{b^2-4ac}}{2a}
$$

$$\sum_{k=1}^{n} k^2 = \frac{n(n+1)(2n+1)}{6} \qquad \int_{0}^{\infty} e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2} \qquad \lim_{n\to\infty}\left(1+\frac{1}{n}\right)^n = e$$

\begin{pmatrix} a & b \\ c & d \end{pmatrix}\begin{bmatrix} x \\ y \end{bmatrix} = \begin{bmatrix} ax+by \\ cx+dy \end{bmatrix}

$$|x| = \begin{cases} x & \text{if } x \ge 0 \\ -x & \text{otherwise} \end{cases}$$

$$\begin{aligned} (a+b)^2 &= a^2 + 2ab + b^2 \\ &\le 2\left(a^2+b^2\right) \end{aligned}$$

$$\textcolor{#e5484d}{\alpha} + \textcolor{#3d6fff}{\beta} = \colorbox{#3d6fff33}{$\gamma$} + \fcolorbox{teal}{#2fae7422}{$\delta$} + \boxed{\varepsilon}$$

Colored inline: $\color{orange} a^2+b^2=c^2$, and a broken formula $\frac{1}{$ shows its source.

Setext heading
--------------

##### Fifth-level heading

###### Sixth-level heading

3. ordered from three
4. with `inline code`

- loose item one

  with a second paragraph

- loose item two

* [x] done task
* [ ] open task
  - nested bullet

| Left | Center | Right |
|:-----|:------:|------:|
| a    |  $x^2$ |  1.50 |
| long cell | ~~struck~~ | 12.00 |

```rust
fn main() {
	let v: Vec<u32> = (1..=3).collect(); // three
	println!("{v:?}");
}
```

```python
def area(r: float) -> float:
    return 3.14159 * r ** 2
```

```json
{ "name": "stencil", "math": true, "size": 42 }
```

Autolinks: <https://example.com>, www.stencil.dev and hello@example.com. Image: ![architecture diagram](https://example.com/arch.png "Architecture").

Swatches: #1e90ff, #e5484d80 and `#2fae74`. ~~Strikethrough~~ text.
Hard break here\
next line, and inline <kbd>html</kbd> stays literal.

<details>
<summary>Raw HTML block</summary>
</details>
"#;

/// The app-side shell the shape windows borrow: the panel (an app's
/// `shell.css`), a git sidebar's filter and hairline branch foot, and a
/// stand-in diff stage.
const SHAPE_CSS: &str = include_str!("gallery-shapes.css");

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

/// A "Sidebar shapes" window: file name part and the builder filling the body
/// (and setting the root's shell classes).
type Shape = (&'static str, fn(&mut Ui<App>));

/// Sidebar shapes, one window each: the docked tree (and its pooled, flat-row
/// form), the floating card and the navigator, open and collapsed; then the
/// navigator beside the dock.
const SHAPES: &[Shape] = &[
	("tree", docked_tree),
	("tree-collapsed", |ui| {
		docked_tree(ui);
		collapse(ui);
	}),
	("tree-pooled", pooled_tree),
	("card", floating_card),
	("card-collapsed", |ui| {
		floating_card(ui);
		collapse(ui);
	}),
	("navigator", |ui| navigator(ui, false)),
	("navigator-collapsed", |ui| navigator(ui, true)),
	("dock", |ui| dock(ui, false)),
	("dock-collapsed", |ui| dock(ui, true)),
];

fn main() {
	let gpu = gfx::Gpu::new().expect("a GPU");
	let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
	content(&gpu, &mut gfx::Renderer::new(&gpu), &out);
	features(&gpu, &mut gfx::Renderer::new(&gpu), &out);
	for &(name, build) in SHAPES {
		// A renderer per document: its glyph atlas is keyed by the document's
		// glyph source.
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut app = App { ui: Ui::new() };
		let ui = &mut app.ui;
		stencil_kit::install(ui);
		let errors = ui.add_sheet("gallery.css", SHAPE_CSS, 10_000);
		assert!(errors.is_empty(), "{errors:?}");
		#[expect(clippy::cast_precision_loss, reason = "small viewport sizes")]
		ui.set_viewport(SHAPE_SIZE.0 as f32, SHAPE_SIZE.1 as f32, SCALE);
		build(ui);
		for (theme, now) in [(Theme::Light, 0.0), (Theme::Dark, 10_000.0)] {
			let path = out.join(format!("kit-gallery-shape-{name}-{}.png", theme.name()));
			shoot(&mut app, &gpu, &mut renderer, SHAPE_SIZE, theme, now, &path);
			println!("{name} {}: {}", theme.name(), path.display());
		}
	}
}

/// The content views: markdown doc and diagram tile previews.
fn content(gpu: &gfx::Gpu, renderer: &mut gfx::Renderer, out: &Path) {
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

	for (theme, now) in [(Theme::Light, 0.0), (Theme::Dark, 10_000.0)] {
		let path = out.join(format!("kit-gallery-{}.png", theme.name()));
		shoot(&mut app, gpu, renderer, (WIDTH, HEIGHT), theme, now, &path);
		let ui = &mut app.ui;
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

/// The markdown-features page ([`FEATURES_MD`]) in the doc view wrapper, the
/// viewport fitted to its height.
fn features(gpu: &gfx::Gpu, renderer: &mut gfx::Renderer, out: &Path) {
	let mut app = App { ui: Ui::new() };
	let ui = &mut app.ui;
	stencil_kit::install(ui);
	#[expect(clippy::cast_precision_loss, reason = "small viewport sizes")]
	ui.set_viewport(WIDTH as f32, HEIGHT as f32, SCALE);
	let body = ui.body();
	ui.set_style(body, "margin:0");
	let surface = ui.create(Tag::Div);
	ui.set_style(surface, "background:var(--xp-bg);min-height:100vh;padding:1px 0 16px");
	ui.append(body, surface);
	let article = ui.create(Tag::Article);
	ui.add_class(article, "doc");
	ui.set_style(article, "padding-bottom:0");
	ui.append(surface, article);
	let title = ui.create(Tag::H1);
	ui.add_class(title, "doc-title");
	ui.append_text(title, "Markdown features");
	ui.append(article, title);
	Component::mount(MarkdownView::default().source(FEATURES_MD), ui, article);
	ui.update(0.0);
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "page height")]
	let height = ui.rect(surface).h.ceil() as u32;
	#[expect(clippy::cast_precision_loss, reason = "small viewport sizes")]
	ui.set_viewport(WIDTH as f32, height as f32, SCALE);
	for (theme, now) in [(Theme::Light, 0.0), (Theme::Dark, 10_000.0)] {
		let path = out.join(format!("kit-gallery-markdown-{}.png", theme.name()));
		shoot(&mut app, gpu, renderer, (WIDTH, height), theme, now, &path);
		println!("markdown {}: {}", theme.name(), path.display());
	}
}

/// Applies `theme`, lets its color transitions (`body{transition:background
/// .4s}`) finish and settles code highlighting and diagrams, then writes the
/// `size` (CSS px) frame to `path`.
fn shoot(
	app: &mut App,
	gpu: &gfx::Gpu,
	renderer: &mut gfx::Renderer,
	size: (u32, u32),
	theme: Theme,
	now: f64,
	path: &Path,
) {
	theme.apply(&mut app.ui);
	if stencil_kit::highlight::settle() {
		app.ui.update(now);
		stencil_ui::run_callbacks(app);
	}
	let ui = &mut app.ui;
	ui.update(now);
	ui.update(now + 2_000.0);
	ui.scene(gpu, renderer);
	while stencil_kit::settle_diagrams() {
		ui.scene(gpu, renderer);
	}
	let scene = ui.scene(gpu, renderer).clone();
	let canvas = stencil_ui::paint::canvas_color(ui);
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "scale 2")]
	let px = |css: u32| (css as f32 * SCALE) as u32;
	let image = renderer.render_to_image(
		gpu,
		&scene,
		&mut ui.glyph_source(),
		px(size.0),
		px(size.1),
		SCALE,
		canvas,
	);
	image.save_png(path).expect("write png");
}

/// The window chrome every shape shares: the topbar (sidebar toggle, app
/// mark, repo switcher, crumb) and the `#panel`. Returns the panel.
fn window(ui: &mut Ui<App>) -> NodeId {
	let body = ui.body();
	ui!(ui, body =>
		<div id="topbar">
			<button class="icon-btn side-t" aria-label="Toggle sidebar"><i:sidebar/></button>
			<span class="logo"><i:branch/></span>
			<span class="slash">"/"</span>
			<button class="tb-btn"><span class="ws-av">"KS"</span>"kv-scratch"</button>
			<span class="slash">"/"</span>
			<div id="crumbs"><span class="seg cur">"NOTES.md"</span></div>
		</div>
	);
	ui!(ui, body => <main id="panel"></main>).root
}

/// The stand-in work surface inside the panel: a diff of `NOTES.md`.
fn stage(ui: &mut Ui<App>, panel: NodeId) {
	let r = ui!(ui, panel =>
		<div class="g-stage">
			<div class="g-head"><i:file/>"NOTES.md"<span class="st">"+4 −0"</span></div>
			<div ref=lines class="g-body"></div>
		</div>
	);
	let lines = [
		"# Notes",
		"",
		"- Sidebar shapes land in the kit: list, navigator, docked tree, floating card.",
		"- Git sidebars adopt the navigator; the rail stays for collapse.",
	];
	for (i, text) in lines.into_iter().enumerate() {
		ui!(ui, r.lines =>
			<div class="g-line add"><span class="gut">{(i + 1).to_string()}</span>{format!("+ {text}")}</div>
		);
	}
}

/// A git sidebar's hairline branch foot (`main ↑0 ↓0` over `No upstream · 1
/// commit`).
fn branch_foot(ui: &mut Ui<App>, parent: NodeId) {
	ui!(ui, parent =>
		<div class="g-foot">
			<div class="r1"><i:branch/>"main"<span class="ab">"↑0 ↓0"</span></div>
			<div class="r2">"No upstream · 1 commit"</div>
		</div>
	);
}

/// Collapses the sidebar (`html.side-collapsed`).
fn collapse(ui: &mut Ui<App>) {
	let root = ui.root();
	ui.add_class(root, "side-collapsed");
}

/// Docked tree (`html.side-docked` + [`TreePane`]): a git ref tree
/// flush inside the panel, with a folder, a closed folder, the checked-out
/// branch, an attention badge and empty kinds.
fn docked_tree(ui: &mut Ui<App>) {
	let root = ui.root();
	ui.add_class(root, "side-docked");
	let panel = window(ui);
	let items = vec![
		TreeItem::new("history", "History")
			.icon(Icon::History)
			.meta("1"),
		TreeItem::new("changes", "Changes")
			.icon(Icon::Diff)
			.badge("3"),
		TreeItem::new("terminal", "Terminal").icon(Icon::Terminal),
		TreeItem::section("branches", "Branches")
			.meta("5")
			.spaced()
			.children(vec![
				TreeItem::new("feature", "feature")
					.icon(Icon::Folder)
					.meta("2")
					.open(true)
					.children(vec![
						TreeItem::new("feature/graph-lanes", "graph-lanes")
							.icon(Icon::Branch)
							.meta("↑2"),
						TreeItem::new("feature/x", "x").icon(Icon::Branch),
					]),
				TreeItem::new("fix", "fix")
					.icon(Icon::Folder)
					.meta("2")
					.children(vec![
						TreeItem::new("fix/lane-colors", "lane-colors").icon(Icon::Branch),
						TreeItem::new("fix/utf8-paths", "utf8-paths").icon(Icon::Branch),
					]),
				TreeItem::new("main", "main")
					.icon(Icon::Check)
					.meta("↑0 ↓0")
					.current(true),
			]),
		TreeItem::section("tags", "Tags").meta("1").children(vec![
			TreeItem::new("v0.1.0", "v0.1.0")
				.icon(Icon::Tag)
				.meta("bd71cc7"),
		]),
		TreeItem::section("remotes", "Remotes"),
		TreeItem::section("stashes", "Stashes"),
		TreeItem::section("worktrees", "Worktrees"),
		TreeItem::section("submodules", "Submodules"),
	];
	let tree = Tree::default()
		.label("Repository")
		.items(items)
		.selected("changes");
	let pane = Component::mount(TreePane::default().tree(tree), ui, panel);
	branch_foot(ui, pane.foot);
	stage(ui, panel);
}

/// Fills [`RowPool`] slots from flattened rows.
struct FlatView<'a>(&'a [FlatRow<'a>]);

impl RowView<App> for FlatView<'_> {
	type Slot = ();

	fn create(&mut self, _: &mut Ui<App>, _: NodeId) {}

	fn fill(&mut self, ui: &mut Ui<App>, node: NodeId, (): &mut (), row: usize) {
		self.0[row].sync(ui, node);
	}
}

/// Pooled tree ([`RowPool`] slots filled by [`FlatRow::sync`]): a file tree
/// in the docked pane, each row drawing its indent guides from `--d`.
fn pooled_tree(ui: &mut Ui<App>) {
	let root = ui.root();
	ui.add_class(root, "side-docked");
	let panel = window(ui);
	let r = ui!(ui, panel =>
		<nav class="tree-pane">
			<label class="tree-filter"><i:funnel/><input placeholder="Filter files"/></label>
			<div ref=body class="tree-body"></div>
		</nav>
	);
	let file =
		|id: &str, icon: Icon| TreeItem::new(id, id.rsplit('/').next().unwrap_or(id)).icon(icon);
	let dir = |id: &str, open: bool, kids: Vec<TreeItem>| {
		let icon = if open { Icon::FolderOpen } else { Icon::Folder };
		file(id, icon).open(open).children(kids)
	};
	let items = vec![
		dir("crates", true, vec![
			dir("crates/files", true, vec![
				dir("crates/files/src", true, vec![
					file("crates/files/src/lib.rs", Icon::FileCode),
					file("crates/files/src/model.rs", Icon::FileCode),
					file("crates/files/src/worker.rs", Icon::FileCode),
				]),
				file("crates/files/Cargo.toml", Icon::File),
				file("crates/files/README.md", Icon::Markdown),
			]),
			dir("crates/kit", false, vec![file("crates/kit/Cargo.toml", Icon::File)]),
		]),
		dir("docs", true, vec![file("docs/PLAN.md", Icon::Markdown)]),
		file(".gitignore", Icon::File),
		file("justfile", Icon::File),
	];
	let rows = flatten(&items, &|item| item.open);
	let mut pool = RowPool::new(ui, r.body, TREE_ROW, 6);
	pool.set_len(ui, rows.len());
	ui.flush();
	pool.sync(ui, &mut FlatView(&rows), false);
	let selected = rows
		.iter()
		.position(|row| row.item.id == "crates/files/src/model.rs");
	if let Some(node) = selected.and_then(|row| pool.node(row)) {
		ui.add_class(node, "on");
	}
	stage(ui, panel);
}

/// A floating-card nav group: key, label, rows (icon, label, mono meta).
type CardGroup = (&'static str, &'static str, &'static [(Icon, &'static str, &'static str)]);

/// The floating card's ref groups.
const CARD_GROUPS: &[CardGroup] = &[
	("branches", "Branches", &[
		(Icon::Branch, "feature/graph-lanes", "↑2"),
		(Icon::Branch, "feature/x", ""),
		(Icon::Branch, "fix/lane-colors", ""),
		(Icon::Check, "main", "↑0 ↓0"),
	]),
	("tags", "Tags", &[(Icon::Tag, "v0.1.0", "bd71cc7")]),
];

/// Floating card (`html.side-float`): the list sidebar lifted into its own
/// card beside the panel, with gray selection, leading carets and the empty
/// kinds folded into one row.
fn floating_card(ui: &mut Ui<App>) {
	let root = ui.root();
	ui.add_class(root, "side-float");
	let panel = window(ui);
	let body = ui.body();
	let side = ui!(ui, body =>
		<aside id="sidebar">
			<label class="side-filter"><i:search/><input placeholder="Filter"/></label>
			<div class="nav-group"><div class="nav-items"><div ref=ws></div></div></div>
		</aside>
	);
	let (sidebar, ws) = (side.root, side.ws);
	Component::mount(
		NavRow::default()
			.icon(Icon::History)
			.label("History")
			.meta("1"),
		ui,
		ws,
	);
	let changes = NavRow::default()
		.icon(Icon::Diff)
		.label("Changes")
		.meta(Badge::new("3").review(true));
	Component::mount(changes, ui, ws).set_on(ui, true);
	Component::mount(NavRow::default().icon(Icon::Terminal).label("Terminal"), ui, ws);
	for &(key, label, rows) in CARD_GROUPS {
		let group = Component::mount(NavGroup::default().key(key).label(label), ui, sidebar);
		group.set_count(ui, rows.len());
		for &(icon, label, meta) in rows {
			Component::mount(NavRow::default().icon(icon).label(label).meta(meta), ui, group.items);
		}
	}
	ui!(ui, sidebar =>
		<button class="nav-fold" title="Remotes, stashes, worktrees, submodules">
			<i:chev/><span class="lbl">"Remotes, stashes, worktrees…"</span><span class="n">"0"</span>
		</button>
	);
	let foot = ui!(ui, sidebar => <div class="side-foot"></div>).root;
	branch_foot(ui, foot);
	stage(ui, panel);
}

/// Dock ([`Dock`] at the window's left edge, `html.has-dock`): the navigator
/// window with four open repositories — the active one with changes, one
/// behind its upstream, a clean one, a busy one — and the `+`.
fn dock(ui: &mut Ui<App>, collapsed: bool) {
	navigator(ui, collapsed);
	let body = ui.body();
	let dock = Component::mount(
		Dock::<App>::new("Repositories")
			.keys("⌘")
			.add("Add a repository", ""),
		ui,
		body,
	);
	let items = [
		DockItem::new("kv", "kv-scratch")
			.detail("main · 3 changes")
			.pip(DockPip::Attention("3".into())),
		DockItem::new("st", "stencil")
			.detail("example/density · 2 behind")
			.pip(DockPip::Accent("↓2".into())),
		DockItem::new("pi", "pi").detail("main"),
		DockItem::new("ca", "can.ac")
			.detail("main · Fetching…")
			.pip(DockPip::Live),
	];
	dock.set_items(ui, &items, Some("kv"));
}

/// The navigator's ref kinds: key, label, icon, count.
const NAV_KINDS: &[(&str, &str, Icon, usize)] = &[
	("branches", "Branches", Icon::Branch, 4),
	("remotes", "Remotes", Icon::Globe, 0),
	("tags", "Tags", Icon::Tag, 1),
	("stashes", "Stashes", Icon::Stash, 0),
	("worktrees", "Worktrees", Icon::Layers, 0),
	("submodules", "Submodules", Icon::Box, 0),
];

/// Navigator ([`Navigator`] in `#sidebar`, the panel following its width):
/// Changes and Terminal as independent toggles (Changes pressed, with an
/// attention count), six ref kinds as icon tabs (the empty ones dimmed), the
/// branches listed with a folder and the checked-out branch, and the hairline
/// branch foot. Collapsed, the same buttons form the icon rail.
fn navigator(ui: &mut Ui<App>, collapsed: bool) {
	let panel = window(ui);
	let body = ui.body();
	let side = ui!(ui, body => <aside id="sidebar"></aside>).root;
	let mut nav = Navigator::<App>::default()
		.toggle(NavToggle::new("changes", "Changes", Icon::Diff).keys("W"))
		.toggle(NavToggle::new("terminal", "Terminal", Icon::Terminal))
		.active("branches")
		.collapsed(collapsed)
		.follow(panel);
	for (i, &(key, label, icon, _)) in NAV_KINDS.iter().enumerate() {
		let kind = NavKind::new(key, label, icon).keys(&(i + 1).to_string());
		nav = nav.kind(if key == "branches" {
			kind.action(Icon::Plus, "New branch", "New branch  ⌘B")
		} else {
			kind
		});
	}
	let nav = Component::mount(nav, ui, side);
	nav.set_pressed(ui, "changes", true);
	nav.set_toggle_mark(ui, "changes", ToggleMark::Count(3));
	for &(key, _, _, n) in NAV_KINDS {
		nav.set_count(ui, key, n);
	}
	let rows: [(Icon, &str, &str, u8); 5] = [
		(Icon::Folder, "feature", "2", 0),
		(Icon::Branch, "graph-lanes", "↑2", 1),
		(Icon::Branch, "x", "", 1),
		(Icon::Branch, "fix-lane-colors", "", 0),
		(Icon::Check, "main", "", 0),
	];
	for (icon, label, meta, depth) in rows {
		let row =
			Component::mount(NavRow::default().icon(icon).label(label).meta(meta), ui, nav.list);
		if depth > 0 {
			ui.set_style_prop(row.root, "padding-left", "24px");
		}
	}
	branch_foot(ui, nav.foot);
	nav.set_foot_mark(ui, Icon::Branch, "main · 0 ahead, 0 behind", "", false);
	stage(ui, panel);
}
