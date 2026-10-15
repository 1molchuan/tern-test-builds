//! The lens most families use: keep every output line and build the view
//! from all of them whenever the terminal asks.

use std::path::PathBuf;

use stencil_term::{Lens, OutputLine};

use crate::{build::Node, command::Command};

/// What a view function knows about the command besides its output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ctx {
	/// The shell's working directory, when known.
	pub cwd:     Option<PathBuf>,
	/// The command's arguments.
	pub args:    Vec<String>,
	/// The program (basename).
	pub program: String,
}

impl Ctx {
	/// The context of `cmd`.
	#[must_use]
	pub fn of(cmd: &Command<'_>) -> Self {
		Self {
			cwd:     cmd.cwd.map(PathBuf::from),
			args:    cmd.args.clone(),
			program: cmd.program.clone(),
		}
	}
}

/// A view built from every line so far and the exit status once known.
type View = fn(&[OutputLine], Option<i32>, &Ctx) -> Option<Node>;

/// Lens that collects every line and builds its view with `f(lines, status)`,
/// while running from the lines followed by the tail.
struct Collect {
	/// Lens id.
	id:     &'static str,
	/// View builder.
	f:      View,
	/// The command's context.
	ctx:    Ctx,
	/// Every line delivered.
	lines:  Vec<OutputLine>,
	/// The output after them while running ([`Lens::tail`]).
	tail:   Vec<OutputLine>,
	/// Exit status once finished.
	status: Option<i32>,
}

impl Lens for Collect {
	fn id(&self) -> &'static str {
		self.id
	}

	fn line(&mut self, line: &OutputLine) {
		self.lines.push(line.clone());
	}

	fn tail(&mut self, lines: Vec<OutputLine>) {
		self.tail = lines;
	}

	fn finish(&mut self, status: i32) {
		self.status = Some(status);
		self.tail.clear();
	}

	fn view(&mut self) -> Option<Node> {
		let _span =
			tracing::trace_span!("lens_parse", lens = self.id, lines = self.lines.len()).entered();
		let delivered = self.lines.len();
		self.lines.append(&mut self.tail);
		let view = (self.f)(&self.lines, self.status, &self.ctx);
		self.tail.extend(self.lines.drain(delivered..));
		if view.is_none() && self.status.is_some() {
			let reason = if self.lines.is_empty() {
				"no output"
			} else {
				"output not recognized"
			};
			tracing::debug!(lens = self.id, program = self.ctx.program, reason, "lens fell back");
		}
		view
	}
}

/// Lens that collects every line and builds its view with `f(lines, status,
/// ctx)`.
///
/// While running `status` is `None` and `f` may return a live view, its
/// `lines` ending with the output's live tail, such as a prompt waiting for
/// input.
#[must_use]
pub fn collect(
	id: &'static str,
	f: fn(&[OutputLine], Option<i32>, &Ctx) -> Option<Node>,
	ctx: Ctx,
) -> Box<dyn Lens> {
	Box::new(Collect { id, f, ctx, lines: Vec::new(), tail: Vec::new(), status: None })
}
