//! Size observers: told after the first layout, then only when the border
//! box changed, within `finish_layout`'s rounds; gone with their node.

use stencil_ui::{HasUi, NodeId, Tag, Ui, finish_layout, gfx};

struct App {
	ui:   Ui<Self>,
	told: Vec<(NodeId, gfx::Size)>,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

fn told(app: &mut App, node: NodeId, size: gfx::Size) {
	app.told.push((node, size));
}

/// One host frame: a layout batch finished with no fit of its own.
fn frame(app: &mut App) {
	app.ui.begin_layout_batch();
	app.ui.flush();
	finish_layout(app, |_| {});
}

#[test]
fn observers_hear_the_first_layout_and_each_change() {
	let mut app = App { ui: Ui::new(), told: Vec::new() };
	app.ui.set_viewport(400.0, 300.0, 1.0);
	let body = app.ui.body();
	let el = app.ui.create(Tag::Div);
	app.ui.append(body, el);
	app.ui.set_style(el, "width:120px;height:40px");
	app.ui.observe_size(el, told);
	frame(&mut app);
	assert_eq!(app.told, [(el, gfx::Size::new(120.0, 40.0))]);
	frame(&mut app);
	assert_eq!(app.told.len(), 1, "an unchanged box is not told again");
	app.ui.set_style(el, "width:80px;height:40px");
	frame(&mut app);
	assert_eq!(app.told[1..], [(el, gfx::Size::new(80.0, 40.0))]);
	app.ui.renotify_sizes();
	frame(&mut app);
	assert_eq!(app.told.len(), 3, "renotified at the same size");
	app.ui.remove(el);
	frame(&mut app);
	assert_eq!(app.told.len(), 3, "a removed node's observer goes with it");
}

#[test]
fn one_node_is_renotified_and_a_closure_keeps_what_it_captured() {
	let mut app = App { ui: Ui::new(), told: Vec::new() };
	app.ui.set_viewport(400.0, 300.0, 1.0);
	let body = app.ui.body();
	let [a, b] = [(); 2].map(|()| {
		let el = app.ui.create(Tag::Div);
		app.ui.append(body, el);
		app.ui.set_style(el, "width:50px;height:10px");
		el
	});
	let key = b;
	app.ui.observe_size(a, told);
	app.ui
		.observe_size(b, move |app: &mut App, _, size| app.told.push((key, size)));
	frame(&mut app);
	assert_eq!(app.told.len(), 2);
	app.ui.renotify_size(b);
	frame(&mut app);
	assert_eq!(app.told[2..], [(b, gfx::Size::new(50.0, 10.0))], "only b is told again");
}
