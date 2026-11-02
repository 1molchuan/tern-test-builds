//! Kit markdown's model fences as [`stencil_model::Models`] registers them:
//! streamed, decided, shown as code, sized by the lazy layout and taking
//! the wheel.

use std::fmt::Write as _;

use stencil_markdown_view::MarkdownView;
use stencil_ui::{Component, HasUi, InputEvent, Modifiers, NodeId, Ui};

/// Minimal app hosting the view.
struct App {
	/// The UI under test.
	ui: Ui<Self>,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

/// An app with the design system and model fences, in an 800×600 viewport.
fn app() -> App {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	<stencil_model::Models as stencil_ui::Plugin>::register();
	<stencil_model::Models as stencil_ui::Plugin>::install(&mut app.ui);
	app.ui.set_viewport(800.0, 600.0, 1.0);
	app
}

/// Elements under `id` (depth first) with `class`.
fn with_class(ui: &Ui<App>, id: NodeId, class: &str) -> Vec<NodeId> {
	let mut out = Vec::new();
	if ui.has_class(id, class) {
		out.push(id);
	}
	for &c in ui.children(id) {
		out.extend(with_class(ui, c, class));
	}
	out
}

/// An attribute's text.
fn attr(ui: &Ui<App>, id: NodeId, name: &str) -> Option<String> {
	ui.attr(id, name)
		.and_then(|v| v.text())
		.map(|v| v.into_owned())
}

/// [`app`] with a scroller `height` px tall to mount a view in.
fn scrolled_app(height: u32) -> (App, NodeId) {
	let mut app = app();
	let errors = app
		.ui
		.add_sheet("scroller.css", &format!(".scroller{{height:{height}px;overflow:auto}}"));
	assert!(errors.is_empty(), "{errors:?}");
	let scroller = app.ui.create(stencil_ui::Tag::Div);
	app.ui.add_class(scroller, "scroller");
	let body = app.ui.body();
	app.ui.append(body, scroller);
	(app, scroller)
}

/// Whether code line `line` (an inline span in a `span.md-lines` group) is
/// laid out: its group is not skipped, so it holds inline layout.
fn laid_out(ui: &Ui<App>, line: NodeId) -> bool {
	ui.parent(line)
		.is_some_and(|group| ui.node(group).layout().inline.is_some())
}

#[test]
fn model_fences_draw_as_they_stream_and_show_an_empty_finish_as_code() {
	let mut app = app();
	let body = app.ui.body();
	let stage = |ui: &Ui<App>, root: NodeId| {
		let [fig] = with_class(ui, root, "m3d")[..] else {
			panic!("one model figure")
		};
		assert_eq!(ui.node(fig).tag(), Some(stencil_ui::Tag::Figure));
		let [body] = with_class(ui, fig, "m3d-body")[..] else {
			panic!("one model body")
		};
		assert_eq!(attr(ui, body, "role").as_deref(), Some("img"));
		let [stage] = with_class(ui, body, "m3d-stage")[..] else {
			panic!("one stage")
		};
		stage
	};
	let head = |ui: &Ui<App>, root: NodeId| ui.text_content(with_class(ui, root, "mfig-head")[0]);
	let facts = |ui: &Ui<App>, root: NodeId| ui.text_content(with_class(ui, root, "m3d-facts")[0]);
	// Worker results show once the app's callbacks run, as a capture does.
	let settle = |app: &mut App| {
		while stencil_model::settle_models() {
			app.ui.update(0.0);
			stencil_ui::run_callbacks(app);
		}
		app.ui.update(0.0);
	};

	let open = "Look:\n\n```obj\nv 0 0 0\nv 1 0";
	let view = MarkdownView::default().source(open).streaming(true);
	let mut handle = Component::mount(view, &mut app.ui, body);
	settle(&mut app);
	let size = app.ui.box_size(stage(&app.ui, handle.root));
	let figure = app.ui.box_size(with_class(&app.ui, handle.root, "m3d")[0]);
	assert!(
		size.w == figure.w && size.h == 320.0,
		"the figure's width, a fixed height: {size:?} in {figure:?}"
	);
	assert_eq!(head(&app.ui, handle.root), "obj", "nothing has arrived");
	let [reset] = with_class(&app.ui, handle.root, "m3d-reset")[..] else {
		panic!("a reset button")
	};
	assert_eq!(attr(&app.ui, reset, "aria-label").as_deref(), Some("Reset view"));

	// Two whole faces arrived; the third is still being written.
	let partial = format!("{open} 0\nv 0 1 0\nv 1 1 0\nf 1 2 3\nf 2 4 3\nf 1 2");
	handle.set_source(&mut app.ui, &partial);
	settle(&mut app);
	assert_eq!(app.ui.box_size(stage(&app.ui, handle.root)), size, "the box holds still");
	assert_eq!(facts(&app.ui, handle.root), "2 triangles");

	handle.set_streaming(false);
	handle.set_source(&mut app.ui, &format!("{partial} 4\n```"));
	app.ui.update(0.0);
	assert_eq!(app.ui.box_size(stage(&app.ui, handle.root)), size, "finished, same box");
	assert_eq!(facts(&app.ui, handle.root), "3 triangles", "decided when it finished");

	// A point cloud counts its points; the language shows lowercased.
	let cloud = "~~~PLY\nply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float \
	             y\nproperty float z\nend_header\n0 0 0\n1 0 0\n0 1 0\n~~~";
	handle.set_source(&mut app.ui, cloud);
	app.ui.update(0.0);
	stage(&app.ui, handle.root);
	assert_eq!(head(&app.ui, handle.root), "ply3 points");

	// A finished fence without geometry shows as its code.
	handle.set_source(&mut app.ui, "```obj\nv 0 0 0\n```");
	app.ui.update(0.0);
	assert!(with_class(&app.ui, handle.root, "m3d").is_empty());
	let [code] = with_class(&app.ui, handle.root, "code")[..] else {
		panic!("the empty model is one code block")
	};
	assert_eq!(
		app.ui
			.text_content(with_class(&app.ui, code, "code-head")[0])
			.trim_end_matches("Copy"),
		"obj"
	);

	// A mapped render (an editor) shows the code it edits.
	let src = "```obj\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n```";
	let (doc, map) = stencil_markdown::parse_mapped(
		src,
		&stencil_markdown::Options::default(),
		&stencil_markdown::Definitions::default(),
	);
	let root = app.ui.create(stencil_ui::Tag::Div);
	app.ui.add_class(root, "md");
	app.ui.append(body, root);
	let (mut runs, mut blocks, mut highlights) = (Vec::new(), Vec::new(), Vec::new());
	let hooks = stencil_markdown_view::Hooks::default();
	let sink = stencil_markdown_view::Sink { src, map: &map, runs: &mut runs, blocks: &mut blocks };
	stencil_markdown_view::Builder::new(&mut app.ui, &hooks, &mut highlights)
		.sink(sink)
		.build(root, &doc);
	assert!(with_class(&app.ui, root, "m3d").is_empty());
	assert_eq!(with_class(&app.ui, root, "code").len(), 1, "the fence is its code block");
}

/// Without [`stencil_model::Models`] installed for its app type, a view shows
/// model fences as their code.
#[test]
fn model_fences_of_apps_without_the_renderer_are_code() {
	/// An app that never installed model fences.
	struct Plain {
		ui: Ui<Self>,
	}
	impl HasUi for Plain {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}
	let mut app = Plain { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let src = "```obj\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n```";
	let _handle = Component::mount(MarkdownView::default().source(src), &mut app.ui, body);
	app.ui.update(0.0);
	assert!(app.ui.query_all(".m3d").expect("selector").is_empty());
	assert_eq!(app.ui.query_all(".code").expect("selector").len(), 1);
}

/// A finished model fence that holds no model is a code block to the lazy
/// layout too: scrolled deep into it, it keeps its lines' height and lays the
/// lines there out, never collapsing to a stage-sized box (which threw a
/// viewport inside it back up).
#[test]
fn a_model_fence_shown_as_code_keeps_its_lines_deep_in_a_window() {
	// No `end_header`: the PLY never parses.
	let rows = (0..600).fold(String::new(), |mut s, i| {
		writeln!(s, "{i}.5 0 0").unwrap();
		s
	});
	let source = format!(
		"```ply\nply\nformat ascii 1.0\nelement vertex 600\nproperty float x\nproperty float \
		 y\nproperty float z\n\n{rows}```"
	);
	let (mut app, scroller) = scrolled_app(600);
	let handle = Component::mount(MarkdownView::default().source(source), &mut app.ui, scroller);
	app.ui.update(0.0);
	for top in [0.0, 3000.0, 6000.0] {
		app.ui.set_scroll(scroller, 0.0, top);
		app.ui.update(0.0);
		let height = app.ui.box_size(handle.root).h;
		assert!(height > 600.0 * 20.0, "as tall as its lines at {top}: {height}");
	}
	assert!(with_class(&app.ui, handle.root, "m3d").is_empty());
	let line = handle
		.source_row(handle.source().find("285.5 0 0").expect("line"))
		.expect("the line's row")
		.1;
	assert!(laid_out(&app.ui, line), "the lines in view are laid out");
}

#[test]
fn a_streamed_vrml_fence_is_a_model_figure() {
	let mut app = app();
	let body = app.ui.body();
	let open = "```wrl\n#VRML V2.0 utf8\nShape { geometry IndexedFaceSet {\n coord Coordinate { \
	            point [ 0 0 0, 1 0 0, 1 1 0, 0 1 0 ] }\n coordIndex [ 0 1 2 -1 0 2";
	let view = MarkdownView::default().source(open).streaming(true);
	let mut handle = Component::mount(view, &mut app.ui, body);
	while stencil_model::settle_models() {
		app.ui.update(0.0);
		stencil_ui::run_callbacks(&mut app);
	}
	app.ui.update(0.0);
	let [fig] = with_class(&app.ui, handle.root, "m3d")[..] else {
		panic!("the streamed wrl fence is a model figure")
	};
	assert_eq!(with_class(&app.ui, fig, "m3d-stage").len(), 1);
	let head = app
		.ui
		.text_content(with_class(&app.ui, fig, "mfig-head")[0]);
	assert_eq!(head, "wrl1 triangle", "the closed face arrived, the open one not yet");

	handle.set_streaming(false);
	handle.set_source(&mut app.ui, &format!("{open} 3 -1 ]\n}} }}\n```"));
	app.ui.update(0.0);
	let facts = app
		.ui
		.text_content(with_class(&app.ui, handle.root, "m3d-facts")[0]);
	assert_eq!(facts, "2 triangles");
}

#[test]
fn a_zoom_over_an_inline_model_never_scrolls_the_page() {
	use stencil_ui::ScrollPhase::{Began, Changed, Ended, None as Idle};

	let (mut app, scroller) = scrolled_app(300);
	let filler = "Words.\n\n".repeat(12);
	let src = format!("{filler}```obj\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n```\n\n{filler}");
	let handle = Component::mount(MarkdownView::default().source(&src), &mut app.ui, scroller);
	app.ui.update(0.0);
	let [stage] = with_class(&app.ui, handle.root, "m3d-stage")[..] else {
		panic!("one stage")
	};
	app.ui.set_scroll(scroller, 0.0, 400.0);
	app.ui.update(0.0);
	let r = app.ui.rect(stage);
	let (x, y) = (r.x + r.w / 2.0, r.y.max(0.0) + 20.0);
	assert!(y < 300.0, "the stage shows in the scroller at {r:?}");
	let top = app.ui.node(scroller).scroll[1];
	let ctrl = Modifiers { secondary: true, ..Modifiers::default() };
	let mut t = 0.0;
	let mut wheel = |app: &mut App, dy: f32, precise: bool, phase, momentum, mods| {
		t += 16.0;
		Ui::handle_input(app, InputEvent::Wheel {
			x,
			y,
			dx: 0.0,
			dy,
			precise,
			phase,
			momentum,
			mods,
		});
		app.ui.update(t);
		app.ui.node(scroller).scroll[1]
	};

	// A mouse wheel tick with Ctrl zooms the model only.
	assert_eq!(wheel(&mut app, 100.0, false, Idle, Idle, ctrl), top);
	// A trackpad zoom keeps its whole gesture, including the momentum that
	// coasts on after Ctrl is let go.
	for (dy, phase, momentum, mods) in [
		(4.0, Began, Idle, ctrl),
		(12.0, Changed, Idle, ctrl),
		(0.0, Ended, Idle, ctrl),
		(18.0, Idle, Began, Modifiers::default()),
		(9.0, Idle, Changed, Modifiers::default()),
		(0.0, Idle, Ended, Modifiers::default()),
	] {
		assert_eq!(wheel(&mut app, dy, true, phase, momentum, mods), top, "{phase:?} {momentum:?}");
	}
	// Without Ctrl the wheel scrolls the page past the model.
	assert!(wheel(&mut app, 100.0, false, Idle, Idle, Modifiers::default()) > top);
}
