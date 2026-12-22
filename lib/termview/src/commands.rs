//! Command blocks over the cells ([`Options::command_blocks`]): each shell
//! command reads with its output as one block, a hairline above its prompt
//! dividing it from the one before. The cells never change: output, its
//! selection, finding and folding stay the terminal's, and a program drawing
//! over the main screen runs as it would without them.
//!
//! Under the pointer, a block shows a toolbar at the right end of its
//! prompt's row, where a lens block has its own (which it keeps, this one
//! staying away): how the command ended and how long it ran, Copy command,
//! Copy output and, for output longer than the screen, Fold. What the shell
//! didn't report ([`stencil_term::CommandBlock`]) has no control there. A
//! block whose prompt is above the view shows none.
//!
//! DOM: `.tv-grid > div.tv-cmds > div.tv-cmd(.first)(.bare)(.gone) >
//! div.tv-cmd-bar > span.tv-cmd-meta(.failed) + button.tv-cmd-btn × 3`.

use stencil_icons::{Icon, IconHandle};
use stencil_term::{CommandBlock, OutputFold, Screen};
use stencil_ui::{Document, EventKind, NodeId, Tag, css::Property as P};

use crate::{Grid, Length, gfx, inline::duration, lend, px};

/// What a block's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
	/// Copies the command line.
	CopyCommand,
	/// Copies the output's whole text, folded lines included.
	CopyOutput,
	/// Folds the output, or unfolds it.
	Fold,
}

/// Where a block is drawn (px, viewport).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
	/// The top of its prompt, bar included.
	top:    f32,
	/// Its height, down to the next prompt or the view's end.
	height: f32,
	/// How far below `top` its prompt's row starts.
	row:    f32,
}

/// What a block's toolbar shows; nothing of it for a bare prompt.
#[derive(Clone, Debug, Default, PartialEq)]
struct Bar {
	/// A command ran at the prompt, and there is something to show of it.
	ran:    bool,
	/// How it ended.
	meta:   String,
	/// It failed.
	failed: bool,
	/// Its command line can be copied.
	line:   bool,
	/// It printed something to copy.
	output: bool,
	/// Its output's fold, if it has or can have one.
	fold:   Option<OutputFold>,
}

impl Bar {
	/// The toolbar for `command`, or for a prompt no command ran at.
	fn of(command: Option<CommandBlock<'_>>) -> Self {
		let Some(command) = command else {
			return Self::default();
		};
		let took = command.duration_ms.map(duration);
		let (meta, failed) = match command.status {
			Some(status) if status != 0 => {
				let status = status.to_string();
				let ended = match took {
					Some(took) => {
						stencil_i18n::tr!("prompt.status_duration", status = status, duration = took)
					},
					None => status,
				};
				(format!("✕ {ended}"), true)
			},
			_ => (took.unwrap_or_default(), false),
		};
		Self {
			ran: !meta.is_empty() || command.line.is_some() || command.output.is_some(),
			meta,
			failed,
			line: command.line.is_some(),
			output: command.output.is_some(),
			fold: command.fold,
		}
	}
}

/// One block's elements, shown or kept for reuse.
struct Block {
	/// `.tv-cmd`.
	el:     NodeId,
	/// `.tv-cmd-meta`.
	meta:   NodeId,
	/// The Copy command button.
	line:   NodeId,
	/// The Copy output button.
	output: NodeId,
	/// The Fold button.
	fold:   NodeId,
	/// The Fold button's icon.
	icon:   IconHandle,
	/// The absolute line of the prompt it stands for, `None` while hidden:
	/// a block keeps its elements, and the pointer over them, as it scrolls.
	prompt: Option<u64>,
	/// Where it was last placed.
	place:  Option<Place>,
	/// The toolbar as last shown.
	bar:    Bar,
	/// It is the content's first (`.first`: nothing to divide it from).
	first:  bool,
}

