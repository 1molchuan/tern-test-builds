//! A notebook cell's DOM: the gutter prompt (`[ ]:` `[*]:` `[12]:`), the
//! collapser bars, the input (an inline code view while it is code or
//! being edited, rendered markdown, a raw cell's text), the meta line
//! (duration, tags), the outputs ([`super::output::OutputArea`]) and the
//! stdin row while the kernel asks for input.
//!
//! ```text
//! .nb-cell.kcode|.kmd|.kraw [.sel .active .edit .running .queued .folded]
//!   .nb-in
//!     .nb-ch       the phone's card header: [12] · ≡ · Run/Stop · ⋯
//!                  (`notebook-phone.css`; hidden on the desktop)
//!     .nb-gut      prompt (mono), drag to reorder; a heading cell's caret
//!     .nb-bar-in   collapser
//!     .nb-src      .ed-code.inline | .md | pre.nb-raw | .nb-ellipsis
//!   .nb-meta       1.2s · tags
//!   .nb-outs       .nb-bar-out + .nbo (the output area) | .nb-ellipsis
//!   .nb-stdin      prompt + field
//! ```
//!
//! [`CellView::sync`] compares what it shows ([`Shown`]) and touches only
//! what changed; code views and outputs follow their own documents.

use std::path::Path;

use stencil_code::{CodeView, Layout, WrapMode};
use stencil_i18n::tr;
use stencil_markdown_view::{MarkdownHandle, MarkdownView};
use stencil_notebook::CellKind;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, Ui, ui};

use super::{
	code_id,
	model::{Cell, Run},
	output::{self, OutputArea},
};
use crate::view::{Tern, lightbox};

/// What a cell shows, compared before touching the DOM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
	/// The prompt.
	prompt:   String,
	/// Selected.
	sel:      bool,
	/// The active cell.
	active:   bool,
	/// Its editor has focus.
	edit:     bool,
	/// Queued or running.
	run:      Run,
	/// Input collapsed.
	in_hid:   bool,
	/// Outputs collapsed.
	out_hid:  bool,
	/// A markdown or raw cell shows its editor.
	open:     bool,
	/// Rendered markdown's source.
	rendered: Option<String>,
	/// A raw cell's text while not edited.
	raw:      Option<String>,
	/// The meta line.
	meta:     (Option<String>, Vec<String>),
	/// Line numbers.
	numbers:  bool,
	/// Wrapping.
	wrap:     bool,
	/// The heading level and whether its section is collapsed.
	heading:  Option<(u8, bool, usize)>,
	/// Hidden under a collapsed heading.
	folded:   bool,
	/// The stdin prompt and whether it is a password.
	input:    Option<(String, bool)>,
	/// The font size (px).
	font:     u16,
}

/// What [`CellView::sync`] needs besides the cell.
pub struct Cx<'a> {
	/// The notebook block.
	pub block:       u64,
	/// The notebook's folder.
	pub dir:         &'a Path,
	/// The outputs' context pieces.
	pub images:      &'a output::Images,
	/// Writable runtime folder.
	pub runtime:     &'a Path,
	/// Interactive HTML setting.
	pub interactive: bool,
	/// Outputs past this many lines scroll (0: never).
	pub scroll:      u32,
	/// Code cells number their lines.
	pub numbers:     bool,
	/// Code cells wrap.
	pub wrap:        bool,
	/// Text size (px).
	pub font:        u16,
	/// Selected.
	pub sel:         bool,
	/// Active.
	pub active:      bool,
	/// Editor focused.
	pub edit:        bool,
	/// Hidden under a collapsed heading.
	pub folded:      bool,
	/// Cells a collapsed heading hides.
	pub hides:       usize,
	/// The kernel asks this cell for input.
	pub input:       Option<(String, bool)>,
}

