//! powerlevel10k's segment rendering, ported from zsh's native prompt
//! (`_npp_segment`, `_npp_assemble_side`, `_npp_assemble`, `_npp_frames`),
//! which followed p10k's `_p9k_prompt_segment`: each segment is a state, a
//! background, a foreground, an icon and content, resolved against the
//! style's `POWERLEVEL9K_*` parameters as p10k resolves them (per-state
//! colors, icons from the `nerdfont-v3` table, `*_VISUAL_IDENTIFIER_EXPANSION`,
//! `*_CONTENT_EXPANSION`, `*_PREFIX`/`*_SUFFIX`), then joined with the
//! style's separators and frame.
//!
//! Everything is built as zsh prompt strings, as zsh built it, and expanded
//! once at the end ([`prompt::expand`]); the parity tests compare the
//! result with what zsh printed.

use std::{collections::BTreeMap, fmt::Write as _};

use stencil_color::Rgb8;

use super::{
	Drawn, Hook, HookCx, Look, Style, icons,
	prompt::{self, Env},
};
use crate::{
	cell::Color,
	prompt_bar::{
		BarLook, Block, Segment, ShapedBar, Span, StyledBar, StyledRun, StyledText, Tone,
		facts::Facts,
		model::{Generic, Layout},
	},
};

/// zsh's vi state, as p10k's `prompt_char` and `vi_mode` name it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
	/// `VIINS`: inserting (and every non-vi keymap).
	Ins,
	/// `VICMD`: command mode.
	Cmd,
	/// `VIVIS`: visual mode.
	Vis,
	/// `VIOWR`: overwriting.
	Owr,
}

impl Mode {
	/// p10k's name.
	pub(super) const fn name(self) -> &'static str {
		match self {
			Self::Ins => "VIINS",
			Self::Cmd => "VICMD",
			Self::Vis => "VIVIS",
			Self::Owr => "VIOWR",
		}
	}
}

/// Which side of the line a segment is on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
	/// The left side (and the input line).
	Left,
	/// The right side.
	Right,
}

/// A segment's native form.
pub(super) enum Native {
	/// It has none (`-` in zsh).
	None,
	/// Its plain content, with this tone.
	Plain(Option<Tone>),
	/// These spans, with this tone.
	Spans(Option<Tone>, Vec<Span>),
}

/// A parameter's value.
#[derive(Clone, Copy)]
enum Val {
	/// Text.
	Str(&'static str),
	/// Code ([`Style::hooks`]).
	Hook(Hook),
}

/// What a segment's configuration resolves to that joining needs (zsh's
/// `_npp_sc` fields).
#[derive(Clone)]
struct Resolved {
	/// Background color (p10k's 3-digit form), empty for none.
	bg:     String,
	/// Foreground color.
	fg:     String,
	/// `%b%K{bg}%F{fg}`.
	style:  String,
	/// The separator between segments of different backgrounds.
	sep:    String,
	/// The separator between segments of the same background.
	subsep: String,
	/// Before the first segment of a side.
	start:  String,
	/// After the last segment of a side.
	end:    String,
	/// Whitespace on the segment's left.
	lsp:    String,
	/// Whitespace on its right.
	rsp:    String,
	/// The foreground for the next separator.
	fgx:    String,
}

/// A drawn segment.
struct Record {
	/// On the input line.
	line2:  bool,
	/// Its side.
	side:   Side,
	/// Its body, a prompt string.
	body:   String,
	/// Its native form.
	native: Option<Segment>,
	/// Its resolved configuration.
	res:    Resolved,
}

/// The frame and the pieces p10k puts around empty sides and lines.
struct Frames {
	/// Before the bar's left side (`╭─`).
	prefix:      String,
	/// After its right side (`─╮`).
	suffix:      String,
	/// The input line's start (`╰─`).
	last:        String,
	/// The input line's end (`─╯`).
	last_suffix: String,
	/// Drawn for an empty left side.
	empty_left:  String,
	/// Drawn for an empty right side.
	empty_right: String,
	/// After the input line's segments.
	end_sep:     String,
	/// The filler between the sides; empty for blanks.
	gap:         String,
}

/// One rendering of a style's bar from a bar's facts.
pub(super) struct Engine<'a> {
	/// The configuration.
	style:          &'a Style,
	/// The facts.
	pub facts:      &'a Facts,
	/// The generic segments of the elements the looks don't know.
	extra:          &'a BTreeMap<String, Vec<Generic>>,
	/// The bar's left elements.
	left:           Vec<&'a str>,
	/// The bar's right elements.
	right:          Vec<&'a str>,
	/// `ICON_PADDING=none`.
	padding_none:   bool,
	/// The element being drawn.
	pub kind:       &'a str,
	/// Its side.
	side:           Side,
	/// It is on the input line.
	line2:          bool,
	/// The segments drawn.
	records:        Vec<Record>,
	/// The vi state.
	pub mode:       Mode,
	/// The last status.
	pub status:     i64,
	/// Every command's status (the status alone outside a pipeline).
	pub pipestatus: Vec<i64>,
	/// The directory as zsh splits it: `~`, `""` (for `/`) or a drive first,
	/// then the parts.
	pub path:       Vec<String>,
}

