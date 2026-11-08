//! Keyboard navigation for host-owned menu bars.

use stencil_ui::{EventKind, HasUi, Key, NodeId, Ui};

/// A menu bar whose titles and popovers are supplied by its host.
pub struct MenuBar;

impl MenuBar {
	/// Marks a host-created title as a menu button and a member of this bar.
	pub fn title<A: 'static>(ui: &mut Ui<A>, title: NodeId, first: bool) {
		ui.set_attr(title, "role", "menuitem");
		ui.set_attr(title, "aria-haspopup", "menu");
		ui.set_attr(title, "tabindex", if first { "0" } else { "-1" });
		ui.set_attr(title, "data-menubar-title", "true");
	}

	/// Attaches roving horizontal navigation and calls `open` on activation.
	///
	/// The host marks the bar `.open` while a popup is shown; arrow navigation
	/// then switches the open popup. The host owns popup and pointer
	/// interaction.
	pub fn attach<A: HasUi>(ui: &mut Ui<A>, root: NodeId, open: impl Fn(&mut A, NodeId) + 'static) {
		ui.set_attr(root, "role", "menubar");
		ui.on(root, EventKind::KeyDown, move |app: &mut A, ev| {
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			let ui = app.ui();
			let mut stack: Vec<_> = ui.children(root).iter().rev().copied().collect();
			let mut titles = Vec::new();
			while let Some(node) = stack.pop() {
				if ui.attr(node, "data-menubar-title").is_some() {
					titles.push(node);
				} else {
					stack.extend(ui.children(node).iter().rev().copied());
				}
			}
			let Some(index) = titles.iter().position(|&n| n == ev.target) else {
				return;
			};
			match ev.key {
				Some(Key::Left | Key::Right) => {
					let next = if ev.key == Some(Key::Right) {
						(index + 1) % titles.len()
					} else {
						(index + titles.len() - 1) % titles.len()
					};
					for (i, &title) in titles.iter().enumerate() {
						ui.set_attr(title, "tabindex", if i == next { "0" } else { "-1" });
					}
					ui.focus(titles[next]);
					if ui.has_class(root, "open") {
						open(app, titles[next]);
					}
				},
				Some(Key::Down | Key::Enter) => open(app, titles[index]),
				_ => return,
			}
			ev.prevent();
			ev.stop();
		});
	}
}
