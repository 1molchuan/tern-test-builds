//! Command sets: who runs a scenario or control line, by its first word.
//!
//! Every line a driver runs starts with a word one [`CommandSet`] owns: the
//! runtime's control commands ([`CONTROL`]: inspection and driver commands,
//! control lines only) and scenario commands ([`SCENARIO`]), the sets the
//! app's extensions contribute
//! ([`Extension::commands`](stencil_window::Extension::commands): the
//! devtools' own `devtools`), and the app's world commands
//! ([`Harness::World`]). [`Commands`]
//! maps each word to its set once, so scenario files and control lines
//! dispatch the same way: one lookup of the head word, then that set alone
//! reads the line, its errors never shadowing another set's words. Two sets
//! claiming one word is an error ([`Collision`]); an app's set panics with
//! it at start ([`Commands::of`]).

use std::collections::HashMap;

use stencil_window::grammar::{CommandSet, Form, Grammar};

use crate::Harness;

/// The runtime's inspection and driver commands: control lines (`ctl`,
/// `serve`, a window's `--control`) run them; scenario files do not.
pub const CONTROL: CommandSet = CommandSet::new("control", &[
	Form::text(
		"dump",
		"[SEL]",
		"every element's path, box and computed geometry (only SEL's matches with one)",
	),
	Form::text(
		"tree",
		"[SEL]",
		"the visible element tree, or SEL's visible matches with their text, values and focus",
	),
	Form::text("pick", "X Y", "the element at a viewport point"),
	Form::text("state", "", "the app's own state JSON"),
	Form::text(
		"stats",
		"",
		"clocks, frames, document size, viewport, pointer, cursor, what keeps frames coming and the \
		 renderer's GPU memory (`gpu`, bytes, the largest fragment canvases by element)",
	),
	Form::text("layers", "", "the last frame's compositing layers in paint order"),
	Form::text("menus", "", "the native menus: menu bar, Dock menu, tray and any open context menu"),
	Form::text(
		"css",
		"[reload [DIR]|NAME [PATH]]",
		"restyle without a rebuild: reload reads every sheet's file again (the workspace's CSS, \
		 found from DIR up, by default the app's cwd) and swaps in those that changed; PATH's CSS \
		 replaces sheet NAME in place (a new NAME goes last), NAME alone drops it, bare lists the \
		 sheets and their files",
	),
	Form::text(
		"perf",
		"[on|off|reset|mark|since]",
		"frame timing: the summary, start, stop or restart it; since: the frames after `perf mark` \
		 (`settled`: those up to the first that asked for no other)",
	),
	Form::text(
		"trace",
		"[start [DIRECTIVES]|stop]",
		"a Chrome trace of the process's spans and events, for ui.perfetto.dev: start one (default \
		 every stencil_* span), stop it (its path, entries and size), bare: the one recording",
	),
	Form::text("resize", "W H", "the viewport or window content, without a settle"),
	Form::text(
		"quit",
		"",
		"stop `serve`, or end the app: every window closes, the endpoint goes and the process exits",
	),
]);

