/// A `#fragment` finds its heading as GitHub anchors it: repeats
/// numbered per view, an emoji's dash kept, `user-content-` and case
/// ignored, and only under the root asked.
#[test]
fn fragments_find_their_headings_as_github_anchors_them() {
	use stencil_ui::{Tag, Ui};
	let mut ui = Ui::<()>::new();
	let body = ui.body();
	let view = |ui: &mut Ui<()>, parent, anchors: &[&str]| {
		let md = ui.create(Tag::Div);
		ui.add_class(md, "md");
		ui.append(parent, md);
		anchors
			.iter()
			.map(|anchor| {
				let h = ui.create(Tag::H2);
				ui.set_attr(h, "data-anchor", (*anchor).to_owned());
				ui.append(md, h);
				h
			})
			.collect::<Vec<_>>()
	};
	let pane = ui.create(Tag::Div);
	ui.append(body, pane);
	let other = ui.create(Tag::Div);
	ui.append(body, other);
	let elsewhere = view(&mut ui, other, &["setup"]);
	let first = view(&mut ui, pane, &["notes", "-rocket-launch", "notes"]);
	let second = view(&mut ui, pane, &["notes", "setup"]);
	let find = |fragment| super::heading_in(&ui, pane, fragment);
	assert_eq!(find("#notes"), Some(first[0]));
	assert_eq!(find("#notes-1"), Some(first[2]));
	assert_eq!(find("#user-content-Rocket-Launch"), None, "the emoji's dash is kept");
	assert_eq!(find("#-rocket-launch"), Some(first[1]));
	assert_eq!(find("#user-content-setup"), Some(second[1]));
	assert_ne!(find("#setup"), Some(elsewhere[0]), "another pane's heading");
	assert_eq!(find("#missing"), None);
}

#[test]
fn plugin_scheme_links_are_never_handed_to_the_system() {
	assert!(super::plugin_scheme("tern-x://hello"));
	assert!(super::plugin_scheme("TERN-Example:thing"));
	assert!(!super::plugin_scheme("tern://open"));
	assert!(!super::plugin_scheme("https://tern-x.dev"));
	assert!(!super::plugin_scheme("mailto:tern-x@example.com"));
	assert!(!super::plugin_scheme("file:///tmp/tern-x"));
}

/// Every sheet Tern adds parses without errors, and parses the same with
/// its declarations deferred to their rule's first match, as
/// `Document::add_compiled` registers it.
#[test]
fn stylesheets_parse() {
	use stencil_ui::css::{StyleRule, parse_stylesheet, parse_stylesheet_deferred};

	<super::Tern as stencil_window::App>::register_plugins();
	<stencil_kit::Kit as stencil_ui::Plugin>::register();
	let packs = [&stencil_theme_geist::GEIST, &stencil_shell::PRODUCT];
	let sheets = packs
		.iter()
		.flat_map(|pack| pack.tokens)
		.chain([&stencil_kit::sheets::BASE])
		.chain(packs.iter().flat_map(|pack| pack.skins))
		.chain(stencil_kit::SHEETS)
		.chain(stencil_markdown_view::SHEETS)
		.chain([&stencil_termview::SHEET])
		.chain(stencil_surface::SHEETS)
		.chain(super::SHEETS)
		.chain(stencil_editor::SHEETS);
	for sheet in sheets {
		let name = sheet.name;
		let (eager, errors) = parse_stylesheet(sheet.css, name);
		assert!(errors.is_empty(), "{name}: {errors:?}");
		let (deferred, errors) = parse_stylesheet_deferred(sheet.css, name);
		assert!(errors.is_empty(), "{name}: {errors:?}");
		assert_eq!(eager.rules.len(), deferred.rules.len(), "{name}");
		for (eager, rule) in eager.rules.iter().zip(deferred.rules) {
			let (declarations, errors) = rule.declarations.parse(sheet.css, name);
			assert!(errors.is_empty(), "{name}: {errors:?}");
			let StyleRule { selectors, media, layer, line, column, .. } = rule;
			let rule = StyleRule { selectors, declarations, media, layer, line, column };
			assert_eq!(eager, &rule, "{name}");
		}
		assert_eq!(eager.keyframes, deferred.keyframes, "{name}");
	}
}

