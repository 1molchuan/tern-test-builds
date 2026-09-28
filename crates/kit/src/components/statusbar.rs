//! The window-wide status bar (`footer#statusbar`, `styles/statusbar.css`):
//! a quiet 26px strip on the page colour that takes the panel's bottom
//! gutter and carries many small live facts as `.sb-it` segments.

use stencil_ui::{Component, Handle, NodeId, Tag, Ui};

/// `<footer id="statusbar" aria-label="Status"><div class="sb-grp"></div>
/// <span class="sb-sp"></span><div class="sb-grp"></div></footer>`.
///
/// Mounting marks the root `html.has-statusbar`, which lifts `#sidebar` and
/// `#panel` off the bar. Segments are `.sb-it` buttons (actions) or spans
/// (facts), each with a `title`: an optional 12px `.ico`, numbers in `.v`
/// (mono, tabular; `.v.t` dims one), words as plain text, `.sdot` status
/// dots, `.ws-av` marks and `.pip` counts; `.sb-sep` is a hairline divider.
#[derive(Clone, Copy, Debug, Default)]
pub struct StatusBar;

/// A mounted [`StatusBar`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusBarHandle {
	/// The `footer#statusbar`.
	pub root:  NodeId,
	/// The leading `.sb-grp`: segments from the left edge.
	pub lead:  NodeId,
	/// The trailing `.sb-grp`: segments against the right edge.
	pub trail: NodeId,
}

impl Handle for StatusBarHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: 'static> Component<A> for StatusBar {
	type Handle = StatusBarHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> StatusBarHandle {
		let root = ui.create(Tag::Footer);
		ui.set_attr(root, "id", "statusbar");
		ui.set_attr(root, "aria-label", "Status");
		let group = |ui: &mut Ui<A>| {
			let g = ui.create(Tag::Div);
			ui.add_class(g, "sb-grp");
			ui.append(root, g);
			g
		};
		let lead = group(ui);
		let spacer = ui.create(Tag::Span);
		ui.add_class(spacer, "sb-sp");
		ui.append(root, spacer);
		let trail = group(ui);
		ui.append(parent, root);
		let html = ui.root();
		ui.add_class(html, "has-statusbar");
		StatusBarHandle { root, lead, trail }
	}
}
