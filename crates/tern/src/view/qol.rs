//! World commands for themes, scrolling and copying (see `world`):
//!
//! - `theme [dark|light] "<name>"`: keep the named omp theme as the choice for
//!   its own appearance (a dark theme for dark, a light one for light), or for
//!   the appearance given; the other appearance keeps its choice.
//! - `themes ["<name>"]`: open the theme picker, arrowed to `<name>` when given
//!   (its live preview on the window).
//! - `scroll <lines>`: scroll the focused pane that many lines back into its
//!   scrollback, towards the top (negative: towards the live end), which shows
//!   the scrollbar. An inline surface (omp's transcript, in every chat style)
//!   scrolls with the pane, by `<lines>` rows of pixels, so `scroll 1000`
//!   reaches the top of a long transcript while `scroll -N` from the live end
//!   moves nothing. What scrolls itself (a surface cover such as `/settings`,
//!   an overlay's list) takes the window's `move X Y` over it, then `wheel DX
//!   DY`, instead.
//! - `copy`: copy the focused pane's selection (the copy feedback).

use std::fmt;

use stencil_window::CommandError;

use super::{Tern, keys, theme_picker};

/// A `QoL` world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Qol {
	/// `theme [dark|light] "<name>"`.
	Theme {
		/// The appearance to keep it for (`true`: dark); `None`: the theme's own.
		dark: Option<bool>,
		/// The theme's name.
		name: String,
	},
	/// `themes ["<name>"]`.
	Themes(String),
	/// `scroll <lines>`.
	Scroll(i32),
	/// `copy`.
	Copy,
}

impl Qol {
	/// The command `head` with argument words `words`, if `head` is one of
	/// these.
	pub fn parse(head: &str, words: &[&str]) -> Option<Result<Self, String>> {
		let text = match words {
			[word] => word.trim(),
			_ => "",
		};
		Some(match (head, words) {
			("theme", [name]) if !name.trim().is_empty() => {
				Ok(Self::Theme { dark: None, name: name.trim().to_owned() })
			},
			("theme", [appearance @ ("dark" | "light"), name]) if !name.trim().is_empty() => {
				Ok(Self::Theme { dark: Some(*appearance == "dark"), name: name.trim().to_owned() })
			},
			("theme", _) => Err(String::from("theme takes [dark|light] and a theme name")),
			("themes", _) => Ok(Self::Themes(text.to_owned())),
			("scroll", _) => text
				.parse()
				.map(Self::Scroll)
				.map_err(|_| String::from("scroll takes a line count")),
			("copy", _) => Ok(Self::Copy),
			_ => return None,
		})
	}

	/// Runs the command.
	pub fn run(&self, app: &mut Tern) -> Result<(), CommandError> {
		match self {
			Self::Theme { dark, name } => {
				let s = &mut app.session;
				let Some(theme) = s.themes.position(name) else {
					return Err(CommandError::Failed(format!("no theme called {name:?}")));
				};
				let own = s.themes.get(theme).is_some_and(|t| t.dark);
				s.set_theme(dark.unwrap_or(own), theme);
				app.render();
			},
			Self::Themes(name) => {
				app.render();
				theme_picker::open(app);
				if !name.is_empty() && !theme_picker::preview_named(app, name) {
					return Err(CommandError::Failed(format!("no theme called {name:?}")));
				}
			},
			Self::Scroll(lines) => {
				let Some(id) = app.session.focus_id() else {
					return Err(CommandError::Failed(String::from("no pane has focus")));
				};
				let Tern { ui, session, stage, .. } = app;
				if let (Some(term), Some(grid)) =
					(session.pane_mut(id).and_then(|p| p.term.as_mut()), stage.grid_mut(id))
				{
					grid.scroll_by(ui, term, *lines);
				}
			},
			Self::Copy => {
				if let Some(id) = app.session.focus_id() {
					keys::copy(app, id);
				}
			},
		}
		Ok(())
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Qol {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Theme { dark: None, name } => write!(f, "theme {name:?}"),
			Self::Theme { dark: Some(dark), name } => {
				write!(f, "theme {} {name:?}", if *dark { "dark" } else { "light" })
			},
			Self::Themes(name) if name.is_empty() => write!(f, "themes"),
			Self::Themes(name) => write!(f, "themes {name:?}"),
			Self::Scroll(lines) => write!(f, "scroll {lines}"),
			Self::Copy => write!(f, "copy"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Qol;

	#[test]
	fn theme_names_its_appearance_only_with_two_words() {
		let theme = |words: &[&str]| Qol::parse("theme", words).unwrap();
		// omp has a theme called "dark": one word is always a name.
		assert_eq!(theme(&["dark"]), Ok(Qol::Theme { dark: None, name: "dark".into() }));
		assert_eq!(
			theme(&["light", "dark-nord"]),
			Ok(Qol::Theme { dark: Some(false), name: "dark-nord".into() })
		);
		assert!(theme(&["dim", "dark-nord"]).is_err());
		assert!(theme(&[]).is_err());
		for command in [Qol::Theme { dark: None, name: "dark".into() }, Qol::Theme {
			dark: Some(true),
			name: "light".into(),
		}] {
			let spelled = command.to_string();
			let words: Vec<&str> = spelled
				.split(' ')
				.skip(1)
				.map(|w| w.trim_matches('"'))
				.collect();
			assert_eq!(theme(&words), Ok(command));
		}
	}
}