/// Shared class names must not leak styles between unrelated components.
#[test]
fn component_styles_stay_in_their_components() {
	use stencil_ui::{
		Tag, Ui,
		css::{Keyword, Property},
	};

	<super::Tern as stencil_window::App>::register_plugins();
	<stencil_kit::Kit as stencil_ui::Plugin>::register();
	let mut ui = Ui::<()>::new();
	let packs = [&stencil_theme_geist::GEIST, &stencil_shell::PRODUCT];
	stencil_kit::install(&mut ui, &packs);
	stencil_kit::add_sheets(&mut ui, stencil_markdown_view::SHEETS);
	stencil_kit::add_sheets(&mut ui, &[stencil_termview::SHEET]);
	stencil_kit::add_sheets(&mut ui, stencil_surface::SHEETS);
	stencil_kit::add_sheets(&mut ui, super::SHEETS);
	stencil_kit::add_sheets(&mut ui, stencil_editor::SHEETS);
	let root = ui.root();
	ui.style(root).var("--tn-zoom", 1.25);

	let el = |ui: &mut Ui<()>, parent, classes: &str| {
		let el = ui.create(Tag::Div);
		for class in classes.split_whitespace() {
			ui.add_class(el, class);
		}
		ui.append(parent, el);
		el
	};
	let body = ui.body();
	let tn_sql = el(&mut ui, body, "tn-sql");
	let sqlite_bar = el(&mut ui, tn_sql, "sq-bar");
	let region = el(&mut ui, body, "sf-region sf-layer");
	ui.style(region).set(Property::Zoom, 1.25);
	let picker = el(&mut ui, region, "sf sf-picker sq-bar");
	let picker_icon = el(&mut ui, picker, "pk-ic");
	let card = el(&mut ui, body, "pk-c");
	let card_icon = el(&mut ui, card, "pk-ic");
	let avatar = el(&mut ui, region, "sf-avatar logo");
	let plain_avatar = el(&mut ui, region, "sf-avatar");
	let peek = el(&mut ui, body, "tp zoom");
	let guide = el(&mut ui, body, "tn-pip-g tl");
	let head = el(&mut ui, body, "tn-head");
	let head_status = el(&mut ui, head, "tn-st");
	let palette_status = el(&mut ui, body, "tn-st tn-pl-st");
	ui.set_attr(palette_status, "data-st", "working");
	ui.update(0.0);

	assert_eq!(
		ui.node(sqlite_bar).style().computed.zoom(),
		1.25,
		"the block's own toolbar follows the font"
	);
	assert_eq!(
		ui.node(picker).style().computed.zoom(),
		1.25,
		"the picker is zoomed by its region alone"
	);
	assert_eq!(
		ui.node(picker).style().computed.font_size(),
		16.25,
		"SQLite's toolbar font does not override the picker"
	);
	assert_eq!(
		ui.node(picker_icon).style().computed.font_size(),
		16.25,
		"the picker icon keeps its own font"
	);
	assert_eq!(
		ui.node(card_icon).style().computed.font_size(),
		20.0,
		"parked cards keep their icon size"
	);
	assert!(
		ui.node(card_icon)
			.style()
			.computed
			.is(Property::Width, Keyword::Auto),
		"picker icon sizing does not reach parked cards"
	);
	assert!(
		ui.node(peek)
			.style()
			.computed
			.is(Property::Height, Keyword::Auto),
		"the diagram zoom control does not set the peek's height"
	);
	assert_eq!(
		ui.node(avatar)
			.style()
			.computed
			.get(Property::BorderTopLeftRadius),
		ui.node(plain_avatar)
			.style()
			.computed
			.get(Property::BorderTopLeftRadius),
		"the home button does not round provider avatars"
	);
	assert_eq!(
		ui.node(guide)
			.style()
			.computed
			.color(Property::BackgroundColor)
			.a(),
		0.0,
		"PiP guides do not take a traffic light's fill"
	);
	assert!(
		ui.node(head_status)
			.style()
			.computed
			.is(Property::Display, Keyword::None),
		"empty pane-header statuses stay hidden"
	);
	assert!(
		ui.node(palette_status)
			.style()
			.computed
			.is(Property::Display, Keyword::InlineFlex),
		"palette status chips are not hidden by the pane header"
	);
}