impl Block {
	/// Mounts a hidden block of grid `root` in `host`.
	fn mount(ui: &mut Document, host: NodeId, root: NodeId) -> Self {
		let el = ui.create(Tag::Div);
		ui.add_class(el, "tv-cmd");
		ui.add_class(el, "bare");
		ui.add_class(el, "gone");
		ui.append(host, el);
		let bar = ui.create(Tag::Div);
		ui.add_class(bar, "tv-cmd-bar");
		ui.set_attr(bar, "role", "toolbar");
		ui.set_attr(bar, "aria-label", stencil_i18n::tr!("command.toolbar"));
		// Tips open above the floating bar, never over the output below it.
		ui.set_attr(bar, "data-tip-clear", "bar");
		ui.set_attr(bar, "data-tip-side", "above");
		ui.append(el, bar);
		// The bar's presses are its own: none selects cells or takes the keys
		// off the grid.
		ui.on_event(bar, EventKind::PointerDown, |_, ev| {
			ev.stop();
			ev.keep_focus();
		});
		let meta = ui.create(Tag::Span);
		ui.add_class(meta, "tv-cmd-meta");
		ui.add_class(meta, "gone");
		ui.append(bar, meta);
		let button = |ui: &mut Document, icon: Icon, action: Action| {
			let button = ui.create(Tag::Button);
			ui.add_class(button, "tv-cmd-btn");
			ui.add_class(button, "gone");
			ui.append(bar, button);
			ui.on_event(button, EventKind::Click, move |doc, ev| {
				ev.stop();
				act(doc, root, el, action);
			});
			(button, IconHandle::mount(icon, ui, button))
		};
		let (line, _) = button(ui, Icon::Terminal, Action::CopyCommand);
		name(ui, line, &stencil_i18n::tr!("command.copy_command"));
		let (output, _) = button(ui, Icon::Copy, Action::CopyOutput);
		name(ui, output, &stencil_i18n::tr!("command.copy_output"));
		let (fold, icon) = button(ui, Icon::ValignMiddle, Action::Fold);
		Self {
			el,
			meta,
			line,
			output,
			fold,
			icon,
			prompt: None,
			place: None,
			bar: Bar::default(),
			first: false,
		}
	}

	/// Draws the block at `place` with toolbar `bar`.
	fn show(&mut self, ui: &mut Document, place: Place, bar: Bar, first: bool) {
		if self.place != Some(place) {
			if self.place.is_none() {
				ui.remove_class(self.el, "gone");
			}
			ui.style(self.el)
				.set(P::Top, place.top)
				.set(P::Height, place.height)
				.var("--tv-cmd-row", Length::Px(place.row));
			self.place = Some(place);
		}
		if self.first != first {
			ui.toggle_class(self.el, "first", first);
			self.first = first;
		}
		if self.bar == bar {
			return;
		}
		ui.toggle_class(self.el, "bare", !bar.ran);
		if self.bar.meta != bar.meta {
			ui.set_text(self.meta, &bar.meta);
		}
		ui.toggle_class(self.meta, "failed", bar.failed);
		for (el, shown) in [
			(self.meta, !bar.meta.is_empty()),
			(self.line, bar.line),
			(self.output, bar.output),
			(self.fold, bar.fold.is_some()),
		] {
			ui.toggle_class(el, "gone", !shown);
		}
		if let Some(fold) = bar.fold
			&& self.bar.fold != Some(fold)
		{
			let (icon, label) = match fold {
				OutputFold::Open => (Icon::ValignMiddle, stencil_i18n::tr!("command.fold")),
				OutputFold::Folded => (Icon::Unfold, stencil_i18n::tr!("command.unfold")),
			};
			self.icon.show(ui, icon);
			name(ui, self.fold, &label);
		}
		self.bar = bar;
	}

	/// Hides the block, its elements free for another.
	fn hide(&mut self, ui: &mut Document) {
		self.prompt = None;
		if self.place.take().is_some() {
			ui.add_class(self.el, "gone");
		}
	}
}

/// Names icon button `el`, for its tooltip and assistive technology.
fn name(ui: &mut Document, el: NodeId, label: &str) {
	ui.set_attr(el, "title", label.to_owned());
	ui.set_attr(el, "aria-label", label.to_owned());
}

/// A block a draw wants.
struct Want {
	/// The absolute line of its prompt.
	prompt: u64,
	/// Where it goes.
	place:  Place,
	/// What its toolbar shows.
	bar:    Bar,
	/// Nothing is above it.
	first:  bool,
}

/// The command blocks of one grid (see the module docs).
pub struct Commands {
	/// `.tv-cmds`, the blocks' host in `.tv-grid`.
	host:   NodeId,
	/// The blocks.
	blocks: Vec<Block>,
	/// The host's clip height as last applied (px).
	clip:   Option<f32>,
}

impl Commands {
	/// Mounts the host in `.tv-grid` (`body`), under the surface blocks
	/// (`surfaces`).
	pub fn mount(ui: &mut Document, body: NodeId, surfaces: NodeId) -> Self {
		let host = ui.create(Tag::Div);
		ui.add_class(host, "tv-cmds");
		ui.insert_before(body, host, Some(surfaces));
		Self { host, blocks: Vec::new(), clip: None }
	}

