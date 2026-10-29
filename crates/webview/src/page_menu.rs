//! [`PageMenu`]: the context menu a web page asks for on Linux
//! ([`WebViewEvent::ContextMenu`](stencil_platform::WebViewEvent::ContextMenu)),
//! where neither engine shows one: the window draws it like its document's
//! own ([`Extension::menu`](stencil_window::Extension::menu)), with the rows
//! WebKit's would have for
//! what is under the pointer (a link, an image, a text field, a selection,
//! else the page's history), and carries the chosen row out on the page
//! ([`PageAction`]).

use stencil_platform::{
	Action, EditCommand, Menu, Role, WebContextMenu, WebNav, WebViewId, menu::Command,
};

/// Open Link.
const OPEN_LINK: &str = "page.open-link";
/// Open Link in New Window.
const OPEN_LINK_WINDOW: &str = "page.open-link-window";
/// Copy Link.
const COPY_LINK: &str = "page.copy-link";
/// Open Image in New Window.
const OPEN_IMAGE_WINDOW: &str = "page.open-image-window";
/// Copy Image Address.
const COPY_IMAGE: &str = "page.copy-image";
/// Back.
const BACK: &str = "page.back";
/// Forward.
const FORWARD: &str = "page.forward";
/// Reload.
const RELOAD: &str = "page.reload";
/// Inspect Element.
const INSPECT: &str = "page.inspect";

/// A page's context menu: the view that asked and what is under the
/// pointer.
#[derive(Debug)]
pub struct PageMenu {
	/// The page's web view.
	pub view: WebViewId,
	/// What it asked for the menu about.
	pub what: WebContextMenu,
}

/// What a chosen row of a [`PageMenu`] does to its page.
#[derive(Debug, PartialEq, Eq)]
pub enum PageAction {
	/// An Edit command, as its key would.
	Edit(EditCommand),
	/// Back, Forward or Reload.
	Go(WebNav),
	/// Load this address in the page.
	Load(String),
	/// Open this address as the page's new window would.
	NewWindow(String),
	/// Put this address on the clipboard.
	Copy(String),
	/// Open the page's Web Inspector.
	Inspect,
}

impl PageMenu {
	/// The rows: the link's and the image's, then the field's editing (or
	/// Copy for a selection), else the history's; Inspect Element last.
	pub fn menu(&self) -> Menu {
		let what = &self.what;
		let mut menu = Menu::new();
		if what.link.is_some() {
			menu = menu
				.item(Action::new(OPEN_LINK, "Open Link"))
				.item(Action::new(OPEN_LINK_WINDOW, "Open Link in New Window"))
				.item(Action::new(COPY_LINK, "Copy Link"))
				.separator();
		}
		if what.image.is_some() {
			menu = menu
				.item(Action::new(OPEN_IMAGE_WINDOW, "Open Image in New Window"))
				.item(Action::new(COPY_IMAGE, "Copy Image Address"))
				.separator();
		}
		if what.editable {
			menu = menu.role(Role::Undo).role(Role::Redo).separator();
			if what.selection {
				menu = menu.role(Role::Cut).role(Role::Copy);
			}
			menu = menu
				.role(Role::Paste)
				.separator()
				.role(Role::SelectAll)
				.separator();
		} else if what.selection {
			menu = menu.role(Role::Copy).separator();
		} else if what.link.is_none() && what.image.is_none() {
			menu = menu
				.item(Action::new(BACK, "Back").enabled(what.back))
				.item(Action::new(FORWARD, "Forward").enabled(what.forward))
				.item(Action::new(RELOAD, "Reload"))
				.separator();
		}
		menu.item(Action::new(INSPECT, "Inspect Element"))
	}

	/// What row `chosen` of [`Self::menu`] does.
	pub fn action(&self, chosen: &Command) -> Option<PageAction> {
		let what = &self.what;
		let id = match chosen {
			Command::Role(role) => {
				let edit = match role {
					Role::Undo => EditCommand::Undo,
					Role::Redo => EditCommand::Redo,
					Role::Cut => EditCommand::Cut,
					Role::Copy => EditCommand::Copy,
					Role::Paste => EditCommand::Paste,
					Role::SelectAll => EditCommand::SelectAll,
					_ => return None,
				};
				return Some(PageAction::Edit(edit));
			},
			Command::Id(id) => id.as_str(),
		};
		let link = || what.link.clone();
		let image = || what.image.clone();
		match id {
			OPEN_LINK => link().map(PageAction::Load),
			OPEN_LINK_WINDOW => link().map(PageAction::NewWindow),
			COPY_LINK => link().map(PageAction::Copy),
			OPEN_IMAGE_WINDOW => image().map(PageAction::NewWindow),
			COPY_IMAGE => image().map(PageAction::Copy),
			BACK => Some(PageAction::Go(WebNav::Back)),
			FORWARD => Some(PageAction::Go(WebNav::Forward)),
			RELOAD => Some(PageAction::Go(WebNav::Reload)),
			INSPECT => Some(PageAction::Inspect),
			_ => None,
		}
	}
}

#[cfg(test)]
mod tests {
	use stencil_platform::MenuItem;

	use super::*;

	/// The menu's rows as labels (roles by name), separators as `-`.
	fn rows(what: WebContextMenu) -> Vec<String> {
		let menu = PageMenu { view: WebViewId(1), what }.menu();
		menu
			.items
			.iter()
			.map(|item| match item {
				MenuItem::Action(action) => action.label.clone(),
				MenuItem::Role(role) => format!("{:?}", role.role),
				MenuItem::Separator => String::from("-"),
				other => format!("{other:?}"),
			})
			.collect()
	}

	#[test]
	fn a_page_offers_its_history_and_the_inspector() {
		assert_eq!(rows(WebContextMenu::default()), [
			"Back",
			"Forward",
			"Reload",
			"-",
			"Inspect Element"
		]);
	}

	#[test]
	fn a_text_field_offers_editing_with_cut_and_copy_only_for_a_selection() {
		let field = WebContextMenu { editable: true, ..WebContextMenu::default() };
		assert_eq!(rows(field.clone()), [
			"Undo",
			"Redo",
			"-",
			"Paste",
			"-",
			"SelectAll",
			"-",
			"Inspect Element"
		]);
		let selected = WebContextMenu { selection: true, ..field };
		assert!(rows(selected).iter().any(|row| row == "Cut"));
	}

	#[test]
	fn a_link_opens_copies_and_opens_beside() {
		let url = String::from("https://example.com/");
		let menu = PageMenu {
			view: WebViewId(1),
			what: WebContextMenu { link: Some(url.clone()), ..WebContextMenu::default() },
		};
		let id = |id: &str| Command::Id(String::from(id));
		assert_eq!(menu.action(&id(OPEN_LINK)), Some(PageAction::Load(url.clone())));
		assert_eq!(menu.action(&id(OPEN_LINK_WINDOW)), Some(PageAction::NewWindow(url.clone())));
		assert_eq!(menu.action(&id(COPY_LINK)), Some(PageAction::Copy(url)));
		assert_eq!(menu.action(&id(COPY_IMAGE)), None, "no image there");
		assert_eq!(
			menu.action(&Command::Role(Role::Paste)),
			Some(PageAction::Edit(EditCommand::Paste))
		);
	}
}
