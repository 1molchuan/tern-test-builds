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
//! - Form controls ([`controls`]): a menu with sections, checks, a disabled and
//!   a danger item and an open submenu; selects, a combo, checkboxes, text /
//!   number / search fields, split views and color wells →
//!   `target/kit-gallery-controls-<theme>.png`.
//! - Dialog ([`dialog`]): a tabbed form dialog scoped to one pane of a split
//!   window (form rows, two columns, an inline and a banner error) with its
//!   color picker open → `target/kit-gallery-dialog-<theme>.png`.
//! - Data grid (`gallery_grid/demo.rs`): a 100 000 × 50 table with a frozen
//!   column, filters, sorts, skeleton rows and a selection; its inline editor
//!   open; scrolled far →
//!   `target/kit-gallery-grid[-edit|-scrolled]-<theme>.png`.
//!
//! `cargo run -p stencil-kit --example gallery`.

use std::{
	fs,
	path::{Path, PathBuf},
};

use stencil_icons::Icon;
use stencil_kit::{
	Axis, Badge, CheckState, Checkbox, ColorPicker, ColorWell, Combo, DiagramFit, DiagramView,
	Dialog, DialogSize, Dock, DockItem, DockPip, FlatRow, MarkdownView, Menu, MenuItem, NavGroup,
	NavKind, NavRow, NavToggle, Navigator, NumberField, NumberRange, RowPool, RowView, SearchField,
	Select, SelectOption, Side, Split, TREE_ROW, TextField, Theme, ToggleMark, Tree, TreeItem,
	TreePane, assets, flatten, form,
};
use stencil_ui::{
	Component, HasUi, InputEvent, Key, Modifiers, NodeId, Tag, Ui,
	css::{Length, Property as P},
	gfx, ui,
};

#[path = "gallery_grid/demo.rs"]
mod grid_demo;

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
	grid_demo::run(&gpu, &out);
	for theme in [Theme::Light, Theme::Dark] {
		for (name, build, size) in
			[("controls", controls as fn(&mut App), CONTROLS_SIZE), ("dialog", dialog, CONTROLS_SIZE)]
		{
			let mut renderer = gfx::Renderer::new(&gpu);
			let mut app = App { ui: Ui::new() };
			stencil_kit::install(&mut app.ui);
			let errors = app.ui.add_sheet("gallery.css", CONTROLS_CSS);
			assert!(errors.is_empty(), "{errors:?}");
			#[expect(clippy::cast_precision_loss, reason = "small viewport sizes")]
			app.ui.set_viewport(size.0 as f32, size.1 as f32, SCALE);
			// The palette and glass follow the theme the views open under.
			theme.apply(&mut app.ui);
			build(&mut app);
			let path = out.join(format!("kit-gallery-{name}-{}.png", theme.name()));
			shoot(&mut app, &gpu, &mut renderer, size, theme, 0.0, &path);
			println!("{name} {}: {}", theme.name(), path.display());
		}
	}
	for &(name, build) in SHAPES {
		// A renderer per document: its glyph atlas is keyed by the document's
		// glyph source.
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut app = App { ui: Ui::new() };
		let ui = &mut app.ui;
		stencil_kit::install(ui);
		let errors = ui.add_sheet("gallery.css", SHAPE_CSS);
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
	let errors = ui.add_sheet("gallery.css", TILE_PREVIEW_CSS);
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
			ui.style(row.root).set(P::PaddingLeft, 24.0);
		}
	}
	branch_foot(ui, nav.foot);
	nav.set_foot_mark(ui, Icon::Branch, "main · 0 ahead, 0 behind", "", false);
	stage(ui, panel);
}

/// The form-control pages' viewport (CSS px).
const CONTROLS_SIZE: (u32, u32) = (1120, 760);

/// The control pages' frame: cards on the panel, and the split window the
/// dialog is scoped to.
const CONTROLS_CSS: &str = "
.gx-page{position:absolute;inset:0;display:flex;flex-wrap:wrap;align-content:flex-start;gap:18px;\
                            padding:26px;background:var(--panel)}
.gx-card{width:338px;display:flex;flex-direction:column;gap:12px;padding:16px 18px \
                            18px;border-radius:12px;background:var(--card);box-shadow:0 0 0 1px \
                            var(--l2),0 1px 2px rgba(0,0,0,.03)}