	/// Unmounts the blocks.
	pub fn unmount(self, ui: &mut Document) {
		ui.remove(self.host);
	}

	/// Hides every block (a reset grid).
	pub fn hide(&mut self, ui: &mut Document) {
		for block in &mut self.blocks {
			block.hide(ui);
		}
	}

	/// Shows `wants`, each in the elements it had, else in free ones.
	fn place(&mut self, ui: &mut Document, root: NodeId, wants: Vec<Want>) {
		for block in &mut self.blocks {
			if !wants.iter().any(|want| Some(want.prompt) == block.prompt) {
				block.hide(ui);
			}
		}
		for want in wants {
			let i = self
				.blocks
				.iter()
				.position(|block| block.prompt == Some(want.prompt))
				.or_else(|| self.blocks.iter().position(|block| block.prompt.is_none()))
				.unwrap_or_else(|| {
					self.blocks.push(Block::mount(ui, self.host, root));
					self.blocks.len() - 1
				});
			let block = &mut self.blocks[i];
			block.prompt = Some(want.prompt);
			block.show(ui, want.place, want.bar, want.first);
		}
	}
}

/// Places `grid`'s command blocks for the frame just drawn from `screen`.
pub fn sync(grid: &mut Grid, ui: &mut Document, screen: &Screen) {
	let Some(mut commands) = grid.commands.take() else {
		return;
	};
	let (layout, scroll, view_h) = (&grid.view.layout, grid.view.scroll, grid.view.view_h);
	let clip = px(view_h);
	if commands.clip.map(f32::to_bits) != Some(clip.to_bits()) {
		commands.clip = Some(clip);
		ui.style(commands.host).set(P::Height, clip);
	}
	let mut wants: Vec<Want> = Vec::new();
	// A surface owning the pane shows no shell rows.
	if screen.owning_anchor().is_none() {
		let (top, _) = layout.at(scroll);
		let (last, _) = layout.at(scroll + view_h);
		for row in screen
			.prompt_rows(top..last + 1)
			.filter(|&row| !layout.hidden(row))
		{
			let at = layout.top(row) - scroll;
			if at >= view_h {
				break;
			}
			if let Some(above) = wants.last_mut() {
				above.place.height = px(at) - above.place.top;
			}
			wants.push(Want {
				prompt: screen.abs_row_at_range(row),
				place:  Place {
					top:    px(at),
					height: px(layout.total() - scroll).min(clip) - px(at),
					row:    px(layout.gap(row)),
				},
				bar:    Bar::of(screen.command_at(row)),
				first:  row == layout.first || (screen.cleared() && row == 0),
			});
		}
	}
	commands.place(ui, grid.root, wants);
	grid.commands = Some(commands);
}

/// A press of `action`'s button on block `el` of grid `root`.
fn act(doc: &mut Document, root: NodeId, el: NodeId, action: Action) {
	lend(doc, root, |grid, ui, term| {
		let Some(term) = term else {
			return;
		};
		let Some(prompt) = grid
			.commands
			.as_ref()
			.and_then(|commands| commands.blocks.iter().find(|block| block.el == el)?.prompt)
		else {
			return;
		};
		let screen = term.screen();
		let row = prompt.wrapping_sub(screen.lines_pushed()).cast_signed();
		let Some(command) = screen.command_at(row) else {
			return;
		};
		let text = match action {
			Action::CopyCommand => command.line.map(str::to_owned),
			Action::CopyOutput => screen.command_text(row),
			Action::Fold => {
				if term.screen_mut().toggle_command_fold(row).is_some() {
					grid.draw(ui, term);
				}
				return;
			},
		};
		let Some(text) = text else {
			return;
		};
		ui.copy(text);
		// What was copied flashes: the prompt's rows or the output's.
		let layout = &grid.view.layout;
		let below = |at: f64| px(at - layout.top(row));
		let prompt = below(layout.y(row));
		let output = below(layout.y(command.output.unwrap_or(row + 1)));
		let (block, zoom) = (ui.rect(el).raw(), grid.zoom(ui));
		let (from, to) = match action {
			Action::CopyCommand => (prompt * zoom, output * zoom),
			_ => (output * zoom, block.h),
		};
		grid.flash_copied_at(ui, gfx::Rect::new(block.x, block.y + from, block.w, to - from));
	});
}
