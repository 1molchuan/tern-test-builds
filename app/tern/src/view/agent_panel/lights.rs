//! The colors of agents' status lights: in the navigator and on the tabs'
//! icons, one per state. `agent-panel.css` has the defaults, one pair per
//! state for light and dark; a color the user chose (Settings › Agents ›
//! Status lights) stands in for its pair as `--ag-<state>` on `<html>`.

use stencil_i18n::tr;

use super::super::Tern;
use crate::settings::agents::Light;

/// A light's name in Settings.
pub(in crate::view) fn label(light: Light) -> std::borrow::Cow<'static, str> {
	match light {
		Light::Working => tr!("stage.standing.working"),
		Light::Waiting => tr!("stage.standing.needs_you"),
		Light::Done => tr!("stage.standing.done"),
		Light::Failed => tr!("stage.standing.failed"),
		Light::Idle => tr!("stage.standing.idle"),
	}
}

/// Gives the page the colors chosen.
pub(in crate::view) fn sync(app: &mut Tern) {
	let chosen = Light::ALL.map(|light| app.session.settings.agents.light(light));
	let html = app.ui.root();
	app.ui.memo::<Light, _>(html, chosen.clone(), |doc, html| {
		let mut style = doc.style(html);
		for (light, color) in Light::ALL.into_iter().zip(&chosen) {
			match color {
				Some(color) => style.var(light.var(), color),
				None => style.clear_var(light.var()),
			};
		}
	});
}