[data-theme=dark] .gx-card{background:var(--raise)}
.gx-card.tall{height:334px}
.gx-t{margin:0;font-size:12.5px;font-weight:500;color:var(--t3)}
.gx-row{display:flex;align-items:center;flex-wrap:wrap;gap:10px 14px}
.gx-col{display:flex;flex-direction:column;align-items:flex-start;gap:10px}
.gx-col>.fld{align-self:stretch}
.gx-split{height:196px;border-radius:10px;overflow:hidden;box-shadow:inset 0 0 0 1px var(--l2)}
.gx-fill{flex:1;display:grid;place-items:center;font:12px var(--mono);color:var(--t3)}
.gx-win{position:absolute;inset:0;display:flex;padding:8px;background:var(--page)}
.gx-win>.sv{border-radius:16px;overflow:hidden;background:var(--panel);box-shadow:0 0 0 1px \
                            var(--l1),0 30px 80px -40px rgba(24,30,70,.28)}
.gx-lines{display:flex;flex-direction:column;gap:12px;padding:22px 26px}
.gx-line{height:12px;border-radius:6px;background:var(--l1)}
.gx-side{padding:18px;font-size:13px;color:var(--t3)}
";

/// Appends `<div class="…">` to `parent`.
fn gx_div(ui: &mut Ui<App>, parent: NodeId, class: &str) -> NodeId {
	let n = ui.create(Tag::Div);
	for c in class.split_whitespace() {
		ui.add_class(n, c);
	}
	ui.append(parent, n);
	n
}

/// Appends a titled demo card to `parent`; returns it.
fn gx_card(ui: &mut Ui<App>, parent: NodeId, title: &str) -> NodeId {
	let card = gx_div(ui, parent, "gx-card");
	let t = ui.create(Tag::H3);
	ui.add_class(t, "gx-t");
	ui.append_text(t, title);
	ui.append(card, t);
	card
}

/// Fills a split pane with a centered mono caption.
fn gx_fill(ui: &mut Ui<App>, pane: NodeId, text: &str) {
	let f = gx_div(ui, pane, "gx-fill");
	ui.append_text(f, text);
}

/// Presses `key` on the focused element.
fn gx_press(app: &mut App, key: Key) {
	let event = InputEvent::KeyDown {
		key,
		mods: Modifiers::default(),
		repeat: false,
		physical: Default::default(),
	};
	Ui::handle_input(app, |app| &mut app.ui, event);
}

/// SQLite's column types, as a select's options.
fn gx_types() -> Vec<SelectOption<&'static str>> {
	["INTEGER", "TEXT", "BLOB", "REAL", "NUMERIC"]
		.map(|t| SelectOption::new(t, t))
		.to_vec()
}

