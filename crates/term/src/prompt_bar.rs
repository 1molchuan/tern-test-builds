//! Native prompt bars: the information line of a shell prompt (directory,
//! git state, last status, …) that the shell sends as data and the terminal
//! draws, instead of the shell painting it into cells.
//!
//! A prompt theme such as powerlevel10k draws a full-width line of colored
//! segments above the input line. Painted into the grid, that line is fragile:
//! it wraps and duplicates when the window resizes, flickers when async state
//! (git) arrives and redraws, and depends on the font having the theme's
//! glyphs. As a bar, the line is no grid row at all: the shell prints only
//! its input line, and the terminal draws the bar as a block of one row's
//! height inserted above that line. It can never wrap, updating it moves
//! nothing, and collapsing it once the command is accepted (powerlevel10k's
//! transient prompt) needs no redraw: the block just goes.
//!
//! # Wire format
//!
//! APC strings, `ESC _ npp;<verb>;<json> ESC \`, with the JSON's control
//! characters escaped (`\u001b` for ESC), so the body never holds ESC or BEL:
//!
//! | Verb | Meaning |
//! | --- | --- |
//! | `b` | The prompt's bar is `<json>`, drawn above the cursor's row. The shell puts it at the start of its input line (zsh: in `PS1`, after any blank line the theme adds), so every redraw of the prompt sends it again. It becomes the *live* bar. |
//! | `u` | The live bar now shows `<json>`. For state that arrives while the user types (an async git status): nothing moves and the prompt is not redrawn. Ignored without a live bar. |
//!
//! A malformed message is ignored.
//!
//! # Rows
//!
//! A bar belongs to the row below it (the input line's first row), which
//! keeps its own text. It moves with that row into the scrollback and
//! through reflow and snapshots; a row that is blanked or replaced
//! (scrolled in, `ED 2`/`ED 3`, `RIS`) loses it. Only the main screen has
//! bars.
//!
//! The live bar ends when the shell reports that a command starts
//! (`OSC 133;C`), when another `b` arrives on a different row (the prompt was
//! abandoned, e.g. by Ctrl-C) or when the screen resets. An `ephemeral` bar
//! is then removed; any other stays as a *past* bar ([`RowBar::live`]
//! false), which the terminal may draw in a compact form.
//!
//! # Payload
//!
//! ```json
//! {"v":1,"ephemeral":true,
//!  "left":[{"k":"dir","t":[{"t":"~/work/","s":"path"},{"t":"stencil","s":"anchor"}]},
//!          {"k":"vcs","tone":"warning","t":[{"t":"main","s":"branch"},{"t":"2","s":"modified"}]}],
//!  "right":[{"k":"command_execution_time","t":[{"t":"2.3s"}]}]}
//! ```
//!
//! The shell draws the prompt in the [`PromptStyle`] the terminal asked for,
//! and sends each bar in one of two looks:
//!
//! - **Native** (`left`/`right`): segments as semantic data, drawn in the
//!   terminal's own look. `k` is the segment's kind (powerlevel10k's element
//!   name: `dir`, `vcs`, `status`, `command_execution_time`, `background_jobs`,
//!   `context`, `time`, `virtualenv`, `node_version`, …; the terminal picks the
//!   icon from it), `tone` its semantic color ([`Tone`]), `t` its text as spans
//!   whose `s` names semantic styles, space-separated: `path` (a directory part
//!   the terminal may shorten), `anchor` (the part it keeps), `lock` (not
//!   writable; drawn as an icon, text ignored), `branch`, `tag`, `commit`,
//!   `ahead`, `behind`, `stash`, `action`, `conflicted`, `staged`, `modified`,
//!   `untracked` (git counts: the terminal adds the glyphs), `num`, `muted`,
//!   `strong`, `error`. `left` segments sit at the left edge, `right` ones at
//!   the right edge, both in reading order.
//! - **Styled** (`styled`): the prompt theme's own rendition (the user's
//!   powerlevel10k configuration, or a preset such as Starship's), resolved by
//!   the shell: `prefix` (the frame's `╭─`), `left` (one entry per segment,
//!   each with the separator that precedes it), `gap` (the filler repeated
//!   between the sides, e.g. `─`; absent for spaces), `right` (one entry per
//!   segment, with separators), `suffix` (`─╮`), `start` (the frame's `╰─`,
//!   which the terminal draws at the start of the input line below, over the
//!   columns the shell skips for it with a cursor move), `end` (the frame's
//!   `─╯`, which the terminal draws at the right of the input line while that
//!   line leaves room for it, as zsh draws a right prompt) and `indent` (how
//!   many columns the right side and `end` stop short of the edge, zsh's
//!   `ZLE_RPROMPT_INDENT`; default 0). Each text carries SGR color sequences,
//!   as zsh expands `%F{76}`. The terminal lays them out on one row, dropping
//!   whole `right` entries from the start when the row is too narrow.
//!
//! `ephemeral` (default false) removes the bar when its live time ends
//! (powerlevel10k's transient prompt); the shell decides it when it sends the
//! bar. Unknown fields are ignored.