/// One mounted cell.
pub struct CellView {
	/// The cell's key.
	pub key:         u32,
	/// The cell build it shows ([`Cell::generation`]).
	pub generation:  u64,
	/// `.nb-cell`.
	pub root:        NodeId,
	/// The prompt text.
	prompt:          NodeId,
	/// The card header's execution count (`[12]`, `Markdown`).
	count:           NodeId,
	/// The card header's Run / Stop.
	run:             NodeId,
	/// Its label.
	run_label:       NodeId,
	/// The heading caret.
	caret:           NodeId,
	/// `.nb-src`.
	src:             NodeId,
	/// The collapsed input's line.
	in_ellipsis:     NodeId,
	/// The editor, while mounted.
	pub code:        Option<CodeView>,
	/// Rendered markdown.
	md:              Option<MarkdownHandle<Tern>>,
	/// A raw cell's text.
	raw:             Option<NodeId>,
	/// `.nb-meta`.
	meta:            NodeId,
	/// `.nb-outs`.
	outs:            NodeId,
	/// The output area (code cells).
	pub area:        Option<OutputArea>,
	/// `.nb-stdin`.
	stdin:           NodeId,
	/// Its prompt.
	stdin_prompt:    NodeId,
	/// Its field.
	pub stdin_field: NodeId,
	/// What it shows.
	shown:           Option<Shown>,
}

/// The prompt of `cell` (`[ ]:`, `[*]:`, `[12]:`; none for markdown and
/// raw cells).
pub fn prompt(cell: &Cell) -> String {
	if cell.kind != CellKind::Code {
		return String::new();
	}
	match (cell.run, cell.count) {
		(Run::Queued | Run::Running(_), _) => String::from("[*]:"),
		(Run::Idle, Some(n)) => format!("[{n}]:"),
		(Run::Idle, None) => String::from("[ ]:"),
	}
}

/// `1.2s`, `840ms`, `2m 5s`.
pub fn duration(d: std::time::Duration) -> String {
	let ms = d.as_millis();
	if ms < 1000 {
		tr!("blocks.notebook.ms_ms", ms = ms as u16)
	} else if ms < 60_000 {
		format!("{:.1}s", d.as_secs_f64())
	} else {
		format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1000)
	}
}

