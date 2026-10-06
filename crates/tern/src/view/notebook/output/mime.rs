//! Which representation of a MIME bundle an output shows: Jupyter's
//! rendermime order, with the two things Tern cannot run (widgets, and
//! JavaScript while interactive HTML is off) passed over for the next one.

use stencil_notebook::MimeBundle;

/// `ipywidgets` views: they need the kernel's widget comms.
pub const WIDGET: &str = "application/vnd.jupyter.widget-view+json";
/// Code for the page's `element`.
pub const JAVASCRIPT: &str = "application/javascript";
/// An HTML fragment.
pub const HTML: &str = "text/html";
/// Markdown.
pub const MARKDOWN: &str = "text/markdown";
/// TeX math.
pub const LATEX: &str = "text/latex";
/// An SVG document.
pub const SVG: &str = "image/svg+xml";
/// A PNG (base64).
pub const PNG: &str = "image/png";
/// A JPEG (base64).
pub const JPEG: &str = "image/jpeg";
/// A GIF (base64).
pub const GIF: &str = "image/gif";
/// A WebP (base64).
pub const WEBP: &str = "image/webp";
/// A BMP (base64).
pub const BMP: &str = "image/bmp";
/// JSON data.
pub const JSON: &str = "application/json";
/// A PDF (base64).
pub const PDF: &str = "application/pdf";
/// Plain text, ANSI colored.
pub const PLAIN: &str = "text/plain";

/// The representations Tern renders, most preferred first (Jupyter's
/// default rendermime ranks).
pub const ORDER: [&str; 14] =
	[WIDGET, JAVASCRIPT, HTML, MARKDOWN, LATEX, SVG, PNG, JPEG, GIF, WEBP, BMP, JSON, PDF, PLAIN];

/// How a chosen representation renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// JavaScript run in a web view page.
	Javascript,
	/// HTML: native DOM, or a web view when it carries scripts and
	/// interactive HTML is on.
	Html,
	/// Markdown through the kit's view.
	Markdown,
	/// TeX math through the kit's markdown view.
	Latex,
	/// SVG commands parsed and retained off the UI thread.
	Svg,
	/// A raster image decoded off the UI thread.
	Raster,
	/// A collapsible JSON tree.
	Json,
	/// A PDF: a chip with Save….
	Pdf,
	/// Text with ANSI colors.
	Plain,
}

/// What an output shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
	/// One representation.
	Show {
		/// Its MIME type, as the bundle names it.
		mime:   String,
		/// How it renders.
		kind:   Kind,
		/// A widget view was passed over for it (a notice says so).
		widget: bool,
	},
	/// Nothing Tern renders: the bundle's MIME types, for a notice.
	Unsupported(Vec<String>),
}

/// The representation of `bundle` to show; `interactive`: interactive HTML
/// is on (JavaScript runs in a web view).
///
/// Types outside [`ORDER`] still show when their family does: other `text/*`
/// as plain text, other `*+json` as a JSON tree.
pub fn choose(bundle: &MimeBundle, interactive: bool) -> Choice {
	let has = |mime: &str| bundle.0.contains_key(mime);
	let widget = has(WIDGET);
	for mime in ORDER {
		let kind = match mime {
			WIDGET => continue,
			JAVASCRIPT if !interactive => continue,
			JAVASCRIPT => Kind::Javascript,
			HTML => Kind::Html,
			MARKDOWN => Kind::Markdown,
			LATEX => Kind::Latex,
			SVG => Kind::Svg,
			PNG | JPEG | GIF | WEBP | BMP => Kind::Raster,
			JSON => Kind::Json,
			PDF => Kind::Pdf,
			_ => Kind::Plain,
		};
		if has(mime) {
			return Choice::Show { mime: mime.to_owned(), kind, widget };
		}
	}
	let other = |pick: fn(&str) -> bool, kind: Kind| {
		bundle
			.0
			.keys()
			.find(|m| pick(m))
			.map(|m| Choice::Show { mime: m.clone(), kind, widget })
	};
	other(|m| m.starts_with("text/"), Kind::Plain)
		.or_else(|| other(|m| m.ends_with("+json") && m != WIDGET, Kind::Json))
		.unwrap_or_else(|| Choice::Unsupported(bundle.0.keys().cloned().collect()))
}

#[cfg(test)]
mod tests {
	use serde_json::Value;

	use super::*;

	fn bundle(mimes: &[&str]) -> MimeBundle {
		MimeBundle(
			mimes
				.iter()
				.map(|m| ((*m).to_owned(), Value::from("x")))
				.collect(),
		)
	}

	fn shown(mimes: &[&str], interactive: bool) -> (String, Kind, bool) {
		match choose(&bundle(mimes), interactive) {
			Choice::Show { mime, kind, widget } => (mime, kind, widget),
			Choice::Unsupported(m) => panic!("nothing chosen from {m:?}"),
		}
	}

	#[test]
	fn richest_representation_wins() {
		assert_eq!(shown(&[PLAIN, HTML, PNG], true).0, HTML);
		assert_eq!(shown(&[PLAIN, PNG, SVG], true).0, SVG);
		assert_eq!(shown(&[PLAIN, JPEG, PNG], true).0, PNG);
		assert_eq!(shown(&[PLAIN, LATEX, MARKDOWN], true).0, MARKDOWN);
		assert_eq!(shown(&[PLAIN, JSON], true), (JSON.to_owned(), Kind::Json, false));
		assert_eq!(shown(&[PLAIN, PDF], true).0, PDF);
		assert_eq!(shown(&[PLAIN], false), (PLAIN.to_owned(), Kind::Plain, false));
	}

	#[test]
	fn javascript_needs_interactive_html() {
		assert_eq!(shown(&[PLAIN, JAVASCRIPT, HTML], true).1, Kind::Javascript);
		assert_eq!(shown(&[PLAIN, JAVASCRIPT, HTML], false).1, Kind::Html);
		assert_eq!(shown(&[PLAIN, JAVASCRIPT], false).1, Kind::Plain);
	}

	#[test]
	fn widgets_fall_back_and_say_so() {
		assert_eq!(shown(&[WIDGET, PLAIN], true), (PLAIN.to_owned(), Kind::Plain, true));
		assert_eq!(shown(&[WIDGET, HTML, PLAIN], false).0, HTML);
		assert_eq!(choose(&bundle(&[WIDGET]), true), Choice::Unsupported(vec![WIDGET.to_owned()]));
	}

	#[test]
	fn families_outside_the_order() {
		assert_eq!(shown(&["text/csv"], true).1, Kind::Plain);
		assert_eq!(shown(&["application/vnd.plotly.v1+json"], true).1, Kind::Json);
		assert_eq!(
			choose(&bundle(&["application/x-thing"]), true),
			Choice::Unsupported(vec!["application/x-thing".to_owned()])
		);
	}
}