use std::sync::Arc;

use serde_json::Value;
use stencil_color::Rgb8;

use crate::cell::Color;

/// The APC prefix of every message (after `ESC _`).
pub(crate) const PREFIX: &[u8] = b"npp;";

/// Which prompt a shell with native prompts draws; the terminal passes it to
/// the shell integration when it spawns a shell
/// ([`crate::ShellIntegration::NativePrompt`]).
///
/// [`Self::Imported`] takes over only a zsh running powerlevel10k and draws
/// the user's own configuration. Every other style is a built-in preset,
/// modeled on a widely used prompt theme, that replaces whatever prompt the
/// shell has and needs nothing installed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PromptStyle {
	/// The user's powerlevel10k configuration, drawn as p10k would.
	#[default]
	Imported,
	/// Tern's own look: semantic chips in the terminal's theme.
	Tern,
	/// powerlevel10k's wizard style "lean".
	Lean,
	/// powerlevel10k's wizard style "classic".
	Classic,
	/// powerlevel10k's wizard style "rainbow".
	Rainbow,
	/// sindresorhus/pure.
	Pure,
	/// Starship's default prompt.
	Starship,
	/// spaceship-prompt.
	Spaceship,
	/// oh-my-zsh's default theme, robbyrussell.
	Robbyrussell,
	/// oh-my-zsh's agnoster.
	Agnoster,
}

impl PromptStyle {
	/// Every style, in the order a picker lists them.
	pub const ALL: [Self; 10] = [
		Self::Imported,
		Self::Tern,
		Self::Lean,
		Self::Classic,
		Self::Rainbow,
		Self::Pure,
		Self::Starship,
		Self::Spaceship,
		Self::Robbyrussell,
		Self::Agnoster,
	];

	/// The style's name: the shell integration's `native-prompt=` flag value,
	/// and a preset's script (`prompt-styles/<name>.zsh`).
	pub const fn name(self) -> &'static str {
		match self {
			Self::Imported => "imported",
			Self::Tern => "tern",
			Self::Lean => "lean",
			Self::Classic => "classic",
			Self::Rainbow => "rainbow",
			Self::Pure => "pure",
			Self::Starship => "starship",
			Self::Spaceship => "spaceship",
			Self::Robbyrussell => "robbyrussell",
			Self::Agnoster => "agnoster",
		}
	}

	/// The style named `name` ([`Self::name`]).
	pub fn parse(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|style| style.name() == name)
	}
}

/// A parsed message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Message {
	/// `b`: the live bar, above the cursor's row.
	Bar(Arc<PromptBar>),
	/// `u`: the live bar now shows this.
	Update(Arc<PromptBar>),
}

impl Message {
	/// Parses an APC body after [`PREFIX`]; `None` when malformed.
	pub(crate) fn parse(data: &[u8]) -> Option<Self> {
		let _span = tracing::trace_span!("prompt_bar", bytes = data.len()).entered();
		let (verb, json) = match data {
			[verb, b';', json @ ..] => (*verb, json),
			_ => return None,
		};
		let bar = Arc::new(PromptBar::from_json(std::str::from_utf8(json).ok()?)?);
		match verb {
			b'b' => Some(Self::Bar(bar)),
			b'u' => Some(Self::Update(bar)),
			_ => None,
		}
	}
}

/// One prompt bar: what a shell prompt shows above its input line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptBar {
	/// Removed, not kept as a past bar, when its live time ends.
	pub ephemeral: bool,
	/// The segments and how to draw them.
	pub look:      BarLook,
	/// The JSON it was parsed from, which snapshots store.
	json:          Box<str>,
}

/// A bar as a row carries it ([`crate::Screen::prompt_bar`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowBar {
	/// What it shows.
	pub bar:  Arc<PromptBar>,
	/// It is the prompt the shell is showing now; `false` for the bar of an
	/// earlier prompt that stayed.
	pub live: bool,
}

