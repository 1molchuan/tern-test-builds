//! World commands for themes, scrolling and copying (see `world`).

use stencil_harness::CommandError;
use stencil_i18n::tr;
use stencil_window::grammar::Grammar;

use super::{Tern, keys, theme_picker};

/// A `QoL` world command.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Qol {
	/// Keeps the named omp theme for its own appearance, or the one given.
	///
	/// A dark theme is kept for dark, a light one for light; the other
	/// appearance keeps its choice. One word is always a name (omp has a
	/// theme called `dark`).
	#[op("theme [{appearance}] {name}")]
	Theme {
		/// The appearance to keep it for; `None`: the theme's own.
		appearance: Option<Appearance>,
		/// The theme's name.
		name:       String,
	},
	/// Opens the theme picker, arrowed to the named theme when given.
	///
	/// The arrowed theme previews live on the window.
	#[op("themes [{name}]")]
	Themes(Option<String>),
	/// Scrolls the focused pane that many lines back (negative: towards the
	/// live end).
	///
	/// It shows the scrollbar. An inline surface (omp's transcript, in every
	/// chat style) scrolls with the pane, by that many rows of pixels, so
	/// `scroll 1000` reaches the top of a long transcript while `scroll -N`
	/// from the live end moves nothing. What scrolls itself (a surface cover
	/// such as `/settings`, an overlay's list) takes the window's `move X Y`
	/// over it, then `wheel DX DY`, instead.
	#[op("scroll {lines}")]
	Scroll(i32),
	/// Copies the focused pane's selection (the copy feedback).
	#[op("copy")]
	Copy,
}

/// The appearance `theme` keeps a theme for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Appearance {
	/// The dark appearance.
	#[op("dark")]
	Dark,
	/// The light appearance.
	#[op("light")]
	Light,
}

impl Qol {
	/// Runs the command.
	pub fn run(&self, app: &mut Tern) -> Result<(), CommandError> {
		match self {
			Self::Theme { appearance, name } => {
				let s = &mut app.session;
				let Some(theme) = s.themes.position(name) else {
					return Err(CommandError::Failed(format!("no theme called {name:?}")));
				};
				let own = s.themes.get(theme).is_some_and(|t| t.dark);
				s.set_theme(appearance.map_or(own, |a| a == Appearance::Dark), theme);
				app.render();
			},
			Self::Themes(name) => {
				app.render();
				theme_picker::open(app);
				if let Some(name) = name
					&& !theme_picker::preview_named(app, name)
				{
					return Err(CommandError::Failed(format!("no theme called {name:?}")));
				}
			},
			Self::Scroll(lines) => {
				let Some(id) = app.session.focus_id() else {
					return Err(CommandError::Failed(tr!("stage.qol.no_pane_has_focus").into_owned()));
				};
				let Tern { ui, session, stage, .. } = app;
				if let (Some(term), Some(handle)) =
					(session.pane_mut(id).and_then(|p| p.term.as_mut()), stage.grid_handle(id))
				{
					handle.with_grid(ui, |grid, ui| grid.scroll_by(ui, term, *lines));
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

#[cfg(test)]
mod tests {
	use super::{Appearance, Qol};

	#[test]
	fn theme_names_its_appearance_only_with_two_words() {
		let theme = |line: &str| line.parse::<Qol>();
		// omp has a theme called "dark": one word is always a name.
		assert_eq!(theme("theme dark"), Ok(Qol::Theme { appearance: None, name: "dark".into() }));
		assert_eq!(
			theme("theme light dark-nord"),
			Ok(Qol::Theme { appearance: Some(Appearance::Light), name: "dark-nord".into() })
		);
		assert!(theme("theme dim dark-nord").is_err());
		assert!(theme("theme").is_err());
		for command in [Qol::Theme { appearance: None, name: "dark".into() }, Qol::Theme {
			appearance: Some(Appearance::Dark),
			name:       "light".into(),
		}] {
			assert_eq!(theme(&command.to_string()), Ok(command));
		}
	}
}