/// The runtime's scenario commands, the same in every app
/// ([`crate::scenario::Op`]; `tools/ref/scenario.ts` shares the harness's).
pub const SCENARIO: CommandSet = CommandSet::new("scenario", &[
	Form::text("size", "W H [SCALE]", "the viewport in CSS px (and the device scale)"),
	Form::text("wait", "MS", "let app time pass"),
	Form::text(
		"estimate-frame-costs",
		"",
		"use reproducible estimates for headless DevTools timing; `perf on` still measures real \
		 frames",
	),
	Form::text("move", "X Y", "move the pointer"),
	Form::text("down", "[X Y]", "press the primary button (moving there first)"),
	Form::text("up", "[X Y]", "release the primary button (moving there first)"),
	Form::text(
		"click",
		"X Y|SEL [right|middle] [ctrl] [meta] [alt] [shift]",
		"click at a point or the center of the first match, with a button and held modifiers",
	),
	Form::text("dblclick", "X Y|SEL [OPTIONS]", "double-click, as click"),
	Form::text("hover", "SEL", "move the pointer to the first match's center"),
	Form::text(
		"wheel",
		"DX DY [OPTIONS]",
		"wheel or trackpad scroll at the pointer (modifiers, phases, `lines`)",
	),
	Form::text("pinch", "X Y SCALE [steps N]", "a phased trackpad pinch anchored there"),
	Form::text("rotate", "X Y DEGREES [steps N]", "a phased trackpad rotation (clockwise)"),
	Form::text("smart-magnify", "X Y", "a two-finger double tap"),
	Form::text(
		"swipe",
		"left|right|up|down [X Y] [discrete|fingers] [to P] [hold]",
		"a two-finger scroll gesture, a three-finger swipe or fingers moving together",
	),
	Form::text("force-click", "X Y|SEL", "press, Force Touch pressure stages 1, 2, 1, release"),
	Form::text("touch", "down|move|up ID X Y [steps N] | cancel ID", "finger ID on a touch screen"),
	Form::text("key", "COMBO", "press and release a key combo (`Meta+k`, `Escape`)"),
	Form::text("keydown", "COMBO", "key down only"),
	Form::text("keyup", "COMBO", "key up only"),
	Form::text("type", "\"TEXT\"", "type text into the focused element"),
	Form::text("preedit", "\"TEXT\"", "IME composition text (empty ends it)"),
	Form::text("commit", "\"TEXT\" [COMBO]", "IME-committed text, maybe as a key goes down"),
	Form::text(
		"select-text",
		"ANCHOR FOCUS",
		"the text system selects bytes of the focused field's text (a keyboard's correction)",
	),
	Form::text("window-focus", "on|off", "the window becomes, or stops being, the key window"),
	Form::text("appearance", "light|dark", "the system appearance every document follows"),
	Form::text("reduce-motion", "on|off", "the system Reduce Motion setting"),
	Form::text(
		"battery",
		"on|off",
		"the machine runs on battery: endless animations sample at half rate (motion 30 Hz, \
		 repaints 15 Hz)",
	),
	#[cfg(feature = "reduce-transparency")]
	Form::text("reduce-transparency", "on|off", "the system Reduce Transparency setting"),
	Form::text("increase-contrast", "on|off", "the system Increase Contrast setting"),
	Form::text(
		"differentiate-without-color",
		"on|off",
		"the system Differentiate Without Color setting",
	),
	Form::text("freeze-anims", "", "stop the document timeline (no timers fire)"),
	Form::text("thaw", "", "undo `freeze-anims`"),
	Form::text(
		"motion-at",
		"MS",
		"stop the timeline with every running animation MS into its run; headless, the app clock \
		 and timers first move to MS past the last input (style motion held)",
	),
	Form::text(
		"advance",
		"MS",
		"stop the timeline, then move the app clock and its timers MS on while style motion holds \
		 still (headless)",
	),
	Form::text(
		"shot",
		"NAME",
		"capture the target document: NAME.png and its layout JSON; a running timeline first lets \
		 finite motion ending within 2 s finish",
	),
	Form::text(
		"record",
		"start NAME [fps N] [speed X] | speed X | stop",
		"film the target document into NAME.mp4 (headless)",
	),
	Form::text("target", "NAME", "later input and inspection go to another document (`main`)"),
	Form::text("menu", "ID", "choose an enabled menu action of the target document"),
	Form::text("menu-close", "", "dismiss the open context menu"),
	Form::text(
		"a11y",
		"[ACTION SEL [VALUE]]",
		"bare: the accessibility tree (control lines); else an assistive-technology action on the \
		 first match",
	),
	Form::text(
		"drop",
		"X Y|SEL [file PATH]... [text \"T\"] [url U]... [copy|move|link] [hold]",
		"a system drag from another app enters there and drops",
	),
	Form::text("drag-end", "[copy|move|link|none]", "the system ends the document's drag out"),
	Form::text(
		"clipboard",
		"[text \"T\"] [html \"H\"] [file PATH]... [flavor TYPE PATH]... | clear",
		"the clipboard holds exactly those flavors",
	),
]);

/// Who runs a line, by its first word ([`Commands::owner`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
	/// The runtime's control commands ([`CONTROL`]).
	Control,
	/// The runtime's scenario commands ([`SCENARIO`]).
	Scenario,
	/// The extension whose set has this name
	/// ([`Extension::commands`](stencil_window::Extension::commands)).
	Extension(&'static str),
	/// The app's world commands ([`Harness::World`]).
	World,
}

/// Two command sets claim one word ([`Commands::new`]).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the command sets `{first}` and `{second}` both claim the word `{head}`")]
pub struct Collision {
	/// The word.
	pub head:   &'static str,
	/// The set that claimed it first.
	pub first:  &'static str,
	/// The set that claimed it again.
	pub second: &'static str,
}

/// Every command set a driver of one app runs and the owner of each word
/// (see the [module docs](self)).
#[derive(Clone, Debug)]
pub struct Commands {
	/// The sets in help order: the runtime's, the extensions', the app's.
	sets:  Vec<(Owner, CommandSet)>,
	/// Each word's owner.
	heads: HashMap<&'static str, Owner>,
}