impl CellView {
	/// Mounts `cell` of block `block` as the last child of `parent`.
	pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, block: u64, cell: &Cell) -> Self {
		let key = cell.key;
		let kind = match cell.kind {
			CellKind::Code => "kcode",
			CellKind::Markdown => "kmd",
			CellKind::Raw => "kraw",
		};
		let r = ui!(ui, parent =>
			<div class="nb-cell" role="listitem"
				on:pointerdown={move |app: &mut Tern, ev| super::cell_press(app, block, key, ev)}
				on:dblclick={move |app: &mut Tern, ev| super::cell_double(app, block, key, ev)}>
				<div class="nb-in">
					<div class="nb-ch">
						<span ref=count class="nb-ch-n"/>
						<span class="nb-sp"/>
						<button class="nb-ch-b nb-ch-grip tp-press tp-btn" type="button" aria-label={tr!("blocks.notebook.drag_to_move_the_cell")}
							on:pointerdown={move |app: &mut Tern, ev| super::drag::down(app, block, key, ev)}
							on:pointermove={move |app: &mut Tern, ev| super::drag::moved(app, block, ev)}
							on:pointerup={move |app: &mut Tern, ev| super::drag::up(app, block, ev)}
							on:pointercancel={move |app: &mut Tern, _| { super::drag::cancel(app, block); }}><i:align-justify/></button>
						<button ref=run class="nb-ch-b nb-ch-run tp-press tp-btn" type="button"
							on:click={move |app: &mut Tern, _| super::phone::run_cell(app, block, key)}>
							<span class="nb-ch-go"><i:play/></span><span class="nb-ch-st"><i:stop/></span><span ref=run_l/>
						</button>
						<button ref=more class="nb-ch-b nb-ch-more tp-press tp-btn" type="button" aria-label={tr!("blocks.notebook.cell_actions")}
							aria-haspopup="menu"
							on:click={move |app: &mut Tern, _| super::phone::cell_menu(app, block, key, false)}><i:more/></button>
					</div>
					<div ref=gut class="nb-gut" aria-hidden="true"
						on:pointerdown={move |app: &mut Tern, ev| super::drag::down(app, block, key, ev)}
						on:pointermove={move |app: &mut Tern, ev| super::drag::moved(app, block, ev)}
						on:pointerup={move |app: &mut Tern, ev| super::drag::up(app, block, ev)}
						on:pointercancel={move |app: &mut Tern, _| { super::drag::cancel(app, block); }}>
						<button ref=caret class="nb-caret" tabindex="-1" aria-label={tr!("blocks.notebook.collapse_section")} title={tr!("blocks.notebook.collapse_section")}
							on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
							on:click={move |app: &mut Tern, _| super::ops::toggle_heading(app, block, key)}><i:chev/></button>
						<span ref=prompt class="nb-prompt"/>
					</div>
					<div class="nb-bar-in" title={tr!("blocks.notebook.collapse_input")}
						on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
						on:click={move |app: &mut Tern, _| super::ops::toggle_input(app, block, key)}/>
					<div ref=src class="nb-src">
						<button ref=ine class="nb-ellipsis" title={tr!("blocks.notebook.show_input")}
							on:click={move |app: &mut Tern, _| super::ops::toggle_input(app, block, key)}>
							<i:more/><span>{tr!("blocks.notebook.input_hidden")}</span>
						</button>
					</div>
				</div>
				<div ref=meta class="nb-meta"/>
				<div ref=outs class="nb-outs">
					<div class="nb-bar-out" title={tr!("blocks.notebook.collapse_output")}
						on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
						on:click={move |app: &mut Tern, _| super::ops::toggle_output(app, block, key)}/>
					<button ref=oute class="nb-ellipsis" title={tr!("blocks.notebook.show_output")}
						on:click={move |app: &mut Tern, _| super::ops::toggle_output(app, block, key)}>
						<i:more/><span>{tr!("blocks.notebook.output_hidden")}</span>
					</button>
				</div>
				<div ref=stdin class="nb-stdin">
					<span ref=sp class="nb-stdin-p"/>
					<input ref=sf class="nb-stdin-f" autocomplete="off" spellcheck="false"
						on:keydown={move |app: &mut Tern, ev| stdin_key(app, block, ev)}/>
				</div>
			</div>
		);
		ui.add_class(r.root, kind);
		ui.set_attr(r.root, "data-key", key.to_string());
		let area = (cell.kind == CellKind::Code).then(|| OutputArea::mount(ui, r.outs, block, key));
		Self {
			key,
			generation: cell.generation,
			root: r.root,
			prompt: r.prompt,
			count: r.count,
			run: r.run,
			run_label: r.run_l,
			caret: r.caret,
			src: r.src,
			in_ellipsis: r.ine,
			code: None,
			md: None,
			raw: None,
			meta: r.meta,
			outs: r.outs,
			area,
			stdin: r.stdin,
			stdin_prompt: r.sp,
			stdin_field: r.sf,
			shown: None,
		}
	}

	/// Mounts the editor (a code cell always has one; markdown and raw
	/// cells while edited).
	fn mount_code(&mut self, ui: &mut Ui<Tern>, block: u64, cell: &Cell, cx: &Cx<'_>) {
		let mut code = CodeView::mount(ui, self.src, code_id(block, self.key), 0, Layout::Inline);
		let label = match cell.kind {
			CellKind::Code => tr!("blocks.notebook.code_cell"),
			CellKind::Markdown => tr!("blocks.notebook.markdown_cell"),
			CellKind::Raw => tr!("blocks.notebook.raw_cell"),
		};
		ui.set_attr(code.root(), "aria-label", label);
		code.set_font(ui, cx.font);
		code.set_line_height(ui, 1.5);
		code.set_tab_width(ui, &cell.doc, 4);
		code.set_range(ui, &cell.doc, 0..cell.doc.text.len());
		code.set_line_numbers(ui, cell.kind == CellKind::Code && cell.numbers.unwrap_or(cx.numbers));
		let wrap = cell.kind != CellKind::Code || cx.wrap;
		code.set_wrap(
			ui,
			&cell.doc,
			if wrap {
				WrapMode::Word
			} else {
				WrapMode::Never
			},
		);
		code.show(ui, &cell.doc);
		self.code = Some(code);
	}

	/// Whether its editor has keyboard focus.
	pub fn editing(&self, ui: &Ui<Tern>) -> bool {
		self.code.as_ref().is_some_and(|c| c.focused(ui))
	}

	/// Focuses its editor (mounting it for a markdown or raw cell).
	pub fn focus_editor(&mut self, ui: &mut Ui<Tern>, block: u64, cell: &Cell, cx: &Cx<'_>) {
		if self.code.is_none() {
			self.drop_rendered(ui);
			self.mount_code(ui, block, cell, cx);
			self.shown = None;
		}
		if let Some(code) = &mut self.code {
			code.focus(ui);
		}
	}

	/// Drops the rendered markdown and the raw text (the editor takes their
	/// place).
	fn drop_rendered(&mut self, ui: &mut Ui<Tern>) {
		if let Some(md) = self.md.take() {
			ui.remove(md.root);
		}
		if let Some(raw) = self.raw.take() {
			ui.remove(raw);
		}
	}

	/// Re-renders markdown images that arrived; outputs' too.
	pub fn refresh_images(&mut self, ui: &mut Ui<Tern>) {
		if let Some(md) = &mut self.md {
			md.refresh_images(ui);
		}
		if let Some(area) = &mut self.area {
			area.refresh_images(ui);
		}
	}

	/// The page scrolled: long editors and outputs fill what shows.
	pub fn page_scrolled(&mut self, ui: &mut Ui<Tern>, cell: &Cell) {
		if let Some(code) = &mut self.code {
			code.page_scrolled(ui, &cell.doc);
		}
		if let Some(area) = &mut self.area {
			area.page_scrolled(ui);
		}
	}

	/// Brings the cell's DOM up to date with `cell`.
	pub fn sync(&mut self, ui: &mut Ui<Tern>, block: u64, cell: &Cell, cx: &Cx<'_>) {
		let edit_md = cell.kind != CellKind::Code && !cell.rendered;
		// Markdown and raw cells keep their editor while edited; rendered,
		// it goes.
		if cell.kind != CellKind::Code
			&& !edit_md
			&& let Some(code) = self.code.take()
		{
			ui.remove(code.root());
		}
		if self.code.is_none() && (cell.kind == CellKind::Code || edit_md) {
			self.drop_rendered(ui);
			self.mount_code(ui, block, cell, cx);
		}
		let rendered = (cell.kind == CellKind::Markdown && cell.rendered).then(|| cell.source());
		let raw = (cell.kind == CellKind::Raw && cell.rendered).then(|| cell.source());
		let took = cell.took.map(duration);
		let shown = Shown {
			prompt: prompt(cell),
			sel: cx.sel,
			active: cx.active,
			edit: cx.edit,
			run: cell.run,
			in_hid: cell.input_hidden(),
			out_hid: cell.output_hidden(),
			open: edit_md,
			rendered,
			raw,
			meta: (took, cell.tags()),
			numbers: cell.kind == CellKind::Code && cell.numbers.unwrap_or(cx.numbers),
			wrap: cell.kind != CellKind::Code || cx.wrap,
			heading: cell
				.heading()
				.map(|level| (level, cell.heading_collapsed(), cx.hides)),
			folded: cx.folded,
			input: cx.input.clone(),
			font: cx.font,
		};
		if let Some(code) = &mut self.code {
			code.show(ui, &cell.doc);
		}
		if let Some(area) = &mut self.area {
			let scroll = match cell.scrolled() {
				Some(true) => output::Scroll::On,
				Some(false) => output::Scroll::Off,
				None if cx.scroll == 0 => output::Scroll::Off,
				None => output::Scroll::Auto(cx.scroll),
			};
			let mut ocx = output::Context {
				block: cx.block,
				dir: cx.dir,
				scroll,
				interactive_html: cx.interactive,
				images: cx.images,
				runtime: cx.runtime,
			};
			area.sync(ui, &cell.outputs, &mut ocx);
		}
		if self.shown.as_ref() == Some(&shown) {
			return;
		}
		let was = self.shown.take();
		self.apply(ui, cell, &shown, was.as_ref(), cx);
		self.shown = Some(shown);
	}

	/// Applies `shown` (what changed since `was`).
	fn apply(
		&mut self,
		ui: &mut Ui<Tern>,
		cell: &Cell,
		shown: &Shown,
		was: Option<&Shown>,
		cx: &Cx<'_>,
	) {
		let root = self.root;
		ui.set_text(self.prompt, &shown.prompt);
		ui.toggle_class(self.prompt, "live", shown.run != Run::Idle);
		let count = match cell.kind {
			CellKind::Code => std::borrow::Cow::Borrowed(shown.prompt.trim_end_matches(':')),
			CellKind::Markdown => tr!("blocks.notebook.markdown"),
			CellKind::Raw => tr!("blocks.notebook.raw"),
		};
		ui.set_text(self.count, &count);
		ui.toggle_class(self.count, "live", shown.run != Run::Idle);
		let (run, run_name) = if shown.run == Run::Idle {
			(tr!("blocks.notebook.run"), tr!("blocks.notebook.run_cell"))
		} else {
			(tr!("blocks.notebook.stop"), tr!("blocks.notebook.interrupt_the_kernel"))
		};
		ui.set_text(self.run_label, &run);
		ui.set_attr(self.run, "aria-label", run_name);
		ui.toggle_class(root, "sel", shown.sel);
		ui.toggle_class(root, "active", shown.active);
		ui.toggle_class(root, "edit", shown.edit);
		ui.toggle_class(root, "running", matches!(shown.run, Run::Running(_)));
		ui.toggle_class(root, "queued", shown.run == Run::Queued);
		ui.toggle_class(root, "in-hid", shown.in_hid);
		ui.toggle_class(root, "out-hid", shown.out_hid);
		ui.toggle_class(root, "folded", shown.folded);
		ui.toggle_class(root, "open", shown.open);
		ui.set_attr(root, "aria-selected", if shown.sel { "true" } else { "false" });
		let label = match cell.kind {
			CellKind::Code => {
				tr!("blocks.notebook.code_cell_prompt", prompt = shown.prompt.trim_end_matches(':'))
			},
			CellKind::Markdown => tr!("blocks.notebook.markdown_cell").into_owned(),
			CellKind::Raw => tr!("blocks.notebook.raw_cell").into_owned(),
		};
		ui.set_attr(root, "aria-label", label);
		if let Some(code) = &mut self.code {
			if was.is_none_or(|w| w.font != shown.font) {
				code.set_font(ui, shown.font);
			}
			code.set_line_numbers(ui, shown.numbers);
			code.set_wrap(
				ui,
				&cell.doc,
				if shown.wrap {
					WrapMode::Word
				} else {
					WrapMode::Never
				},
			);
		}
		// Rendered markdown: re-rendered when its source changed.
		if was.is_none_or(|w| w.rendered != shown.rendered) {
			if let Some(source) = &shown.rendered {
				if let Some(md) = &mut self.md {
					md.set_source(ui, source);
				} else {
					let view = cx.images.wire(
						MarkdownView::<Tern>::default().source(source.clone()),
						cx.block,
						cx.dir.to_path_buf(),
						cell.attachments.clone(),
					);
					let md = lightbox::hooked(view).mount(ui, self.src);
					self.md = Some(md);
				}
				if let Some(md) = &self.md {
					ui.toggle_class(md.root, "nb-placeholder", source.trim().is_empty());
					if source.trim().is_empty() {
						ui.set_text(md.root, &tr!("blocks.notebook.double_click_to_write_markdown"));
					}
				}
			} else if let Some(md) = self.md.take() {
				ui.remove(md.root);
			}
		}
		if was.is_none_or(|w| w.raw != shown.raw) {
			match (&shown.raw, self.raw) {
				(Some(text), Some(node)) => ui.set_text(node, text),
				(Some(text), None) => {
					let node = ui!(ui, self.src => <pre class="nb-raw"/>).root;
					ui.set_text(node, text);
					self.raw = Some(node);
				},
				(None, Some(node)) => {
					ui.remove(node);
					self.raw = None;
				},
				(None, None) => {},
			}
		}
		// The collapsed input's line sits first in the source box.
		let first = ui.children(self.src).first().copied();
		if first != Some(self.in_ellipsis) {
			ui.insert_before(self.src, self.in_ellipsis, first);
		}
		if was.is_none_or(|w| w.meta != shown.meta) {
			ui.clear_children(self.meta);
			let (took, tags) = &shown.meta;
			if let Some(took) = took {
				let t = ui!(ui, self.meta => <span class="nb-took" title={tr!("blocks.notebook.last_run_took")}/>).root;
				ui.set_text(t, took);
			}
			for tag in tags {
				stencil_kit::Chip::default()
					.class("nb-tag")
					.label(tag)
					.mount(ui, self.meta);
			}
			ui.toggle_class(self.meta, "on", took.is_some() || !tags.is_empty());
		}
		if let Some((level, collapsed, hides)) = shown.heading {
			ui.add_class(root, "heading");
			ui.toggle_class(root, "h-collapsed", collapsed);
			ui.set_attr(self.caret, "aria-expanded", if collapsed { "false" } else { "true" });
			let title = if collapsed {
				tr!("blocks.notebook.expand_section_hides_hidden", hides = hides)
			} else {
				tr!("blocks.notebook.collapse_section").into_owned()
			};
			ui.set_attr(self.caret, "title", title.clone());
			ui.set_attr(self.caret, "aria-label", title);
			ui.set_attr(root, "data-level", level.to_string());
		} else {
			ui.remove_class(root, "heading");
			ui.remove_class(root, "h-collapsed");
		}
		if was.is_none_or(|w| w.input != shown.input) {
			if let Some((prompt, password)) = &shown.input {
				ui.add_class(self.stdin, "on");
				ui.set_text(self.stdin_prompt, prompt);
				ui.set_attr(self.stdin_field, "type", if *password { "password" } else { "text" });
				ui.set_attr(
					self.stdin_field,
					"aria-label",
					if prompt.trim().is_empty() {
						tr!("blocks.notebook.input").into_owned()
					} else {
						prompt.trim().to_owned()
					},
				);
				ui.set_input_value(self.stdin_field, "");
				ui.focus(self.stdin_field);
			} else {
				// Answered (or the run ended): focus leaves the hidden
				// field for the cell list (command mode).
				if ui.focused() == Some(self.stdin_field)
					&& let Some(list) = ui.closest(self.root, ".nb-scroll")
				{
					ui.focus(list);
				}
				ui.remove_class(self.stdin, "on");
			}
		}
		ui.toggle_class(self.outs, "on", cell.kind == CellKind::Code);
	}
}

/// A key in a cell's stdin field: Enter replies.
fn stdin_key(app: &mut Tern, block: u64, ev: &mut Event) {
	if ev.key != Some(Key::Enter) {
		return;
	}
	ev.prevent();
	ev.stop();
	super::kernel::reply_input(app, block);
}