/// Form controls: a context menu opened from the keyboard with its Export
/// submenu open, selects (plain, compact mono, empty) and a combo,
/// checkboxes (on, off, mixed, disabled), text / invalid / number / search
/// fields, a row split holding a column split, and color wells.
fn controls(app: &mut App) {
	let ui = &mut app.ui;
	let body = ui.body();
	ui.set_style(body, "margin:0");
	let page = gx_div(ui, body, "gx-page");
	let menu_card = gx_card(ui, page, "Menu");
	ui.add_class(menu_card, "tall");

	let c = gx_card(ui, page, "Select and combo");
	let col = gx_div(ui, c, "gx-col");
	let row = gx_div(ui, col, "gx-row");
	let encodings = vec![
		SelectOption::new("utf8", "UTF-8"),
		SelectOption::new("utf16", "UTF-16").detail("le"),
		SelectOption::new("latin1", "Latin-1"),
	];
	Component::mount(
		Select::<App, &str>::default()
			.label("Encoding")
			.options(encodings)
			.value("utf8"),
		ui,
		row,
	);
	Component::mount(
		Select::<App, &str>::default()
			.label("Type")
			.sm(true)
			.mono(true)
			.options(gx_types())
			.value("INTEGER"),
		ui,
		row,
	);
	Component::mount(
		Select::<App, &str>::default()
			.label("Table")
			.placeholder("Choose a table…")
			.option("users", "users"),
		ui,
		col,
	);
	let combo = Combo::<App>::default()
		.label("Type")
		.mono(true)
		.value("VARCHAR(255)")
		.suggestions(
			["INTEGER", "TEXT", "VARCHAR(255)", "BLOB"]
				.map(String::from)
				.to_vec(),
		);
	Component::mount(combo, ui, col);

	let c = gx_card(ui, page, "Checkbox");
	let col = gx_div(ui, c, "gx-col");
	Component::mount(Checkbox::<App>::default().label("Not null").checked(true), ui, col);
	Component::mount(Checkbox::<App>::default().label("Primary key"), ui, col);
	Component::mount(
		Checkbox::<App>::default()
			.label("Select all columns")
			.state(CheckState::Mixed),
		ui,
		col,
	);
	Component::mount(Checkbox::<App>::default().label("Unique").disabled(true), ui, col);

	let c = gx_card(ui, page, "Fields");
	let col = gx_div(ui, c, "gx-col");
	Component::mount(
		TextField::<App>::default()
			.label("Table name")
			.mono(true)
			.value("users"),
		ui,
		col,
	);
	Component::mount(
		TextField::<App>::default()
			.label("Name")
			.clearable(true)
			.invalid(true)
			.value("1st table"),
		ui,
		col,
	);
	Component::mount(
		NumberField::<App>::default()
			.label("Page size")
			.number(4096)
			.unit("bytes")
			.range(NumberRange { min: 512, max: 65_536, step: 512 }),
		ui,
		col,
	);
	Component::mount(
		SearchField::<App>::default()
			.placeholder("Find in table")
			.keys("⌘F"),
		ui,
		col,
	);
	Component::mount(SearchField::<App>::default().sm(true).value("alice"), ui, col);

	let c = gx_card(ui, page, "Split");
	let holder = gx_div(ui, c, "gx-split");
	let split = Component::mount(
		Split::<App>::default()
			.fraction(0.38)
			.min(60.0, 60.0)
			.label("Resize editor"),
		ui,
		holder,
	);
	gx_fill(ui, split.first, "tables");
	let inner = Component::mount(
		Split::<App>::default()
			.axis(Axis::Column)
			.fraction(0.62)
			.min(40.0, 32.0)
			.label("Resize results"),
		ui,
		split.second,
	);
	gx_fill(ui, inner.first, "results");
	gx_fill(ui, inner.second, "messages");

	let c = gx_card(ui, page, "Color");
	let row = gx_div(ui, c, "gx-row");
	Component::mount(
		ColorWell::<App>::default()
			.label("Text color")
			.value(Some("#3d6fff".into())),
		ui,
		row,
	);
	Component::mount(
		ColorWell::<App>::default()
			.label("Background")
			.none("Default"),
		ui,
		row,
	);

	// The menu, opened from the keyboard over its card: down to Export and
	// into its submenu.
	ui.update(0.0);
	let r = ui.rect(menu_card);
	let menu = Menu::<App>::default()
		.item(MenuItem::section("Table users"))
		.item(MenuItem::new("Browse table").lead(Icon::Grid).sub("⌘1"))
		.item(MenuItem::new("Copy create statement").lead(Icon::Copy))
		.item(MenuItem::new("Show row ids").checked(true))
		.item(MenuItem::new("Wrap long values").checked(false))
		.item(MenuItem::separator())
		.item(
			MenuItem::submenu("Export", vec![
				MenuItem::new("CSV…").sub("⌘⇧E"),
				MenuItem::new("JSON…"),
				MenuItem::new("SQL dump…").disabled(true),
			])
			.lead(Icon::Download),
		)
		.item(
			MenuItem::new("Modify table…")
				.lead(Icon::Pen)
				.disabled(true),
		)
		.item(MenuItem::separator())
		.item(MenuItem::new("Delete table…").lead(Icon::Trash).danger())
		.select(0);
	menu.open(ui, r.x + 18.0, r.y + 40.0);
	for key in [Key::Down, Key::Down, Key::Down, Key::Down, Key::Right] {
		gx_press(app, key);
	}
}