impl Commands {
	/// The runtime's sets, then `extensions`' and the app's `world`.
	///
	/// # Errors
	/// Two sets claim one word.
	pub fn new(
		extensions: impl IntoIterator<Item = CommandSet>,
		world: CommandSet,
	) -> Result<Self, Collision> {
		let mut sets = vec![(Owner::Control, CONTROL), (Owner::Scenario, SCENARIO)];
		sets.extend(
			extensions
				.into_iter()
				.map(|set| (Owner::Extension(set.name), set)),
		);
		sets.push((Owner::World, world));
		let mut heads: HashMap<&'static str, (Owner, &'static str)> = HashMap::new();
		for (owner, set) in &sets {
			for head in set.heads() {
				if let Some((_, first)) = heads.insert(head, (*owner, set.name)) {
					return Err(Collision { head, first, second: set.name });
				}
			}
		}
		let heads = heads
			.into_iter()
			.map(|(head, (owner, _))| (head, owner))
			.collect();
		Ok(Self { sets, heads })
	}

	/// The runtime's sets alone: a window other than an app's runs only
	/// those.
	pub fn runtime() -> Self {
		Self::new(std::iter::empty(), CommandSet::new("world", &[]))
			.expect("the runtime's sets are disjoint")
	}

	/// The runtime's sets and world commands `W`, without extensions: what
	/// reads an app's scenarios where no app runs (tests).
	///
	/// # Panics
	/// `W` claims one of the runtime's words.
	pub fn world<W: Grammar>() -> Self {
		Self::new(std::iter::empty(), CommandSet::new("world", W::FORMS))
			.unwrap_or_else(|collision| panic!("{collision}"))
	}

	/// App `A`'s: its extensions' sets
	/// ([`App::extensions`](stencil_window::App::extensions)) and its world
	/// commands ([`Harness::World`]), named after the app.
	///
	/// # Panics
	/// Two sets claim one word: the message names the word and both sets.
	pub fn of<A: Harness>() -> Self {
		let extensions = A::extensions::<A>().commands();
		let world = CommandSet::new(A::NAME, <A::World as Grammar>::FORMS);
		Self::new(extensions, world).unwrap_or_else(|collision| panic!("{collision}"))
	}

	/// The set that owns `head`; `None` for a word no set has.
	pub fn owner(&self, head: &str) -> Option<Owner> {
		self.heads.get(head).copied()
	}

	/// Every set in help order: the runtime's, the extensions', the app's.
	pub fn sets(&self) -> impl Iterator<Item = (Owner, CommandSet)> + '_ {
		self.sets.iter().copied()
	}
}

#[cfg(test)]
mod tests {
	use stencil_window::grammar::{Args, tokenize};

	use super::*;
	use crate::{control::Control, scenario::Op};

	/// The devtools' set as an extension contributes it.
	const DEVTOOLS: CommandSet =
		CommandSet::new("devtools", &[Form::text("devtools", "[open|close]", "the devtools")]);

	#[test]
	fn every_word_belongs_to_the_set_that_reads_it() {
		let commands = Commands::new(
			[DEVTOOLS],
			CommandSet::new(
				"app",
				Vec::leak(vec![Form::text("resize-pane", "<dir>", "resizes a pane")]),
			),
		)
		.expect("disjoint sets");
		assert_eq!(commands.owner("dump"), Some(Owner::Control));
		assert_eq!(commands.owner("resize"), Some(Owner::Control));
		assert_eq!(commands.owner("click"), Some(Owner::Scenario));
		assert_eq!(commands.owner("a11y"), Some(Owner::Scenario));
		assert_eq!(commands.owner("devtools"), Some(Owner::Extension("devtools")));
		assert_eq!(commands.owner("resize-pane"), Some(Owner::World));
		assert_eq!(commands.owner("nope"), None);
		for head in CONTROL.heads() {
			assert!(Control::parse(head).is_some(), "`{head}` is a control command");
		}
		for head in SCENARIO.heads() {
			let tokens = tokenize(head).expect("a word");
			let a = Args::new(&tokens).expect("a head");
			assert!(Op::parse(&a) != Ok(None), "`{head}` is a scenario command");
		}
	}

	#[test]
	fn a_word_two_sets_claim_is_rejected_naming_both() {
		let world =
			CommandSet::new("app", Vec::leak(vec![Form::text("resize", "<dir>", "resizes a pane")]));
		assert_eq!(
			Commands::new([DEVTOOLS], world).map(|_| ()),
			Err(Collision { head: "resize", first: "control", second: "app" })
		);
		let twice = CommandSet::new("other", Vec::leak(vec![Form::text("devtools", "", "again")]));
		let error = Commands::new([DEVTOOLS, twice], CommandSet::new("app", &[]))
			.expect_err("two extensions claim `devtools`");
		assert_eq!(
			error.to_string(),
			"the command sets `devtools` and `other` both claim the word `devtools`"
		);
	}
}
