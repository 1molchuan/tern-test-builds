//! Surface select: wire props and events for the kit's controlled select.

use std::{cell::RefCell, rc::Rc};

use serde_json::{Value, json};
use stencil_kit::{
	ControlledSelect, ControlledSelectIntent, ControlledSelectOption, ControlledSelectState,
	SelectViewIcon,
};
use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_ui::{HasUi, NodeId, Ui};

use crate::{
	icons,
	kinds::{button, chips, editor},
	props::Props,
	view::{Cx, FitWhen, Mounted, Pass},
};

struct SelectMount<A: 'static> {
	select: ControlledSelect<A>,
	icons:  Rc<RefCell<Vec<Option<Icon>>>>,
}

/// Builds or updates a surface select.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if pass.first {
		let icons = Rc::new(RefCell::new(Vec::<Option<Icon>>::new()));
		let glyphs = Rc::clone(&icons);
		let enabled = Rc::clone(cx.rc);
		let events = Rc::clone(cx.rc);
		let id = node.id().to_owned();
		let select = ControlledSelect::mount(
			cx.ui,
			m.el,
			move |ui: &mut Ui<A>, parent: NodeId, slot| {
				let icon = match slot {
					SelectViewIcon::Search => Some(Icon::Search),
					SelectViewIcon::Check => Some(Icon::Check),
					SelectViewIcon::Chevron => Some(Icon::Chev),
					SelectViewIcon::Option(i) => glyphs.borrow().get(i).copied().flatten(),
				};
				icon.map(|icon| chips::append_icon(ui, parent, icon))
			},
			stencil_kit::controlled_select_marked,
			move || enabled.try_borrow().is_ok_and(|state| state.host.listens),
			move |_: &mut A, intent| {
				let Ok(mut state) = events.try_borrow_mut() else {
					return;
				};
				match intent {
					ControlledSelectIntent::Change(value) => {
						state.event(json!({"ev": "change", "id": id, "value": value}));
					},
					ControlledSelectIntent::Toggle(open) => {
						state.event(json!({"ev": "toggle", "id": id, "open": open}));
						if open {
							state.refit.push(id.clone());
						}
					},
				}
				state.dirty = true;
			},
		);
		m.state = Some(Box::new(SelectMount { select, icons }));
		m.fit = Some(FitWhen::default());
	}
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let Some(mount) = m.get::<SelectMount<A>>() else {
		return;
	};
	let mut options = Vec::new();
	let mut icons = Vec::new();
	for value in p.arr("options") {
		match value {
			Value::String(value) => {
				options.push(ControlledSelectOption {
					value: value.clone(),
					label: value.clone(),
					..Default::default()
				});
				icons.push(None);
			},
			Value::Object(object) => {
				let opt = Props(object);
				let Some(value) = opt.str("value") else {
					continue;
				};
				let text = |key: &str| opt.str(key).filter(|s| !s.is_empty()).map(str::to_owned);
				options.push(ControlledSelectOption {
					value:    value.to_owned(),
					label:    text("label").unwrap_or_else(|| value.to_owned()),
					detail:   text("detail"),
					group:    text("group"),
					disabled: opt.flag("disabled"),
				});
				icons.push(opt.str("icon").and_then(icons::named));
			},
			_ => {},
		}
	}
	*mount.icons.borrow_mut() = icons;
	let label = p.str("label").unwrap_or_default();
	let query = p.str("query").unwrap_or_default();
	mount.select.update(cx.ui, ControlledSelectState {
		options,
		value: p.str("value").map(str::to_owned),
		active: p.str("active").map(str::to_owned),
		quiet: p.str("variant") == Some("quiet"),
		small: p.str("size") == Some("sm"),
		search: p.flag("search"),
		open: p.flag("open"),
		label: label.to_owned(),
		name: p
			.str("aria")
			.or_else(|| (!label.is_empty()).then_some(label))
			.map(str::to_owned),
		placeholder: p.str("placeholder").unwrap_or_default().to_owned(),
		disabled: button::disabled(p).map(str::to_owned),
		query: query.to_owned(),
		cursor: p
			.count("cursor")
			.map_or(query.len(), |c| editor::utf16_to_byte(query, c)),
		total: p.count("total"),
		empty: p.str("empty").unwrap_or_default().to_owned(),
	});
}

/// Fits the kit menu in the surface layer.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	if let Some(mount) = m.get::<SelectMount<A>>() {
		mount.select.fit(cx.ui, cx.st.regions[2], cx.st.zoom);
	}
}