/// p10k's default foreground (dark color scheme).
pub(super) const COLOR1: &str = "0";
/// p10k's default background for `time`.
pub(super) const COLOR2: &str = "7";

impl<'a> Engine<'a> {
	/// An engine for `style` drawing `facts` and the generic segments
	/// `extra`, with the bar's elements of `layout` when given.
	pub(super) fn new(
		style: &'a Style,
		facts: &'a Facts,
		extra: &'a BTreeMap<String, Vec<Generic>>,
		layout: Option<&'a Layout>,
	) -> Self {
		let dir = &facts.dir;
		let mut path = Vec::with_capacity(dir.parts.len() + 2);
		match dir.root.as_str() {
			"~" => path.push(String::from("~")),
			root => path.push(root.trim_end_matches(['/', '\\']).to_owned()),
		}
		path.extend(dir.parts.iter().cloned());
		if path.len() == 1 && path[0].is_empty() {
			path.push(String::new());
		}
		let mut engine = Self {
			style,
			facts,
			extra,
			left: layout
				.map_or_else(|| style.left.to_vec(), |l| l.left.iter().map(String::as_str).collect()),
			right: layout
				.map_or_else(|| style.right.to_vec(), |l| l.right.iter().map(String::as_str).collect()),
			padding_none: false,
			kind: "",
			side: Side::Left,
			line2: false,
			records: Vec::new(),
			mode: Mode::Ins,
			status: facts.status,
			pipestatus: if facts.pipestatus.is_empty() {
				vec![facts.status]
			} else {
				facts.pipestatus.clone()
			},
			path,
		};
		engine.padding_none = engine.global("ICON_PADDING") == Some("none");
		engine.mode = match facts.vi.as_str() {
			"normal" => Mode::Cmd,
			"visual" => Mode::Vis,
			"overtype" if engine.style.look == Look::Native || engine.shows_overwrite() => Mode::Owr,
			_ => Mode::Ins,
		};
		engine
	}

	/// Whether the styled look tells overwriting from inserting (zsh's
	/// `_npp_owr`).
	fn shows_overwrite(&self) -> bool {
		let used = |e: &str| {
			self.left.contains(&e) || self.right.contains(&e) || self.style.line2.contains(&e)
		};
		(used("vi_mode") && self.global("VI_OVERWRITE_MODE_STRING").is_some())
			|| (used("prompt_char") && self.global("PROMPT_CHAR_OVERWRITE_STATE") == Some("true"))
	}

	// ---------------------------------------------------------- parameters

	/// The parameter `name` for segment `seg` in state `state`:
	/// `<SEG>_<STATE>_<NAME>`, then `<SEG>_<NAME>`, then `<NAME>`.
	fn lookup(&self, seg: &str, state: &str, name: &str) -> Option<Val> {
		let find = |parts: &[&str]| {
			self
				.style
				.hooks
				.iter()
				.find(|(key, _)| key_is(key, parts))
				.map(|&(_, hook)| Val::Hook(hook))
				.or_else(|| {
					self
						.style
						.params
						.iter()
						.find(|(key, _)| key_is(key, parts))
						.map(|&(_, value)| Val::Str(value))
				})
		};
		if !seg.is_empty() {
			if !state.is_empty()
				&& let Some(v) = find(&[seg, state, name])
			{
				return Some(v);
			}
			if let Some(v) = find(&[seg, name]) {
				return Some(v);
			}
		}
		find(&[name])
	}

