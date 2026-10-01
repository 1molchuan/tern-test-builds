//! The web panel: a remote's web page (or any address) in a
//! [`BrowserView`] over the graph column, from the sidebar's remote menu
//! ("Open on the web"). The view keeps its own page; the toolbar's open
//! button (and its close button) are Kraken's, and the page hides while
//! the palette, a dialog, a menu or the bell list covers the window (a web
//! view draws above everything the document draws).

use stencil_kit::browser::{BrowserHost, BrowserMut, BrowserView, Page};
use stencil_ui::ui;

use super::Kraken;

/// The web panel's view id (it has one view).
const VIEW: u64 = 0;

/// The mounted web panel.
#[derive(Default)]
pub struct WebPanel {
	/// The browser view (mounted with the shell).
	view:     Option<BrowserView>,
	/// The panel shows.
	pub open: bool,
}

impl BrowserHost for Kraken {
	fn browser(&mut self, _id: u64) -> Option<BrowserMut<'_, Self>> {
		let view = self.web.view.as_mut()?;
		Some(BrowserMut { ui: &mut self.ui, view })
	}

	/// Through the window's system integration (a failure becomes a note).
	fn open_outside(&mut self, _id: u64, url: &str) {
		self.system.open_url(url);
	}
}

/// Mounts the panel's browser view, blank, with a close button at the end
/// of its toolbar.
pub fn mount(app: &mut Kraken) {
	let region = app.regions.web;
	let view = BrowserView::mount(&mut app.ui, region, VIEW, Page::default());
	let ui = &mut app.ui;
	ui!(ui, view.toolbar() =>
		<button class="icon-btn kit-web-btn" title="Close" aria-label="Close"
			on:click={|app: &mut Kraken, _| close(app)}><i:x/></button>
	);
	app.web.view = Some(view);
}

/// Opens the panel on `url`.
pub fn open(app: &mut Kraken, url: &str) {
	app.web.open = true;
	if let Some(mut view) = app.browser(VIEW) {
		view.navigate(url);
	}
	app.render();
}

/// Opens the panel on remote `name`'s web page (nothing without one).
pub fn open_remote(app: &mut Kraken, name: &str) {
	let page = app.session.repo().and_then(|r| {
		r.snap
			.remotes
			.iter()
			.find(|x| x.name == name)
			.and_then(|x| remote_page(&x.url))
	});
	if let Some(page) = page {
		open(app, &page);
	}
}

/// Closes the panel (the page stays loaded for the next open).
fn close(app: &mut Kraken) {
	app.web.open = false;
	app.render();
}

/// Hides the page while an overlay covers the window; runs before the
/// window syncs its web views.
pub fn sync(app: &mut Kraken) {
	let covered = super::palette::is_open(app)
		|| super::dialog::is_open(app)
		|| super::menus::is_open(app)
		|| super::notes::open_root(app).is_some();
	if let Some(page) = app.web.view.as_ref().map(BrowserView::page) {
		app.ui.set_web_hidden(page, covered);
	}
}

/// The web page of a git remote at `url`: `https://host/path` (`http://`
/// kept) without `.git`, for `http(s)://`, `ssh://`, `git://` and scp-like
/// (`git@host:path`) remotes; `None` for local paths and other schemes.
pub fn remote_page(url: &str) -> Option<String> {
	let url = url.trim();
	let (scheme, host, path) = match url.split_once("://") {
		Some((scheme @ ("https" | "http"), rest)) => {
			let (authority, path) = rest.split_once('/')?;
			let host = authority
				.rsplit_once('@')
				.map_or(authority, |(_, host)| host);
			(scheme, host, path)
		},
		Some(("ssh" | "git" | "git+ssh" | "ssh+git", rest)) => {
			let (authority, path) = rest.split_once('/')?;
			let host = authority
				.rsplit_once('@')
				.map_or(authority, |(_, host)| host);
			// The SSH port is no web server's.
			("https", host.split(':').next()?, path)
		},
		Some(_) => return None,
		None => {
			let (authority, path) = url.split_once(':')?;
			let remote = (authority.contains('.') || authority.contains('@'))
				&& !authority.contains(['/', '\\']);
			if !remote {
				return None;
			}
			(
				"https",
				authority
					.rsplit_once('@')
					.map_or(authority, |(_, host)| host),
				path,
			)
		},
	};
	let path = path.trim_matches('/');
	let path = path.strip_suffix(".git").unwrap_or(path);
	(!host.is_empty() && !path.is_empty()).then(|| format!("{scheme}://{host}/{path}"))
}

#[cfg(test)]
mod tests {
	use super::remote_page;

	#[test]
	fn remotes_map_to_their_web_pages() {
		let page = remote_page;
		assert_eq!(
			page("git@github.com:can1357/stencil.git").as_deref(),
			Some("https://github.com/can1357/stencil")
		);
		assert_eq!(
			page("https://github.com/can1357/stencil.git").as_deref(),
			Some("https://github.com/can1357/stencil")
		);
		assert_eq!(
			page("ssh://git@gitlab.example.com:2222/team/app.git").as_deref(),
			Some("https://gitlab.example.com/team/app")
		);
		assert_eq!(
			page("http://localhost:3000/me/repo").as_deref(),
			Some("http://localhost:3000/me/repo")
		);
		assert_eq!(page("/srv/git/repo.git"), None);
		assert_eq!(page("../other"), None);
		assert_eq!(page("C:\\repos\\x"), None);
		assert_eq!(page("file:///srv/repo"), None);
	}
}
