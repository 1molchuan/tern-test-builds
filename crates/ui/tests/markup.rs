//! `ui!` markup against the real runtime: element trees, refs, components and
//! fragments.

use stencil_ui::{Child, Component, EventKind, Handle, InlineStyle, IntoChild, NodeId, Ui, ui};

#[derive(Default)]
struct App {
	clicks: u32,
}

#[derive(Default)]
struct Row {
	label: String,
	meta:  Option<Child<App>>,
}

impl Row {
	fn label(mut self, label: &str) -> Self {
		label.clone_into(&mut self.label);
		self
	}

	fn meta(mut self, meta: impl IntoChild<App> + 'static) -> Self {
		self.meta = Some(Child::new(meta));
		self
	}
}

struct RowHandle {
	root:  NodeId,
	label: NodeId,
}

impl Handle for RowHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl Component<App> for Row {
	type Handle = RowHandle;

	fn mount(self, ui: &mut Ui<App>, parent: NodeId) -> RowHandle {
		let r = ui!(ui, parent =>
			<button class="nav-row">
				<span ref=label class="lbl">{self.label}</span>
				<span class="meta">{self.meta}</span>
			</button>
		);
		RowHandle { root: r.root, label: r.label }
	}
}

#[test]
fn mounts_elements_refs_and_control_flow() {
	let mut ui = Ui::<App>::new();
	let body = ui.body();
	let items = ["a", "b"];
	let flag = true;
	let r = ui!(&mut ui, body =>
		<div class="nav-group" class:on={flag} style="display:flex;gap:1px" data-id="x">
			<span ref=label class="lbl">"Canvas"</span>
			for item in items { <i ref=dots class="dot">{item}</i> }
			if flag { <b ref=maybe>"yes"</b> }
			<button ref=go on:click={|app: &mut App, _| app.clicks += 1}>"go"</button>
		</div>
	);
	assert_eq!(ui.parent(r.root), Some(body));
	assert!(ui.has_class(r.root, "nav-group") && ui.has_class(r.root, "on"));
	assert_eq!(ui.text_content(r.label), "Canvas");
	assert_eq!(r.dots.len(), 2);
	assert_eq!(ui.text_content(r.dots[1]), "b");
	assert!(r.maybe.is_some());
	assert!(ui.has_handler(r.go, EventKind::Click));
	assert_eq!(ui.attr(r.root, "data-id").and_then(|v| v.text()).as_deref(), Some("x"));
	// `gap` expands to row-gap + column-gap.
	assert_eq!(
		ui.node(r.root)
			.inline
			.as_deref()
			.map_or_default(InlineStyle::len),
		3
	);
}

#[test]
fn mounts_components_with_setters_slots_and_fragments() {
	let mut ui = Ui::<App>::new();
	let body = ui.body();
	let r = ui!(&mut ui, body =>
		<nav>
			<Row ref=row label="Review" meta={ui!(<span class="badge rv-count">"4"</span>)} class="on"/>
		</nav>
	);
	assert!(ui.has_class(r.row.root, "on"));
	assert_eq!(ui.text_content(r.row.label), "Review");
	assert_eq!(ui.text_content(r.row.root), "Review4");
}

#[test]
fn footer_and_kbd_tags_with_ua_styles_and_text_transform() {
	let mut ui = Ui::<App>::new();
	let _ = ui.add_sheet(
		"t.css",
		"body{margin:0;font:12px sans-serif} .up{text-transform:uppercase} kbd{border:1px solid}",
	);
	let body = ui.body();
	let r = ui!(&mut ui, body =>
		<footer ref=foot>
			<span ref=up class="up">"real straße"<kbd ref=key>"j"</kbd></span>
			<div><span ref=plain>"REAL STRASSE"<kbd>"J"</kbd></span></div>
		</footer>
	);
	ui.update(0.0);
	let style = |n: NodeId| ui.node(n).style().computed.clone();
	assert_eq!(
		style(r.foot).keyword(stencil_ui::css::Property::Display),
		Some(stencil_ui::css::Keyword::Block)
	);
	assert_eq!(
		style(r.key).keyword(stencil_ui::css::Property::Display),
		Some(stencil_ui::css::Keyword::Inline)
	);
	assert!(matches!(
		style(r.key).get(stencil_ui::css::Property::FontFamily),
		stencil_ui::css::Value::FontFamilies(f)
			if f[..] == [stencil_ui::css::FontFamily::Generic(stencil_ui::css::GenericFamily::Monospace)]
	));
	// The DOM keeps the source text; layout shapes the uppercased text (the
	// transform inherits into the kbd).
	assert_eq!(ui.text_content(r.up), "real straßej");
	let (up, plain) = (ui.rect(r.up), ui.rect(r.plain));
	assert!((up.w - plain.w).abs() < 0.01, "{} vs {}", up.w, plain.w);
}
