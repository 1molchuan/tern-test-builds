//! Tree mapping (roles, names, pruning, states), change detection and
//! actions over small laid-out documents.

use accesskit::{
	Action, ActionData, ActionRequest, Node, Role, TextPosition, TextSelection, Toggled, TreeId,
	TreeUpdate,
};

use super::{WINDOW, node_id};
use crate::{Event, EventKind, NodeId, PointerButton, Tag, Ui};

struct App {
	ui:  Ui<Self>,
	log: Vec<String>,
}

fn ui_of(app: &mut App) -> &mut Ui<App> {
	&mut app.ui
}

fn app() -> App {
	let mut ui = Ui::new();
	let css = "html, body { margin: 0 } .scroll { height: 40px; overflow: auto }";
	let errors = ui.add_sheet("base.css", css, 0);
	assert!(errors.is_empty(), "{errors:?}");
	App { ui, log: Vec::new() }
}

/// Appends a `tag` with `attrs` to `parent`.
fn el(app: &mut App, parent: NodeId, tag: Tag, attrs: &[(&str, &'static str)]) -> NodeId {
	let node = app.ui.create(tag);
	for &(name, value) in attrs {
		app.ui.set_attr(node, name, value);
	}
	app.ui.append(parent, node);
	node
}

/// Lays the document out and builds its complete tree.
fn tree(app: &mut App) -> TreeUpdate {
	app.ui.update(0.0);
	app.ui.accessibility_tree(Some("Test"))
}

/// The node for element `id`, if exposed.
fn find(update: &TreeUpdate, id: NodeId) -> Option<&Node> {
	let id = node_id(id);
	update
		.nodes
		.iter()
		.find(|(n, _)| *n == id)
		.map(|(_, node)| node)
}

fn node(update: &TreeUpdate, id: NodeId) -> &Node {
	find(update, id).expect("exposed")
}

fn request(target: NodeId, action: Action, data: Option<ActionData>) -> ActionRequest {
	ActionRequest { action, target_tree: TreeId::ROOT, target_node: node_id(target), data }
}

fn act(app: &mut App, target: NodeId, action: Action, data: Option<ActionData>) -> bool {
	app.ui.update(0.0);
	Ui::accessibility_action(app, ui_of, &request(target, action, data))
}

#[test]
fn explicit_role_overrides_the_tag() {
	let mut app = app();
	let body = app.ui.body();
	let div = el(&mut app, body, Tag::Div, &[("role", "button")]);
	app.ui.append_text(div, "Go");
	let switch = el(&mut app, body, Tag::Button, &[("role", "switch")]);
	let fallback = el(&mut app, body, Tag::Div, &[("role", "bogus tab")]);
	let unknown = el(&mut app, body, Tag::Nav, &[("role", "bogus")]);
	let link = el(&mut app, body, Tag::A, &[("href", "https://stencil.so")]);
	app.ui.append_text(link, "Home");
	let anchor = el(&mut app, body, Tag::A, &[]);
	app.ui.append_text(anchor, "plain");
	let heading = el(&mut app, body, Tag::H3, &[]);
	app.ui.append_text(heading, "Title");
	let presentational = el(&mut app, body, Tag::Ul, &[("role", "presentation")]);
	let item = el(&mut app, presentational, Tag::Li, &[]);
	app.ui.append_text(item, "x");
	let update = tree(&mut app);

	assert_eq!(node(&update, div).role(), Role::Button);
	assert_eq!(node(&update, div).label(), Some("Go"));
	assert_eq!(node(&update, switch).role(), Role::Switch);
	assert_eq!(node(&update, fallback).role(), Role::Tab, "first recognized token wins");
	assert_eq!(node(&update, unknown).role(), Role::Navigation, "no recognized token: the tag");
	assert_eq!(node(&update, link).role(), Role::Link);
	assert_eq!(node(&update, anchor).role(), Role::GenericContainer, "a without href");
	assert_eq!(node(&update, heading).role(), Role::Heading);
	assert_eq!(node(&update, heading).level(), Some(3));
	assert!(find(&update, presentational).is_none(), "presentation hides the element");
	assert_eq!(node(&update, item).role(), Role::ListItem, "…but not its content");
	let window = &update
		.nodes
		.iter()
		.find(|(id, _)| *id == WINDOW)
		.expect("window")
		.1;
	assert_eq!(window.role(), Role::Window);
	assert_eq!(window.label(), Some("Test"));
	assert!(window.children().contains(&node_id(item)), "ignored ancestors flatten");
}

#[test]
fn name_precedence_follows_accname() {
	let mut app = app();
	let body = app.ui.body();
	let caption = el(&mut app, body, Tag::Span, &[("id", "cap")]);
	app.ui.append_text(caption, "From labelledby");
	let attrs =
		[("aria-labelledby", "cap"), ("aria-label", "From aria-label"), ("title", "From title")];
	let button = el(&mut app, body, Tag::Button, &attrs);
	app.ui.append_text(button, "From content");
	let update = tree(&mut app);
	assert_eq!(node(&update, button).label(), Some("From labelledby"));
	assert_eq!(node(&update, button).description(), Some("From title"));

	app.ui.remove_attr(button, "aria-labelledby");
	assert_eq!(node(&tree(&mut app), button).label(), Some("From aria-label"));
	app.ui.remove_attr(button, "aria-label");
	let update = tree(&mut app);
	assert_eq!(node(&update, button).label(), Some("From content"));
	app.ui.clear_children(button);
	let update = tree(&mut app);
	assert_eq!(node(&update, button).label(), Some("From title"));
	assert_eq!(node(&update, button).description(), None, "the title became the name");

	let label = el(&mut app, body, Tag::Label, &[("for", "name")]);
	app.ui.append_text(label, "Your name");
	let field = el(&mut app, body, Tag::Input, &[("id", "name"), ("placeholder", "Jane")]);
	let bare = el(&mut app, body, Tag::Input, &[("placeholder", "Search")]);
	let update = tree(&mut app);
	assert_eq!(node(&update, field).label(), Some("Your name"), "label beats placeholder");
	assert_eq!(node(&update, bare).label(), Some("Search"));
	assert_eq!(node(&update, bare).placeholder(), Some("Search"));
}

#[test]
fn hidden_subtrees_are_pruned() {
	let mut app = app();
	let body = app.ui.body();
	let shown = el(&mut app, body, Tag::P, &[]);
	app.ui.append_text(shown, "shown");
	let mut hidden = Vec::new();
	for attrs in [[("hidden", "")], [("aria-hidden", "true")], [("inert", "")]] {
		let parent = el(&mut app, body, Tag::Div, &attrs);
		let button = el(&mut app, parent, Tag::Button, &[]);
		app.ui.append_text(button, "secret");
		hidden.extend([parent, button]);
	}
	let invisible = el(&mut app, body, Tag::Div, &[]);
	app.ui.set_style(invisible, "visibility:hidden");
	let gone = el(&mut app, invisible, Tag::Button, &[]);
	app.ui.append_text(gone, "gone");
	let visible = el(&mut app, invisible, Tag::Button, &[]);
	app.ui.set_style(visible, "visibility:visible");
	app.ui.append_text(visible, "back");
	let icon = el(&mut app, body, Tag::Svg, &[]);
	let named = el(&mut app, body, Tag::Svg, &[("aria-label", "Logo")]);
	let update = tree(&mut app);

	assert!(find(&update, shown).is_some());
	for node in hidden {
		assert!(find(&update, node).is_none());
	}
	assert!(find(&update, invisible).is_none() && find(&update, gone).is_none());
	assert_eq!(node(&update, visible).label(), Some("back"), "visible inside visibility:hidden");
	assert!(find(&update, icon).is_none(), "unnamed svg is decoration");
	assert_eq!(node(&update, named).role(), Role::Image);
	let labels = update
		.nodes
		.iter()
		.filter(|(_, n)| n.value() == Some("secret"))
		.count();
	assert_eq!(labels, 0);
}

#[test]
fn focus_checked_and_expanded_states() {
	let mut app = app();
	let body = app.ui.body();
	let field = el(&mut app, body, Tag::Input, &[]);
	let mixed = el(&mut app, body, Tag::Div, &[("role", "checkbox"), ("aria-checked", "mixed")]);
	let switch = el(&mut app, body, Tag::Div, &[("role", "switch")]);
	let toggle = el(&mut app, body, Tag::Button, &[("aria-pressed", "true")]);
	let menu =
		el(&mut app, body, Tag::Button, &[("aria-expanded", "true"), ("aria-haspopup", "menu")]);
	let off = el(&mut app, body, Tag::Button, &[("disabled", "")]);
	app.ui.focus(field);
	let update = tree(&mut app);

	assert_eq!(update.focus, node_id(field));
	assert!(node(&update, field).supports_action(Action::Focus));
	assert!(!node(&update, mixed).supports_action(Action::Focus), "not focusable");
	assert_eq!(node(&update, mixed).toggled(), Some(Toggled::Mixed));
	assert_eq!(node(&update, switch).toggled(), Some(Toggled::False), "unchecked by default");
	assert_eq!(node(&update, toggle).toggled(), Some(Toggled::True));
	assert_eq!(node(&update, menu).is_expanded(), Some(true));
	assert!(node(&update, menu).supports_action(Action::Collapse));
	assert!(node(&update, off).is_disabled());
	assert!(!node(&update, off).supports_action(Action::Click));

	app.ui.blur();
	assert_eq!(tree(&mut app).focus, WINDOW);
}

#[test]
fn updates_only_after_changes() {
	let mut app = app();
	let body = app.ui.body();
	let p = el(&mut app, body, Tag::P, &[]);
	let text = app.ui.append_text(p, "one");
	let field = el(&mut app, body, Tag::Input, &[]);
	app.ui.focus(field);
	app.ui.update(0.0);
	assert!(app.ui.accessibility_update(Some("T"), false).is_some(), "first update");
	assert!(app.ui.accessibility_update(Some("T"), false).is_none(), "unchanged");
	assert!(app.ui.accessibility_update(Some("T"), true).is_some(), "full tree requested");
	// Caret blinking repaints without changing the tree.
	app.ui.update(600.0);
	app.ui.update(1100.0);
	assert!(app.ui.accessibility_update(Some("T"), false).is_none(), "blink is not a change");

	app.ui.set_text(text, "two");
	app.ui.update(1200.0);
	let update = app
		.ui
		.accessibility_update(Some("T"), false)
		.expect("text changed");
	assert_eq!(node(&update, text).value(), Some("two"));
	assert!(app.ui.accessibility_update(Some("T"), false).is_none());
	assert!(
		app.ui
			.accessibility_update(Some("Renamed"), false)
			.is_some(),
		"title changed"
	);
}

#[test]
fn click_runs_the_click_path() {
	let mut app = app();
	let body = app.ui.body();
	let button = el(&mut app, body, Tag::Button, &[]);
	app.ui.append_text(button, "Save");
	for kind in [EventKind::PointerDown, EventKind::PointerUp, EventKind::Click] {
		app.ui
			.on(button, kind, move |app: &mut App, event: &mut Event| {
				app.log.push(format!("{:?} {:?}", event.kind, event.button));
			});
	}
	let update = tree(&mut app);
	assert!(node(&update, button).supports_action(Action::Click));
	assert!(act(&mut app, button, Action::Click, None));
	assert_eq!(app.log, ["PointerDown Primary", "PointerUp Primary", "Click Primary"]);
	assert_eq!(app.ui.focused(), Some(button), "a click focuses like a press");

	let div = el(&mut app, body, Tag::Div, &[]);
	app.ui.append_text(div, "row");
	app.ui
		.on(div, EventKind::Click, |app: &mut App, _: &mut Event| app.log.push("row".into()));
	let update = tree(&mut app);
	assert_eq!(node(&update, div).role(), Role::Group, "clickable generic stays exposed");
	assert!(node(&update, div).supports_action(Action::Click));
	app.log.clear();
	assert!(act(&mut app, div, Action::Click, None));
	assert_eq!(app.log, ["row"]);
	assert!(!act(&mut app, div, Action::SetValue, Some(ActionData::Value("x".into()))));
}

#[test]
fn set_value_edits_through_the_field() {
	let mut app = app();
	let body = app.ui.body();
	let field = el(&mut app, body, Tag::Input, &[]);
	app.ui.set_input_value(field, "old");
	app.ui
		.on(field, EventKind::Input, move |app: &mut App, _: &mut Event| {
			let value = app.ui.input_value(field).to_owned();
			app.log.push(value);
		});
	assert!(act(&mut app, field, Action::SetValue, Some(ActionData::Value("hello world".into()))));
	assert_eq!(app.log, ["hello world"]);

	let update = tree(&mut app);
	let n = node(&update, field);
	assert_eq!(n.value(), Some("hello world"));
	let [run] = n.children() else {
		panic!("one run: {:?}", n.children())
	};
	let run = update
		.nodes
		.iter()
		.find(|(id, _)| id == run)
		.map(|(_, n)| n)
		.unwrap();
	assert_eq!(run.role(), Role::TextRun);
	assert_eq!(run.character_lengths().len(), 11);
	assert_eq!(run.word_starts(), [0, 6]);
	assert_eq!(run.character_positions().map(<[f32]>::len), Some(11));
	let caret = TextPosition { node: n.children()[0], character_index: 11 };
	assert_eq!(n.text_selection(), Some(&TextSelection { anchor: caret, focus: caret }));

	let hello = TextSelection {
		anchor: TextPosition { node: n.children()[0], character_index: 0 },
		focus:  TextPosition { node: n.children()[0], character_index: 5 },
	};
	assert!(act(
		&mut app,
		field,
		Action::SetTextSelection,
		Some(ActionData::SetTextSelection(hello))
	));
	assert!(act(
		&mut app,
		field,
		Action::ReplaceSelectedText,
		Some(ActionData::Value("bye".into()))
	));
	assert_eq!(app.ui.input_value(field), "bye world");
	assert_eq!(app.log, ["hello world", "bye world"]);
	assert_eq!(
		super::field_selection(app.ui.document(), field, 0, 3),
		Some(TextSelection {
			anchor: TextPosition { node: n.children()[0], character_index: 0 },
			focus:  TextPosition { node: n.children()[0], character_index: 3 },
		})
	);
}

#[test]
fn context_menu_sends_a_secondary_press() {
	let mut app = app();
	let body = app.ui.body();
	let list = el(&mut app, body, Tag::Ul, &[]);
	let item = el(&mut app, list, Tag::Li, &[]);
	app.ui.append_text(item, "file.txt");
	app.ui
		.on(list, EventKind::PointerDown, move |app: &mut App, event: &mut Event| {
			if event.button == PointerButton::Secondary {
				app.log.push(format!("menu at {:?}", event.target == item));
			}
		});
	let update = tree(&mut app);
	assert!(node(&update, item).supports_action(Action::ShowContextMenu));
	assert!(act(&mut app, item, Action::ShowContextMenu, None));
	assert_eq!(app.log, ["menu at true"]);
	assert_eq!(app.ui.input.pressed(), None, "no button stays down");
}

#[test]
fn scroll_containers_scroll() {
	let mut app = app();
	let body = app.ui.body();
	let scroller = el(&mut app, body, Tag::Div, &[]);
	app.ui.add_class(scroller, "scroll");
	let tall = el(&mut app, scroller, Tag::Div, &[]);
	app.ui.set_style(tall, "height:400px");
	app.ui.append_text(tall, "content");
	let update = tree(&mut app);
	let n = node(&update, scroller);
	assert_eq!(n.role(), Role::ScrollView);
	assert_eq!(n.scroll_y_max(), Some(360.0));
	assert!(n.clips_children());
	assert!(act(&mut app, scroller, Action::ScrollDown, None));
	assert_eq!(app.ui.node(scroller).scroll[1], 40.0, "a page, at least an item");
	assert!(!act(&mut app, tall, Action::ScrollDown, None), "not a scroll container");
}

#[test]
fn set_size_and_one_based_position_map_to_accesskit() {
	let mut app = app();
	let body = app.ui.body();
	let tree_el = el(&mut app, body, Tag::Div, &[("role", "tree")]);
	let attrs = [("role", "treeitem"), ("aria-setsize", "40"), ("aria-posinset", "1")];
	let first = el(&mut app, tree_el, Tag::Div, &attrs);
	app.ui.append_text(first, "a.rs");
	let attrs = [("role", "treeitem"), ("aria-setsize", "0"), ("aria-posinset", "0")];
	let invalid = el(&mut app, tree_el, Tag::Div, &attrs);
	app.ui.append_text(invalid, "b.rs");
	let update = tree(&mut app);
	assert_eq!(node(&update, first).size_of_set(), Some(40));
	assert_eq!(node(&update, first).position_in_set(), Some(0));
	assert_eq!(node(&update, invalid).size_of_set(), None, "sets have a member");
	assert_eq!(node(&update, invalid).position_in_set(), None, "positions start at 1");
}