	/// A text parameter ([`Self::lookup`]).
	pub(super) fn param(&self, seg: &str, state: &str, name: &str) -> Option<&'static str> {
		match self.lookup(seg, state, name)? {
			Val::Str(s) => Some(s),
			Val::Hook(_) => None,
		}
	}

	/// The global parameter `name`.
	pub(super) fn global(&self, name: &str) -> Option<&'static str> {
		self.param("", "", name)
	}

	/// A global string with a default (zsh's `_npp_str`).
	pub(super) fn str_or<'s>(&self, name: &str, default: &'s str) -> &'s str {
		self.global(name).unwrap_or(default)
	}

	/// A global boolean: `true` is true, anything else false, `default` when
	/// unset (zsh's `_npp_bool`).
	pub(super) fn bool_or(&self, name: &str, default: bool) -> bool {
		self.global(name).map_or(default, |v| v == "true")
	}

	/// A color parameter in p10k's form (zsh's `_npp_color`).
	pub(super) fn color(&self, seg: &str, state: &str, name: &str, default: &str) -> String {
		tcolor(self.param(seg, state, name).unwrap_or(default))
	}

	/// An icon or symbol parameter: the parameter, else p10k's icon `name`,
	/// else `default`. A `name` starting with `\x01` is the icon itself.
	pub(super) fn icon(&self, seg: &str, state: &str, name: &str, default: &str) -> String {
		if let Some(literal) = name.strip_prefix('\x01') {
			return literal.to_owned();
		}
		if let Some(v) = self.param(seg, state, name) {
			return v.to_owned();
		}
		icons::icon(name, self.padding_none).map_or_else(|| default.to_owned(), |v| v.into_owned())
	}

	/// What `%n`, `%m` and `%~` print.
	pub(super) fn env(&self) -> Env<'_> {
		Env {
			user: &self.facts.context.user,
			host: &self.facts.context.host,
			path: &self.path,
			sep:  self.sep(),
		}
	}

	/// The directory separator.
	pub(super) fn sep(&self) -> &str {
		if self.facts.dir.sep.is_empty() {
			"/"
		} else {
			&self.facts.dir.sep
		}
	}

	// ------------------------------------------------------------- segments

	/// Resolves the configuration of the current segment in `state` with
	/// p10k's default colors `bg` and `fg` (zsh's `_npp_static`).
	fn resolve(&self, state: &str, bg: &str, fg: &str) -> Resolved {
		let seg = self.kind;
		let left = self.side == Side::Left;
		let side = if left { "LEFT" } else { "RIGHT" };
		let bg = self.color(seg, state, "BACKGROUND", bg);
		let fg = self.color(seg, state, "FOREGROUND", fg);
		let style = format!("%b{}{}", k(&bg), f(&fg));
		let sep = self.icon(seg, state, &format!("{side}_SEGMENT_SEPARATOR"), "");
		let mut subsep = self.icon(seg, state, &format!("{side}_SUBSEGMENT_SEPARATOR"), "");
		let (mut start, end);
		if left {
			start = self.icon(seg, state, "LEFT_PROMPT_FIRST_SEGMENT_START_SYMBOL", "");
			end = self.icon(seg, state, "LEFT_PROMPT_LAST_SEGMENT_END_SYMBOL", &sep);
		} else {
			if subsep.contains('%') {
				subsep.push_str(&style);
			}
			start = self.icon(seg, state, "RIGHT_PROMPT_FIRST_SEGMENT_START_SYMBOL", &sep);
			end = self.icon(seg, state, "RIGHT_PROMPT_LAST_SEGMENT_END_SYMBOL", "");
		}
		if !start.is_empty() {
			start = format!("%b%k%F{{{bg}}}{start}");
		}
		let space = self.icon(seg, state, &format!("WHITESPACE_BETWEEN_{side}_SEGMENTS"), " ");
		let mut lsp = self.icon(seg, state, &format!("{side}_LEFT_WHITESPACE"), &space);
		if lsp.contains('%') {
			lsp.push_str(&style);
		}
		let mut rsp = self.icon(seg, state, &format!("{side}_RIGHT_WHITESPACE"), &space);
		if rsp.contains('%') {
			rsp.push_str(&style);
		}
		// p10k swaps to the other default color when the foreground is the first
		// one; zsh compared the resolved color with the raw `0`, which never
		// matched: the next separator is drawn in COLOR1.
		let fgx = if !fg.is_empty() && fg == bg {
			format!("%F{{{COLOR1}}}")
		} else {
			f(&fg)
		};
		Resolved { bg, fg, style, sep, subsep, start, end, lsp, rsp, fgx }
	}

	/// Draws the current element's segment in `state` (zsh's `_npp_segment
	/// STATE BG FG ICON CONTENT …`): `icon` is an icon name (`\x01` and the
	/// icon itself for a literal), `content` a prompt string.
	pub(super) fn segment(
		&mut self,
		state: &str,
		bg: &str,
		fg: &str,
		icon: &str,
		content: &str,
		native: Native,
	) {
		let seg = self.kind;
		let res = self.resolve(state, bg, fg);
		let icon = if icon.is_empty() {
			String::new()
		} else {
			self.icon(seg, state, icon, "")
		};
		let style = res.style.clone();
		let env = self.env();
		let c = match self.lookup(seg, state, "CONTENT_EXPANSION") {
			None => content.to_owned(),
			Some(v) => self.eval(v, content, &icon).replace('\r', ""),
		};
		let v = match self.lookup(seg, state, "VISUAL_IDENTIFIER_EXPANSION") {
			None => {
				let mut v = icon;
				if v.contains('%') {
					v.push_str(&style);
				}
				v
			},
			Some(Val::Str(s)) if !s.contains('$') => {
				let mut v = s.to_owned();
				if v.contains('%') {
					v.push_str(&style);
				}
				v
			},
			Some(val) => self.eval(val, content, &icon) + &style,
		};
		let hc = prompt::prints(&c, &env);
		let hv = prompt::prints(&v, &env);
		if !hc && !hv {
			return;
		}
		let ibc = self.param(seg, state, "ICON_BEFORE_CONTENT").unwrap_or("");
		let prefix = self.param(seg, state, "PREFIX").unwrap_or("");
		let suffix = self.param(seg, state, "SUFFIX").unwrap_or("");
		let vic_color = self.color(seg, state, "VISUAL_IDENTIFIER_COLOR", &res.fg);
		let vic = format!("%b{}{}", k(&res.bg), f(&vic_color));
		let mw = if hc && hv {
			self.icon(
				seg,
				state,
				&format!(
					"{}_MIDDLE_WHITESPACE",
					if self.side == Side::Left {
						"LEFT"
					} else {
						"RIGHT"
					}
				),
				" ",
			)
		} else {
			String::new()
		};
		let icon_first = match self.side {
			Side::Left => ibc != "false",
			Side::Right => ibc == "true",
		};
		let mut p = prefix.to_owned();
		if icon_first {
			let need = p.contains('%');
			if !v.is_empty() {
				if vic == style {
					if need {
						p.push_str(&style);
					}
					p.push_str(&v);
				} else {
					p.push_str(&vic);
					p.push_str(&v);
					p.push_str(&style);
				}
				p.push_str(&mw);
			} else if need {
				p.push_str(&style);
			}
			p.push_str(&c);
			p.push_str(&style);
		} else {
			if p.contains('%') {
				p.push_str(&style);
			}
			p.push_str(&c);
			p.push_str(&style);
			if !v.is_empty() {
				p.push_str(&mw);
				if vic != style || mw.contains('%') {
					p.push_str(&vic);
				}
				p.push_str(&v);
			}
		}
		p.push_str(suffix);
		if self.side == Side::Left {
			if suffix.contains('%') && !res.rsp.is_empty() {
				p.push_str(&style);
			}
			p.push_str(&res.rsp);
		}
		let native = match (self.style.look, native) {
			(Look::Native, Native::Plain(tone)) => Some(Segment {
				kind: seg.to_owned(),
				tone,
				spans: if hc {
					vec![Span { text: prompt::plain(&c, &env), style: String::new() }]
				} else {
					Vec::new()
				},
			}),
			(Look::Native, Native::Spans(tone, spans)) => {
				Some(Segment { kind: seg.to_owned(), tone, spans })
			},
			_ => None,
		};
		self
			.records
			.push(Record { line2: self.line2, side: self.side, body: p, native, res });
	}

	/// Expands an expansion parameter with `P9K_CONTENT` = `content` and
	/// `P9K_VISUAL_IDENTIFIER` = `icon`.
	fn eval(&self, val: Val, content: &str, icon: &str) -> String {
		let s = match val {
			Val::Hook(hook) => return hook(&HookCx { facts: self.facts, content }),
			Val::Str(s) => s,
		};
		let mut out = String::with_capacity(s.len() + content.len());
		let mut rest = s;
		while let Some(at) = rest.find('$') {
			out.push_str(&rest[..at]);
			rest = &rest[at..];
			let pats = [
				"${P9K_CONTENT#v}",
				"${P9K_CONTENT// }",
				"${P9K_CONTENT}",
				"$P9K_CONTENT",
				"${P9K_VISUAL_IDENTIFIER}",
			];
			if let Some(pat) = pats.into_iter().find(|p| rest.starts_with(p)) {
				match pat {
					"${P9K_CONTENT#v}" => out.push_str(content.strip_prefix('v').unwrap_or(content)),
					"${P9K_CONTENT// }" => out.extend(content.chars().filter(|&c| c != ' ')),
					"${P9K_VISUAL_IDENTIFIER}" => out.push_str(icon),
					_ => out.push_str(content),
				}
				rest = &rest[pat.len()..];
			} else {
				out.push('$');
				rest = &rest[1..];
			}
		}
		out.push_str(rest);
		out
	}

	/// Draws element `name` (`_npp_seg_<name>`).
	fn element(&mut self, name: &'a str) {
		self.kind = name;
		match name {
			"os_icon" => self.os_icon(),
			"dir" => self.dir(),
			"vcs" => self.vcs(),
			"prompt_char" => self.prompt_char(),
			"vi_mode" => self.vi_mode(),
			"status" => self.status_segment(),
			"command_execution_time" => self.command_execution_time(),
			"background_jobs" => self.background_jobs(),
			"direnv" => self.direnv(),
			"virtualenv" => self.virtualenv(),
			"anaconda" => self.anaconda(),
			"rust_version" => self.rust_version(),
			"go_version" => self.go_version(),
			"node_version" => self.node_version(),
			"context" => self.context(),
			"time" => self.time(),
			_ => {
				let extra = self.extra;
				for segment in extra.get(name).into_iter().flatten() {
					self.generic(segment);
				}
			},
		}
	}

	/// Draws a generic segment Tern computed, as p10k's
	/// `_p9k_prompt_segment` does: its state's parameters over its default
	/// colors and icon.
	fn generic(&mut self, g: &Generic) {
		let state = g.state.to_ascii_uppercase();
		let tone = Tone::parse(&g.tone);
		let content = prompt::escape(&g.content);
		self.segment(&state, &g.bg, &g.fg, &g.icon, &content, Native::Plain(tone));
	}

	// ------------------------------------------------------------- assembly

	/// The bar, the prefix and the spacing.
	pub(super) fn render(mut self) -> Drawn {
		let spaced = self.global("PROMPT_ADD_NEWLINE") == Some("true");
		self.line2 = false;
		self.side = Side::Left;
		for e in self.left.clone() {
			self.element(e);
		}
		self.side = Side::Right;
		for e in self.right.clone() {
			self.element(e);
		}
		if self.style.look == Look::Native {
			let mut left = Vec::new();
			let mut right = Vec::new();
			for r in std::mem::take(&mut self.records) {
				if let Some(native) = r.native {
					match r.side {
						Side::Left => left.push(native),
						Side::Right => right.push(native),
					}
				}
			}
			// zsh's native look: the prompt character, green or red by the
			// status, shaped by the vi mode.
			let ch = match self.mode {
				Mode::Cmd => '❮',
				Mode::Vis => 'V',
				Mode::Owr => '▶',
				Mode::Ins => '❯',
			};
			let color = if self.status == 0 { 2 } else { 1 };
			let prefix = prompt::expand(&format!("%F{{{color}}}{ch}%f "), &self.env());
			let transient = prefix.clone();
			return Drawn { look: BarLook::Native { left, right }, prefix, spaced, transient };
		}
		let frames = self.frames();
		let shaped = self.style.look == Look::Shaped;
		// The bar's sides: prompt strings per segment with p10k's separators,
		// or, shaped, each segment's own text and background.
		let (mut left, ltail) = if shaped {
			(self.blocks(Side::Left), String::new())
		} else {
			self.assemble_side(Side::Left)
		};
		let (mut right, rtail) = if shaped {
			(self.blocks(Side::Right), String::new())
		} else {
			self.assemble_side(Side::Right)
		};
		let backgrounds: Vec<Color> = self
			.records
			.iter()
			.filter(|r| !r.line2)
			.map(|r| color(&r.res.bg))
			.collect();
		let mut prefix = frames.prefix.clone();
		let mut suffix = frames.suffix.clone();
		match left.last_mut() {
			Some(last) => last.push_str(&ltail),
			None if !shaped => prefix = format!("{prefix}%b%k%f{}%b%k%f", frames.empty_left),
			None => {},
		}
		match right.last_mut() {
			Some(last) => last.push_str(&rtail),
			None if !shaped => suffix = format!("{}%b%k%f{suffix}", frames.empty_right),
			None => {},
		}
		// The input line: its segments (the prompt character) and the end
		// separator.
		self.line2 = true;
		self.side = Side::Left;
		for &e in self.style.line2 {
			self.element(e);
		}
		let (line2, tail2) = self.assemble_side(Side::Left);
		let mut input = line2.concat();
		if line2.is_empty() {
			let _ = write!(input, "%b%k%f{}%b%k%f", frames.empty_left);
		} else {
			input.push_str(&tail2);
		}
		input.push_str(&frames.end_sep);
		// Expanded in zsh's order: attributes carry from one to the next.
		let env = self.env();
		let mut attrs = StyledRun::default();
		let mut expand = |s: &str| prompt::expand_after(s, &env, &mut attrs);
		let left: Vec<StyledText> = left.iter().map(|s| expand(s)).collect();
		let prefix = expand(&prefix);
		let gap = expand(&frames.gap);
		let right: Vec<StyledText> = right.iter().map(|s| expand(s)).collect();
		let suffix = expand(&suffix);
		// The frame's start, then the input line zsh printed after it.
		let mut start = expand(&frames.last);
		let end = expand(&frames.last_suffix);
		prompt::append(&mut start, expand(&input));
		let gap = (!gap.is_empty()).then_some(gap);
		// zsh's default ZLE_RPROMPT_INDENT.
		let indent = 1;
		let look = if shaped {
			let (lbg, rbg) = backgrounds.split_at(left.len());
			let blocks = |texts: Vec<StyledText>, bgs: &[Color]| {
				texts
					.into_iter()
					.zip(bgs)
					.map(|(text, &bg)| Block { bg, text: unfilled(text), joined: false })
					.collect()
			};
			BarLook::Shaped(ShapedBar {
				prefix,
				suffix,
				gap,
				left: blocks(left, lbg),
				right: blocks(right, rbg),
				indent,
				end,
			})
		} else {
			BarLook::Styled(StyledBar { prefix, left, gap, right, suffix, end, indent })
		};
		let transient = prompt::expand(&self.transient_prompt(), &self.env());
		Drawn { look, prefix: start, spaced, transient }
	}

	/// powerlevel10k's transient prompt for this prompt (zsh's
	/// `_npp_transient_ps1`): the prompt character in its status's color
	/// for the vi state, then the end separator, without the frame.
	fn transient_prompt(&self) -> String {
		let (ok, color) = if self.status == 0 {
			("OK", "76")
		} else {
			("ERROR", "196")
		};
		let state = format!("{ok}_{}", self.mode.name());
		let fg = self.color("prompt_char", &state, "FOREGROUND", color);
		let ch = match self.lookup("prompt_char", &state, "CONTENT_EXPANSION") {
			Some(val) => self.eval(val, "❯", ""),
			None => String::from("❯"),
		};
		let mut end = self.icon("", "", "LEFT_SEGMENT_END_SEPARATOR", "");
		if !matches!(end.as_str(), "" | " ") {
			end.push_str("%b%k%f");
		}
		format!("%b%k%s%u{}{ch}%b%k%f%s%u{end}", f(&fg))
	}

	/// The segments on `side` of the bar as shaped blocks' prompt strings:
	/// each segment's text with the whitespace p10k pads it with, without
	/// separators (the terminal draws the shapes between them).
	fn blocks(&self, side: Side) -> Vec<String> {
		self
			.records
			.iter()
			.filter(|r| r.side == side && !r.line2)
			.map(|r| {
				let s = &r.res;
				let mut text = format!("{}{}{}", s.style, s.lsp, r.body);
				// The left side's body ends with its right whitespace already.
				if side == Side::Right && !s.rsp.is_empty() {
					let _ = write!(text, "{}{}", s.style, s.rsp);
				}
				text
			})
			.collect()
	}

	/// Joins the segments on `side` of the current line the way p10k does:
	/// one prompt string per segment with the separator before it, and the
	/// tail after the last (empty without segments).
	fn assemble_side(&self, side: Side) -> (Vec<String>, String) {
		let mut reply: Vec<String> = Vec::new();
		let mut prev: Option<&Resolved> = None;
		let mut prevbg = "";
		for r in self
			.records
			.iter()
			.filter(|r| r.side == side && r.line2 == self.line2)
		{
			let s = &r.res;
			let (style, bg) = (&s.style, s.bg.as_str());
			let pre = match (side, prev) {
				(_, None) => format!("{}{style}{}", s.start, s.lsp),
				(Side::Left, Some(p)) => {
					if bg == prevbg || (prevbg.is_empty() && bg == "0") {
						let fgx = if !s.fg.is_empty() && s.fg == bg {
							s.fgx.as_str()
						} else {
							""
						};
						format!("%b{}{fgx}{}{style}{}", k(bg), p.subsep, s.lsp)
					} else {
						format!("%b{}%F{{{prevbg}}}{}{style}{}", k(bg), p.sep, s.lsp)
					}
				},
				(Side::Right, Some(p)) => {
					let w = format!("%b{}{}", k(prevbg), p.fgx);
					if prevbg == bg || (bg.is_empty() && prevbg == "0") {
						format!("{w}{style}{}{}", s.subsep, s.lsp)
					} else {
						format!("{w}%F{{{bg}}}{}{style}{}", s.sep, s.lsp)
					}
				},
			};
			if let (Side::Right, Some(p), Some(last)) = (side, prev, reply.last_mut()) {
				if !p.rsp.is_empty() {
					last.push_str(&p.style);
				}
				last.push_str(&p.rsp);
			}
			reply.push(pre + &r.body);
			prev = Some(s);
			prevbg = bg;
		}
		let Some(p) = prev else {
			return (reply, String::new());
		};
		let tail = match side {
			Side::Left => format!("%b%k%F{{{prevbg}}}{}%b%k%f", p.end),
			Side::Right => {
				let mut tail = format!("{}{}", p.style, p.rsp);
				if p.rsp.contains('%') {
					tail.push_str(&p.style);
				}
				if !p.end.is_empty() {
					let _ = write!(tail, "%k%F{{{prevbg}}}{}{}", p.end, p.style);
				}
				tail.push_str("%b%k%f");
				tail
			},
		};
		(reply, tail)
	}

	/// The frame and the pieces around empty sides (zsh's `_npp_frames`).
	fn frames(&self) -> Frames {
		let piece = |name: &str, only_set: bool| {
			if only_set && self.global(name).is_none() {
				return String::new();
			}
			let mut v = self.icon("", "", name, "");
			if v.contains('%') {
				v.push_str("%b%k%f");
			}
			v
		};
		let sep = self.icon("", "", "LEFT_SEGMENT_SEPARATOR", "");
		let empty_left = self.icon("empty_line", "", "LEFT_PROMPT_LAST_SEGMENT_END_SYMBOL", &sep);
		let end_sep = self.icon("", "", "LEFT_SEGMENT_END_SEPARATOR", "");
		let mut ch = self.icon("", "", "MULTILINE_FIRST_PROMPT_GAP_CHAR", "");
		if ch.is_empty() {
			ch = String::from(" ");
		}
		if ch.chars().count() != 1 || prompt::width(&ch, &self.env()) != 1 {
			ch = String::from(" ");
		}
		let mut style = String::new();
		let bg = self.color("multiline_first_prompt_gap", "", "BACKGROUND", "");
		if !bg.is_empty() {
			let _ = write!(style, "%K{{{bg}}}");
		}
		let fg = self.color("multiline_first_prompt_gap", "", "FOREGROUND", "");
		if !fg.is_empty() {
			let _ = write!(style, "%F{{{fg}}}");
		}
		let gap = if ch != " " || style.contains("%K") {
			format!("{style}{}%b%k%f", prompt::escape(&ch))
		} else {
			String::new()
		};
		Frames {
			prefix: piece("MULTILINE_FIRST_PROMPT_PREFIX", true),
			suffix: piece("MULTILINE_FIRST_PROMPT_SUFFIX", false),
			last: piece("MULTILINE_LAST_PROMPT_PREFIX", true),
			last_suffix: piece("MULTILINE_LAST_PROMPT_SUFFIX", false),
			empty_left,
			empty_right: self
				.str_or("EMPTY_LINE_RIGHT_PROMPT_FIRST_SEGMENT_START_SYMBOL", "")
				.to_owned(),
			end_sep: if end_sep.is_empty() {
				end_sep
			} else {
				end_sep + "%b%k%f"
			},
			gap,
		}
	}
}