/// A bar's content in the look the shell chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BarLook {
	/// Semantic segments, drawn in the terminal's look.
	Native {
		/// At the left edge, in reading order.
		left:  Vec<Segment>,
		/// At the right edge, in reading order.
		right: Vec<Segment>,
	},
	/// The prompt theme's own rendition.
	Styled(StyledBar),
}

/// A segment of a [`BarLook::Native`] bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
	/// powerlevel10k's element name (`dir`, `vcs`, `status`, …).
	pub kind:  String,
	/// Its semantic color; `None` is the segment kind's default.
	pub tone:  Option<Tone>,
	/// Its text.
	pub spans: Vec<Span>,
}

/// A run of a segment's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
	/// The text.
	pub text:  String,
	/// Semantic style tokens, space-separated (`path`, `anchor`, `ahead`, …);
	/// empty for plain text.
	pub style: String,
}

impl Span {
	/// Whether the span carries style token `token`.
	pub fn is(&self, token: &str) -> bool {
		self.style.split_ascii_whitespace().any(|t| t == token)
	}
}

/// A segment's semantic color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
	/// Plain.
	Neutral,
	/// The theme's accent.
	Accent,
	/// Informational.
	Info,
	/// Good (a clean checkout).
	Success,
	/// Needs a look (uncommitted changes).
	Warning,
	/// Failed (a non-zero status).
	Error,
	/// Still loading.
	Pending,
	/// Unimportant.
	Muted,
}

impl Tone {
	/// The tone named `name`, as the payload and CSS spell it.
	pub fn parse(name: &str) -> Option<Self> {
		Some(match name {
			"neutral" => Self::Neutral,
			"accent" => Self::Accent,
			"info" => Self::Info,
			"success" => Self::Success,
			"warning" => Self::Warning,
			"error" => Self::Error,
			"pending" => Self::Pending,
			"muted" => Self::Muted,
			_ => return None,
		})
	}

	/// The tone's name, as the payload and CSS spell it.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Neutral => "neutral",
			Self::Accent => "accent",
			Self::Info => "info",
			Self::Success => "success",
			Self::Warning => "warning",
			Self::Error => "error",
			Self::Pending => "pending",
			Self::Muted => "muted",
		}
	}
}

/// A [`BarLook::Styled`] bar: the theme's line, already styled.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StyledBar {
	/// Before the left segments (the frame's `╭─`).
	pub prefix: StyledText,
	/// The left segments, each with the separator before it.
	pub left:   Vec<StyledText>,
	/// Repeated to fill the space between the sides; `None` fills with
	/// blanks.
	pub gap:    Option<StyledText>,
	/// The right segments, each with the separator before it.
	pub right:  Vec<StyledText>,
	/// After the right segments (the frame's `─╮`).
	pub suffix: StyledText,
	/// The frame's start on the input line below (`╰─`), drawn by the
	/// terminal over the columns the shell leaves blank for it.
	pub start:  StyledText,
	/// The frame's end on the input line below (`─╯`), drawn by the terminal
	/// in place of the shell's right prompt.
	pub end:    StyledText,
	/// Columns the right side and [`Self::end`] stop short of the row's end.
	pub indent: u16,
}

/// Text with colors and attributes, parsed from SGR sequences.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StyledText(pub Vec<StyledRun>);

impl StyledText {
	/// Parses `text` with its SGR sequences (`ESC [ … m`); other escape
	/// sequences are dropped.
	pub fn parse(text: &str) -> Self {
		let mut runs: Vec<StyledRun> = Vec::new();
		let mut pen = StyledRun::default();
		let mut chars = text.chars().peekable();
		while let Some(ch) = chars.next() {
			if ch == '\x1b' {
				match chars.next() {
					Some('[') => {},
					// An OSC (a hyperlink): skip to its BEL or ST.
					Some(']') => {
						while let Some(c) = chars.next() {
							if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
								break;
							}
						}
						continue;
					},
					_ => continue,
				}
				let mut params = String::new();
				let mut end = None;
				for c in chars.by_ref() {
					if ('\x40'..='\x7e').contains(&c) {
						end = Some(c);
						break;
					}
					params.push(c);
				}
				if end == Some('m') {
					pen.apply_sgr(&params);
				}
				continue;
			}
			if ch.is_control() {
				continue;
			}
			match runs.last_mut() {
				Some(last) if last.same_style(&pen) => last.text.push(ch),
				_ => {
					let mut run = pen.clone();
					run.text.push(ch);
					runs.push(run);
				},
			}
		}
		Self(runs)
	}

	/// The text without its styling.
	pub fn plain(&self) -> String {
		self.0.iter().map(|run| run.text.as_str()).collect()
	}

	/// Whether there is no text.
	pub fn is_empty(&self) -> bool {
		self.0.iter().all(|run| run.text.is_empty())
	}
}

