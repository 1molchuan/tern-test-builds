//! `ui!` retained/patch markup against the real runtime: element trees,
//! refs, props, components and slots.

use std::{cell::Cell, rc::Rc};

use stencil_ui::{Document, EventKind, InlineStyle, NodeId, Props, RetainedComponent, ui};

#[derive(Props)]
struct RowProps<'a> {
	label: &'a str,
}

struct RowState {
	label: String,
	text:  NodeId,
	meta:  NodeId,
}

struct Row;

impl RetainedComponent for Row {
	type Action = ();
	type Props<'a> = RowProps<'a>;
	type State = RowState;

	fn mount(doc: &mut Document, parent: NodeId, props: Self::Props<'_>) -> (NodeId, Self::State) {
		let root = doc.create(stencil_ui::Tag::Button);
		doc.append(parent, root);
		let (mut text, mut meta) = (NodeId::default(), NodeId::default());
		ui!(patch doc, root =>
			<button class="nav-row">
				<span ref={&mut text} class="lbl"/>
				<span ref={&mut meta} class="meta"/>
			</button>
		);
		(root, RowState { label: props.label.to_owned(), text, meta })
	}

	fn slot(_doc: &Document, _root: NodeId, state: &Self::State) -> NodeId {
		state.meta
	}

	fn patch(_doc: &mut Document, _root: NodeId, state: &mut Self::State, props: Self::Props<'_>) {
		state.label.clear();
		state.label.push_str(props.label);
	}

	fn render(doc: &mut Document, _root: NodeId, state: &mut Self::State) {
		let label = state.label.as_str();
		ui!(patch doc, state.text => <span class="lbl">{label}</span>);
	}
}

#[test]
fn mounts_elements_refs_and_control_flow() {
	let mut ui = Document::new();
	let body = ui.body();
	let items = ["a", "b"];
	let flag = true;
	let clicks = Rc::new(Cell::new(0_u32));
	let on_click = clicks.clone();
	let (mut root, mut label, mut maybe, mut go) =
		(NodeId::default(), NodeId::default(), None::<NodeId>, NodeId::default());
	ui!(retain &mut ui, body =>
		<div ref={&mut root} class="nav-group" class:on={flag} style="display:flex;gap:1px" data-id="x">
			<span ref={&mut label} class="lbl">"Canvas"</span>
			for item in items, key = item { <i class="dot">{item}</i> }
			if flag { <b ref={&mut maybe}>"yes"</b> }
			<button ref={&mut go} on:click={move |_, _| on_click.set(on_click.get() + 1)}>"go"</button>
		</div>
	);
	assert_eq!(ui.parent(root), Some(body));
	assert!(ui.has_class(root, "nav-group") && ui.has_class(root, "on"));
	assert_eq!(ui.text_content(label), "Canvas");
	let second_dot = ui.children(root)[2];
	assert_eq!(ui.text_content(second_dot), "b");
	assert!(maybe.is_some());
	assert!(ui.has_handler(go, EventKind::Click));
	ui.click(go);
	assert_eq!(clicks.get(), 1);
	assert_eq!(ui.attr(root, "data-id").and_then(|v| v.text()).as_deref(), Some("x"));
	// `gap` expands to row-gap + column-gap.
	assert_eq!(
		ui.node(root)
			.inline
			.as_deref()
			.map_or_default(InlineStyle::len),
		3
	);
}

#[test]
fn mounts_components_with_props_and_slots() {
	let mut ui = Document::new();
	let body = ui.body();
	let mut row = NodeId::default();
	ui!(retain &mut ui, body =>
		<nav>
			<Row ref={&mut row} label="Review" class="on">
				<span class="badge rv-count">"4"</span>
			</Row>
		</nav>
	);
	assert!(ui.has_class(row, "on"));
	let label_node = ui.children(row)[0];
	assert_eq!(ui.text_content(label_node), "Review");
	assert_eq!(ui.text_content(row), "Review4");
}

#[test]
fn footer_and_kbd_tags_with_ua_styles_and_text_transform() {
	let mut ui = Document::new();
	let _ = ui.add_sheet(
		"t.css",
		"body{margin:0;font:12px sans-serif} .up{text-transform:uppercase} kbd{border:1px solid}",
	);
	let body = ui.body();
	let (mut foot, mut up, mut key, mut plain) =
		(NodeId::default(), NodeId::default(), NodeId::default(), NodeId::default());
	ui!(retain &mut ui, body =>
		<footer ref={&mut foot}>
			<span ref={&mut up} class="up">"real straße"<kbd ref={&mut key}>"j"</kbd></span>
			<div><span ref={&mut plain}>"REAL STRASSE"<kbd>"J"</kbd></span></div>
		</footer>
	);
	ui.update(0.0);
	let style = |n: NodeId| ui.node(n).style().computed.clone();
	assert_eq!(
		style(foot).keyword(stencil_ui::css::Property::Display),
		Some(stencil_ui::css::Keyword::Block)
	);
	assert_eq!(
		style(key).keyword(stencil_ui::css::Property::Display),
		Some(stencil_ui::css::Keyword::Inline)
	);
	assert!(matches!(
		style(key).get(stencil_ui::css::Property::FontFamily),
		stencil_ui::css::Value::FontFamilies(f)
			if f[..] == [stencil_ui::css::FontFamily::Generic(stencil_ui::css::GenericFamily::Monospace)]
	));
	// The DOM keeps the source text; layout shapes the uppercased text (the
	// transform inherits into the kbd).
	assert_eq!(ui.text_content(up), "real straßej");
	let (up, plain) = (ui.rect(up).raw(), ui.rect(plain).raw());
	assert!((up.w - plain.w).abs() < 0.01, "{} vs {}", up.w, plain.w);
}