/// Whether parameter `key` is `parts` joined by `_` (the parts' case
/// ignored: element names are lower-case).
fn key_is(key: &str, parts: &[&str]) -> bool {
	let mut rest = key;
	for (i, part) in parts.iter().enumerate() {
		if i > 0 {
			let Some(r) = rest.strip_prefix('_') else {
				return false;
			};
			rest = r;
		}
		match rest.get(..part.len()) {
			Some(head) if head.eq_ignore_ascii_case(part) => rest = &rest[part.len()..],
			_ => return false,
		}
	}
	rest.is_empty()
}

/// A color as p10k writes it into `%F{…}` (zsh's `_npp_tcolor`): numbers
/// with three digits, `#rrggbb` lower-case, names by p10k's table, empty
/// for none.
pub(super) fn tcolor(v: &str) -> String {
	if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
		format!("{v:0>3}")
	} else if v.starts_with('#') && v.len() > 1 && v[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
		v.to_ascii_lowercase()
	} else {
		icons::color(v)
			.map(|n| format!("{n:03}"))
			.unwrap_or_default()
	}
}

/// The color p10k's form `v` ([`tcolor`]) names.
pub(super) fn color(v: &str) -> Color {
	if let Some(hex) = v.strip_prefix('#')
		&& let Ok(n) = u32::from_str_radix(hex, 16)
	{
		let [_, r, g, b] = n.to_be_bytes();
		return Color::Rgb(Rgb8::new(r, g, b));
	}
	v.parse::<u8>().map_or(Color::Default, Color::Indexed)
}

/// `text` without backgrounds: a block's shape is its background.
fn unfilled(text: StyledText) -> StyledText {
	let mut out = StyledText::default();
	let runs = text
		.0
		.into_iter()
		.map(|run| StyledRun { bg: Color::Default, ..run });
	prompt::append(&mut out, StyledText(runs.collect()));
	out
}

/// `%K{bg}`, or `%k` without a color.
pub(super) fn k(bg: &str) -> String {
	if bg.is_empty() {
		String::from("%k")
	} else {
		format!("%K{{{bg}}}")
	}
}

/// `%F{fg}`, or `%f` without a color.
pub(super) fn f(fg: &str) -> String {
	if fg.is_empty() {
		String::from("%f")
	} else {
		format!("%F{{{fg}}}")
	}
}
