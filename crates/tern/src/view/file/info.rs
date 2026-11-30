//! A phone's `ⓘ` on a file page: what the shown image or model is, as a
//! sheet at its Medium detent (`stencil_editor::FileAction::Info`).
//!
//! An image lists its facts as rows (size, kind, file size, color and
//! depth, frames). A model shows its counts as stat tiles (vertices, faces,
//! triangles, size) over its materials, each with its color swatch and its
//! texture's name or its color.

use stencil_editor::{ImageFacts, ModelDetails, ModelFacts, human_size};
use stencil_ui::{InlineStyle, NodeId, Ui, css::Property as P, ui};

use crate::{
	session::Pane,
	view::{
		Tern,
		phone_sheet::{self, Detent, Row, Spec},
	},
};

/// What the sheet shows.
enum Facts {
	/// An image's rows.
	Image(Vec<(std::borrow::Cow<'static, str>, String)>),
	/// A model's tiles and materials.
	Model(ModelFacts, ModelDetails),
}

/// Opens the facts of file block `id`'s shown view as a sheet: the
/// image's rows, or the model's tiles and materials.
pub(super) fn info(app: &mut Tern, id: u64) {
	let Some(name) = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map(|b| b.file.name().to_owned())
	else {
		return;
	};
	let Some(view) = app.stage.file_mut(id) else {
		return;
	};
	let (sub, facts) = if let Some(f) = view.image_facts() {
		(
			format!("{} × {} · {}", f.width, f.height, human_size(f.bytes)),
			Facts::Image(image_rows(&f)),
		)
	} else if let Some(f) = view.model_facts() {
		let details = view.model_details().unwrap_or_default();
		let sub = format!("{} · {}", f.format, human_size(f.bytes));
		(sub, Facts::Model(f, details))
	} else {
		return;
	};
	let spec = Spec::new(name).sub(sub).at(Detent::Medium).class("fo-info");
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		match facts {
			Facts::Image(rows) => {
				let group = phone_sheet::group(
					ui,
					parts.page,
					&stencil_i18n::tr!("files_carly.file_info.facts"),
				);
				for (label, value) in rows {
					Row::new(label).value(value).mount(ui, group);
				}
			},
			Facts::Model(f, details) => model(ui, parts.page, &f, &details),
		}
	});
}

/// An image's rows: size, kind, file size, then color and depth and the
/// frame count where they apply.
fn image_rows(f: &ImageFacts) -> Vec<(std::borrow::Cow<'static, str>, String)> {
	let mut rows = vec![
		(stencil_i18n::tr!("files_carly.file_info.size"), format!("{} × {}", f.width, f.height)),
		(stencil_i18n::tr!("files_carly.file_info.kind"), f.format.to_owned()),
		(stencil_i18n::tr!("files_carly.file_info.file_size"), human_size(f.bytes)),
	];
	if f.depth > 0 {
		rows.push((
			stencil_i18n::tr!("files_carly.file_info.color"),
			stencil_i18n::tr!(
				"files_carly.file_info.color_depth_bit",
				color = f.color,
				depth = f.depth
			),
		));
	}
	if let Some((_, of)) = f.frame {
		rows.push((stencil_i18n::tr!("files_carly.file_info.frames"), of.to_string()));
	}
	rows
}

/// A model's stat tiles and materials into `page`.
fn model(ui: &mut Ui<Tern>, page: NodeId, f: &ModelFacts, details: &ModelDetails) {
	let tiles = ui!(ui, page => <div class="fo-stats" role="list" aria-label={stencil_i18n::tr!("files_carly.file_info.geometry")}/>).root;
	let thousands = stencil_code::find::thousands;
	let mut stats =
		vec![(thousands(f.vertices), stencil_i18n::tr!("files_carly.file_info.vertices"))];
	if f.faces > 0 {
		stats.push((thousands(f.faces), stencil_i18n::tr!("files_carly.file_info.faces")));
	}
	for (n, label) in [
		(f.triangles, stencil_i18n::tr!("files_carly.file_info.triangles")),
		(f.lines, stencil_i18n::tr!("files_carly.file_info.lines")),
		(f.points, stencil_i18n::tr!("files_carly.file_info.points")),
	] {
		if n > 0 {
			stats.push((thousands(n), label));
		}
	}
	// Four tiles fit a row: the size takes the last.
	stats.truncate(3);
	if let Some(size) = &details.size {
		stats.push((size.replace(" × ", "×"), stencil_i18n::tr!("files_carly.file_info.size_2")));
	}
	let dims = details.size.is_some().then(|| stats.len() - 1);
	for (index, (value, label)) in stats.into_iter().enumerate() {
		let tile = ui!(ui, tiles =>
			<div class="fo-stat" role="listitem">
				<span class="fo-stat-v">{value}</span>
				<span class="fo-stat-l">{label.into_owned()}</span>
			</div>
		)
		.root;
		// Three lengths take a smaller size to fit their tile.
		ui.toggle_class(tile, "fo-dims", dims == Some(index));
	}
	if details.materials.is_empty() {
		return;
	}
	let head = phone_sheet::section(ui, page, &stencil_i18n::tr!("files_carly.file_info.materials"));
	ui!(ui, head => <span class="fo-count">{details.materials.len().to_string()}</span>);
	let group = phone_sheet::group(ui, page, &stencil_i18n::tr!("files_carly.file_info.materials"));
	for m in &details.materials {
		let row = Row::new(m.name.clone())
			.value(m.note.clone())
			.mount(ui, group);
		ui.add_class(row, "fo-mat");
		let sw = ui!(ui, row => <span class="fo-sw" aria-hidden="true"/>).root;
		match m.color {
			Some([r, g, b]) => ui.set_style(
				sw,
				InlineStyle::new().with(
					P::BackgroundColor,
					stencil_color::Rgba::from(stencil_color::Rgba8::new(r, g, b, 255)),
				),
			),
			None => ui.add_class(sw, "none"),
		}
		if let Some(&first) = ui.children(row).first()
			&& first != sw
		{
			ui.insert_before(row, sw, Some(first));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn image_rows_name_color_and_frames_only_where_they_apply() {
		let gif = ImageFacts {
			width: 640,
			height: 427,
			format: "GIF",
			depth: 8,
			color: "RGBA",
			bytes: 12_288,
			frame: Some((2, 12)),
			..ImageFacts::default()
		};
		let labels: Vec<_> = image_rows(&gif).into_iter().map(|(l, _)| l).collect();
		assert_eq!(labels, ["Size", "Kind", "File size", "Color", "Frames"]);
		assert_eq!(image_rows(&gif)[3].1, "RGBA · 8-bit");
		assert_eq!(image_rows(&gif)[4].1, "12");
		// A drawing has no depth or frames.
		let svg = ImageFacts { width: 24, height: 24, format: "SVG", ..ImageFacts::default() };
		assert_eq!(image_rows(&svg).len(), 3);
	}
}