/// A form dialog scoped to the left pane of a split window: header icon,
/// title, subtitle and tabs; a section of rows (field, select, checkboxes),
/// a two-column section with an inline error and a color well whose picker
/// is open; help text, an error banner and the footer (Show SQL lead,
/// Cancel, Save ⌘⏎).
fn dialog(app: &mut App) {
	let ui = &mut app.ui;
	let body = ui.body();
	ui.set_style(body, "margin:0");
	let win = gx_div(ui, body, "gx-win");
	let split = Component::mount(
		Split::<App>::default()
			.fraction(0.76)
			.min(420.0, 160.0)
			.label("Resize sidebar"),
		ui,
		win,
	);
	let lines = gx_div(ui, split.first, "gx-lines");
	for w in [62_u8, 88, 74, 91, 55, 80, 67, 85, 72, 60, 90, 77, 58, 83, 70, 64, 92, 75, 81, 69] {
		let l = gx_div(ui, lines, "gx-line");
		ui.style(l).set(P::Width, Length::Percent(f32::from(w)));
	}
	let side = gx_div(ui, split.second, "gx-side");
	ui.append_text(side, "Schema");
	ui.update(0.0);
	let tabs = [("fields", "Fields"), ("constraints", "Constraints"), ("sql", "SQL")]
		.map(|(v, l)| (v.to_owned(), l.to_owned()))
		.to_vec();
	let dlg = Dialog::<App>::new("Edit table")
		.subtitle("main.users · 4 columns")
		.icon(Icon::Database)
		.size(DialogSize::Md)
		.tabs(tabs, "fields", |_: &mut App, _| {})
		.primary("Save", |_: &mut App| {})
		.button("Show SQL", Side::Lead, |_: &mut App| {})
		.open(ui, split.first);

	let rows = form::section(ui, dlg.body, None);
	let name = form::row(ui, rows, "Table name");
	Component::mount(TextField::<App>::default().mono(true).value("users"), ui, name.control);
	let schema = form::row(ui, rows, "Schema");
	Component::mount(
		Select::<App, &str>::default()
			.option("main", "main")
			.option("temp", "temp")
			.value("main"),
		ui,
		schema.control,
	);
	let opts = form::bare(ui, rows);
	Component::mount(Checkbox::<App>::default().label("Without rowid"), ui, opts.control);
	Component::mount(Checkbox::<App>::default().label("Strict").checked(true), ui, opts.control);

	let section = form::section(ui, dlg.body, Some("Column"));
	let [left, right] = form::columns(ui, section);
	let col = form::row(ui, left, "Name");
	Component::mount(TextField::<App>::default().mono(true).value("email"), ui, col.control);
	col.set_error(ui, Some("A column named email already exists"));
	let ty = form::row(ui, left, "Type");
	Component::mount(
		Combo::<App>::default()
			.mono(true)
			.value("TEXT")
			.suggestions(["INTEGER", "TEXT", "BLOB"].map(String::from).to_vec()),
		ui,
		ty.control,
	);
	let def = form::row(ui, right, "Default");
	Component::mount(TextField::<App>::default().mono(true).placeholder("NULL"), ui, def.control);
	let collation = form::row(ui, right, "Collation");
	Component::mount(
		Select::<App, &str>::default()
			.mono(true)
			.options(
				["BINARY", "NOCASE", "RTRIM"]
					.map(|c| SelectOption::new(c, c))
					.to_vec(),
			)
			.value("NOCASE"),
		ui,
		collation.control,
	);
	let color = form::row(ui, left, "Color");
	let well = Component::mount(
		ColorWell::<App>::default()
			.label("Color")
			.value(Some("#2fae74".into())),
		ui,
		color.control,
	);
	form::help(
		ui,
		dlg.body,
		"Saving rebuilds the table in one transaction; nothing changes until then.",
	);
	dlg.set_error(ui, Some("near \"FORM\": syntax error"));
	dlg.focus_first(ui);
	ui.update(0.0);
	let anchor = stencil_ui::Handle::root(&well);
	ColorPicker::<App>::default()
		.value(Some("#2fae74".into()))
		.none("Default")
		.recent(["#e5484d", "#2fae74", "#6e56cf"].map(String::from).to_vec())
		.open_below(ui, anchor);
}