/// A run of [`StyledText`] in one style.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StyledRun {
	/// The text.
	pub text:      String,
	/// Foreground.
	pub fg:        Color,
	/// Background.
	pub bg:        Color,
	/// SGR 1.
	pub bold:      bool,
	/// SGR 3.
	pub italic:    bool,
	/// SGR 4.
	pub underline: bool,
}

impl StyledRun {
	/// Whether `other` draws the same way.
	fn same_style(&self, other: &Self) -> bool {
		(self.fg, self.bg, self.bold, self.italic, self.underline)
			== (other.fg, other.bg, other.bold, other.italic, other.underline)
	}

	/// Applies one SGR parameter string (`38;5;76`, `1`, `0`, …).
	fn apply_sgr(&mut self, params: &str) {
		let mut codes = params
			.split([';', ':'])
			.map(|p| p.parse::<u16>().unwrap_or(0));
		let mut any = false;
		while let Some(code) = codes.next() {
			any = true;
			match code {
				0 => {
					let text = std::mem::take(&mut self.text);
					*self = Self { text, ..Self::default() };
				},
				1 => self.bold = true,
				3 => self.italic = true,
				4 => self.underline = true,
				22 => self.bold = false,
				23 => self.italic = false,
				24 => self.underline = false,
				30..=37 => self.fg = Color::Indexed((code - 30) as u8),
				90..=97 => self.fg = Color::Indexed((code - 90 + 8) as u8),
				40..=47 => self.bg = Color::Indexed((code - 40) as u8),
				100..=107 => self.bg = Color::Indexed((code - 100 + 8) as u8),
				39 => self.fg = Color::Default,
				49 => self.bg = Color::Default,
				38 | 48 => {
					let color = match codes.next() {
						Some(5) => codes.next().map(|i| Color::Indexed(i.min(255) as u8)),
						Some(2) => {
							let mut c = || codes.next().map_or(0, |v| v.min(255) as u8);
							Some(Color::Rgb(Rgb8::new(c(), c(), c())))
						},
						_ => None,
					};
					if let Some(color) = color {
						if code == 38 {
							self.fg = color;
						} else {
							self.bg = color;
						}
					}
				},
				_ => {},
			}
		}
		if !any {
			let text = std::mem::take(&mut self.text);
			*self = Self { text, ..Self::default() };
		}
	}
}

impl PromptBar {
	/// Parses a payload; `None` when it is not a JSON object.
	pub fn from_json(json: &str) -> Option<Self> {
		let value: Value = serde_json::from_str(json)
			.inspect_err(|_| {
				tracing::debug!(kind = "prompt_bar", bytes = json.len(), "malformed prompt bar");
			})
			.ok()?;
		let object = value.as_object()?;
		let ephemeral = object
			.get("ephemeral")
			.and_then(Value::as_bool)
			.unwrap_or(false);
		let look = object.get("styled").and_then(Value::as_object).map_or_else(
			|| BarLook::native(object),
			|styled| BarLook::Styled(StyledBar::from_object(styled)),
		);
		Some(Self { ephemeral, look, json: json.into() })
	}

	/// The JSON the bar was parsed from ([`Self::from_json`] reads it back).
	pub fn json(&self) -> &str {
		&self.json
	}
}

impl BarLook {
	/// The native look from the payload's `left` and `right` lists.
	fn native(object: &serde_json::Map<String, Value>) -> Self {
		let segments = |key: &str| {
			object
				.get(key)
				.and_then(Value::as_array)
				.map(|items| items.iter().filter_map(Segment::from_value).collect())
				.unwrap_or_default()
		};
		Self::Native { left: segments("left"), right: segments("right") }
	}
}

impl StyledBar {
	/// The bar from the payload's `styled` object.
	fn from_object(styled: &serde_json::Map<String, Value>) -> Self {
		let text = |key: &str| {
			styled
				.get(key)
				.and_then(Value::as_str)
				.map(StyledText::parse)
				.unwrap_or_default()
		};
		let list = |key: &str| {
			styled
				.get(key)
				.and_then(Value::as_array)
				.map(|items| {
					items
						.iter()
						.filter_map(Value::as_str)
						.map(StyledText::parse)
						.collect()
				})
				.unwrap_or_default()
		};
		let gap = text("gap");
		Self {
			prefix: text("prefix"),
			left:   list("left"),
			gap:    (!gap.is_empty()).then_some(gap),
			right:  list("right"),
			suffix: text("suffix"),
			start:  text("start"),
			end:    text("end"),
			indent: styled
				.get("indent")
				.and_then(Value::as_u64)
				.map_or(0, |n| u16::try_from(n).unwrap_or(u16::MAX)),
		}
	}
}

