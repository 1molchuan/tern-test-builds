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
