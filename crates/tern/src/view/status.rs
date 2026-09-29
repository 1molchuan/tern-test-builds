//! Show status bar: one persisted status line for every layout
//! ([`Session::status_bar`](crate::session::Session::status_bar)).
//!
//! The terminal-first layouts reuse their `#statusline` (`tabbar`; mono,
//! on the terminal surface, `html.tn-status` shows it). The classic layout
//! uses the kit's window-wide status bar grammar (`footer#statusbar`,
//! `html.has-statusbar` lifting the sidebar and panel): the focused pane's
//! directory and its run state on the left, scrollback and grid size on
//! the right, each segment titled; the directory's git part
//! ([`super::place`]) follows it in both. Both show the same
//! [`Status`](super::tabbar::Status).

use stencil_kit::{DotState, StatusBar, StatusDot};
use stencil_ui::{Component, NodeId, ui};

use super::{
	Tern,
	tabbar::{Status, status},
};
use crate::settings::Layout;

/// The classic status bar's refs.
#[derive(Default)]
pub struct Statusbar {
	/// Directory segment.
	cwd:   NodeId,
	/// Git segment.
	git:   NodeId,
	/// Run state segment.
	run:   NodeId,
	/// Scrollback segment.
	lines: NodeId,
	/// Grid size segment.
	size:  NodeId,
	/// What it last showed.
	shown: Option<Status>,
	/// The focused image block's facts it last showed.
	facts: Option<stencil_editor::ImageFacts>,
}

/// Mounts the classic status bar (hidden until shown).
pub fn mount(app: &mut Tern) {
	let body = app.ui.body();
	let ui = &mut app.ui;
	let bar = StatusBar.mount(ui, body);
	let html = ui.root();
	ui.remove_class(html, "has-statusbar");
	let lead = ui!(ui, bar.lead =>
		<span class="tn-sb" style="display:contents">
			<span class="sb-it" title="Directory"><i:folder/><span ref=path class="v"/></span>
			<span ref=git class="sb-it tn-git sb-git" style="display:none"/>
			<span ref=run class="sb-it" title="Last command"/>
		</span>
	);
	let trail = ui!(ui, bar.trail =>
		<span class="tn-sb" style="display:contents">
			<span ref=lines class="sb-it" title="Scrollback"/>
			<span class="sb-sep"/>
			<span ref=size class="sb-it" title="Columns × rows"/>
		</span>
	);
	app.statusbar = Statusbar {
		cwd:   lead.path,
		git:   lead.git,
		run:   lead.run,
		lines: trail.lines,
		size:  trail.size,
		shown: None,
		facts: None,
	};
}

/// Sets the status classes and fills the classic bar while it shows.
pub fn sync(app: &mut Tern) {
	let on = app.session.status_bar();
	let classic = app.session.settings.layout == Layout::Classic;
	let html = app.ui.root();
	app.ui.toggle_class(html, "tn-status", on);
	app.ui.toggle_class(html, "has-statusbar", on && classic);
	if !(on && classic) {
		app.statusbar.shown = None;
		app.statusbar.facts = None;
		// Terminal-first layouts: `#statusline` (a caret or pointer move
		// lands here, without the tab bar's sync).
		super::tabbar::sync_line(app);
		return;
	}
	// A focused image block shows the image's facts instead.
	if let Some(facts) = focused_image(app) {
		if app.statusbar.facts.as_ref() != Some(&facts) {
			image_facts(app, &facts);
			app.statusbar.facts = Some(facts);
			app.statusbar.shown = None;
		}
		return;
	}
	let next = status(&app.session);
	if app.statusbar.shown.as_ref() == Some(&next) && app.statusbar.facts.is_none() {
		return;
	}
	app.statusbar.facts = None;
	let lines_title = "Scrollback";
	let size_title = "Columns × rows";
	let b = &app.statusbar;
	let (cwd, git, run, lines, size) = (b.cwd, b.git, b.run, b.lines, b.size);
	let ui = &mut app.ui;
	ui.set_text(cwd, &next.cwd);
	super::place::git(ui, git, next.git.as_ref());
	ui.clear_children(run);
	if let Some(line) = &next.running {
		StatusDot::new(DotState::Live).mount(ui, run);
		ui!(ui, run => <span class="v">{line.clone()}</span>);
		ui.set_attr(run, "title", format!("Running {line}"));
	} else if let Some((code, took)) = &next.last {
		let word = if *code == 0 { "finished" } else { "failed" };
		if *code == 0 {
			StatusDot::new(DotState::Done).mount(ui, run);
		} else {
			ui!(ui, run => <span class="tn-alert failed"/>);
		}
		ui.append_text(run, word);
		ui!(ui, run => <span class="v t">{took.clone()}</span>);
		ui.set_attr(run, "title", format!("Last command {word} with {code} in {took}"));
	} else {
		ui.append_text(run, "No commands yet");
		ui.set_attr(run, "title", "Last command");
	}
	ui.set_attr(lines, "title", lines_title);
	ui.set_attr(size, "title", size_title);
	ui.clear_children(lines);
	ui!(ui, lines => <span class="v">{next.lines.to_string()}</span>);
	ui.append_text(lines, if next.lines == 1 { "line" } else { "lines" });
	ui.clear_children(size);
	if next.size.0 > 0 {
		ui!(ui, size => <span class="v">{format!("{}×{}", next.size.0, next.size.1)}</span>);
	}
	app.statusbar.shown = Some(next);
}

/// The focused block's image facts while it shows an image (both status
/// lines show them in place of the terminal's).
pub fn focused_image(app: &Tern) -> Option<stencil_editor::ImageFacts> {
	app.session
		.focus_id()
		.and_then(|id| app.stage.file(id))
		.and_then(stencil_editor::FileView::image_facts)
}

/// Fills the classic bar with a focused image's facts: the pixel under the
/// pointer (or the frame) on the left; format, file size, dimensions and
/// zoom on the right.
fn image_facts(app: &mut Tern, facts: &stencil_editor::ImageFacts) {
	let b = &app.statusbar;
	let (run, lines, size) = (b.run, b.lines, b.size);
	let ui = &mut app.ui;
	ui.clear_children(run);
	if let Some(readout) = facts.readout() {
		ui!(ui, run => <span class="v">{readout}</span>);
		ui.set_attr(run, "title", "Pixel under the pointer  ⇧⌘C copies its colour");
	} else if let Some((at, of)) = facts.frame {
		ui!(ui, run => <span class="v">{format!("{at} / {of}")}</span>);
		ui.set_attr(run, "title", "Frame");
	} else {
		ui.set_attr(run, "title", "");
	}
	ui.clear_children(lines);
	ui!(ui, lines => <span class="v">{facts.kind()}</span>);
	ui.append_text(lines, &stencil_editor::human_size(facts.bytes));
	ui.set_attr(lines, "title", "Format and file size");
	ui.clear_children(size);
	ui!(ui, size => <span class="v">{format!("{} × {}", facts.width, facts.height)}</span>);
	ui.append_text(size, &format!("{:.0}%", facts.zoom));
	ui.set_attr(size, "title", "Size in pixels and zoom");
}