impl Segment {
	/// A segment from its payload object; `None` without a kind.
	fn from_value(value: &Value) -> Option<Self> {
		let object = value.as_object()?;
		let kind = object.get("k")?.as_str()?.to_owned();
		let tone = object
			.get("tone")
			.and_then(Value::as_str)
			.and_then(Tone::parse);
		let spans = object
			.get("t")
			.and_then(Value::as_array)
			.map(|spans| {
				spans
					.iter()
					.filter_map(|span| {
						let span = span.as_object()?;
						Some(Span {
							text:  span
								.get("t")
								.and_then(Value::as_str)
								.unwrap_or_default()
								.to_owned(),
							style: span
								.get("s")
								.and_then(Value::as_str)
								.unwrap_or_default()
								.to_owned(),
						})
					})
					.collect()
			})
			.unwrap_or_default();
		Some(Self { kind, tone, spans })
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_native_bar_keeps_its_segments_in_order_and_skips_ones_without_a_kind() {
		let Some(Message::Bar(bar)) = Message::parse(
			br#"b;{"v":1,"left":[{"k":"dir","t":[{"t":"~/w/","s":"path"},{"t":"x","s":"anchor strong"}]},{"t":[]}],"right":[{"k":"status","tone":"error","t":[{"t":"1"}]}]}"#,
		) else {
			panic!("not a bar");
		};
		let BarLook::Native { left, right } = &bar.look else {
			panic!("not native")
		};
		assert_eq!(left.len(), 1);
		assert!(left[0].spans[1].is("strong") && left[0].spans[1].is("anchor"));
		assert!(!left[0].spans[0].is("anchor"));
		assert_eq!(right[0].tone, Some(Tone::Error));
		assert!(!bar.ephemeral);
	}

	#[test]
	fn a_styled_bar_parses_sgr_colors_and_an_empty_gap_means_blanks() {
		let Some(Message::Update(bar)) = Message::parse(
			"u;{\"ephemeral\":true,\"styled\":{\"prefix\":\"\\u001b[38;5;240m╭─\",\"left\":[\"\\\
			 u001b[48;5;236m\\u001b[1m dir \\u001b[0mx\"],\"gap\":\"\",\"indent\":1}}"
				.as_bytes(),
		) else {
			panic!("not an update");
		};
		assert!(bar.ephemeral);
		let BarLook::Styled(styled) = &bar.look else {
			panic!("not styled")
		};
		assert_eq!(styled.prefix.0[0].fg, Color::Indexed(240));
		assert_eq!(styled.prefix.plain(), "╭─");
		let left = &styled.left[0].0;
		assert_eq!(
			(left[0].bg, left[0].bold, left[0].text.as_str()),
			(Color::Indexed(236), true, " dir ")
		);
		assert_eq!((left[1].bg, left[1].bold, left[1].text.as_str()), (Color::Default, false, "x"));
		assert_eq!(styled.gap, None);
		assert_eq!(styled.indent, 1);
	}

	#[test]
	fn every_style_name_parses_back() {
		for style in PromptStyle::ALL {
			assert_eq!(PromptStyle::parse(style.name()), Some(style));
		}
		assert_eq!(PromptStyle::parse("p10k"), None);
	}

	#[test]
	fn sgr_handles_bright_truecolor_and_bare_reset() {
		let text = StyledText::parse("\x1b[91ma\x1b[38;2;1;2;3;44mb\x1b[mc\x1b]8;;x\x07");
		let runs: Vec<_> = text
			.0
			.iter()
			.map(|r| (r.text.as_str(), r.fg, r.bg))
			.collect();
		assert_eq!(runs, [
			("a", Color::Indexed(9), Color::Default),
			("b", Color::Rgb(Rgb8::new(1, 2, 3)), Color::Indexed(4)),
			("c", Color::Default, Color::Default),
		]);
	}

	#[test]
	fn malformed_messages_are_ignored() {
		assert_eq!(Message::parse(b"b;not json"), None);
		assert_eq!(Message::parse(b"x;{}"), None);
		assert_eq!(Message::parse(b"b{}"), None);
		assert_eq!(Message::parse(b"b;[1]"), None);
	}
}
