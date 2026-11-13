//! Tern's own widgets in the bar, one module each: the styles a widget
//! offers (`STYLES`, [`StyleDef`]s, its default first) and what it shows in
//! each (`face`, from the same [`Cx`] the cards read).
//!
//! A skin draws through the generic faces ([`Face::Meter`] and the pane
//! faces, [`generic`]) or through its own elements ([`Face::Tree`],
//! [`super::tree::El`]), which its sheet styles: `styles/skins/<widget>.css`,
//! scoped to `.wg[data-widget='<id>']` (and `[data-style='<word>']`), its
//! classes prefixed `wg-<widget>-`. The bar, the editor's previews, the copy a
//! drag lifts and the widget menu's style previews all draw what `face` says.

mod agents;
mod clock;
mod cpu;
mod cwd;
mod disk;
mod git;
mod gpu;
mod lines;
mod load;
mod memory;
mod network;
mod run;
mod size;
mod status;
mod usage;
mod version;

pub use super::{draw::Face, face::Cx};
use crate::widgets::{Builtin, Kind, Placed, Style, StyleDef};

/// The styles widget `kind` offers, its default first (none for a
/// plugin's: its declaration lists them).
pub const fn styles(kind: Kind<'_>) -> &'static [StyleDef] {
	match kind {
		Kind::Builtin(b) => match b {
			Builtin::Cwd => cwd::STYLES,
			Builtin::Git => git::STYLES,
			Builtin::Run => run::STYLES,
			Builtin::Lines => lines::STYLES,
			Builtin::Size => size::STYLES,
			Builtin::Status => status::STYLES,
			Builtin::Cpu => cpu::STYLES,
			Builtin::Memory => memory::STYLES,
			Builtin::Gpu => gpu::STYLES,
			Builtin::Disk => disk::STYLES,
			Builtin::Network => network::STYLES,
			Builtin::Load => load::STYLES,
			Builtin::Agents => agents::STYLES,
			Builtin::Clock => clock::STYLES,
			Builtin::Version => version::STYLES,
			Builtin::Spacer => &[],
		},
		Kind::Usage(_) => usage::STYLES,
		Kind::Plugin { .. } => &[],
	}
}

/// What Tern's widget `placed` shows, in its style; `None` for a plugin's
/// widget or an id this build doesn't know.
pub fn face(cx: &Cx<'_>, placed: &Placed) -> Option<Face> {
	let kind = placed.kind()?;
	let style = placed.style_in(styles(kind)).word;
	Some(match kind {
		Kind::Builtin(b) => match b {
			Builtin::Cwd => cwd::face(cx, style),
			Builtin::Git => git::face(cx, style),
			Builtin::Run => run::face(cx, style),
			Builtin::Lines => lines::face(cx, style),
			Builtin::Size => size::face(cx, style),
			Builtin::Status => status::face(cx, style),
			Builtin::Cpu => cpu::face(cx, style),
			Builtin::Memory => memory::face(cx, style),
			Builtin::Gpu => gpu::face(cx, style),
			Builtin::Disk => disk::face(cx, style),
			Builtin::Network => network::face(cx, style),
			Builtin::Load => load::face(cx, style),
			Builtin::Agents => agents::face(cx, style),
			Builtin::Clock => clock::face(cx, style),
			Builtin::Version => version::face(cx, style),
			Builtin::Spacer => Face::Spacer,
		},
		Kind::Usage(provider) => usage::face(cx, provider, style),
		Kind::Plugin { .. } => return None,
	})
}

/// Builtin `b`'s generic face in style `style` (a generic [`Style`]'s
/// word, else text): its meter, or its pane face (`super::face`).
pub fn generic(cx: &Cx<'_>, b: Builtin, style: &str) -> Face {
	super::face::builtin(cx, b, generic_style(style))
}

/// The generic [`Style`] named `style`, else text.
pub fn generic_style(style: &str) -> Style {
	Style::from_word(style).unwrap_or(Style::Text)
}
