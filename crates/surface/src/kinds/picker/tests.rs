use super::{fit::Toward, *};

#[test]
fn thousands_groups_digits() {
	assert_eq!(thousands(7), "7");
	assert_eq!(thousands(1604), "1,604");
	assert_eq!(thousands(1_000_000), "1,000,000");
}

#[test]
fn compact_numbers() {
	assert_eq!(compact(272_000.0), "272k");
	assert_eq!(compact(1_600_000.0), "1.6M");
	assert_eq!(compact(96.0), "96");
	assert_eq!(compact(0.5), "0.5");
}

/// A range list as `(start, end)` pairs.
fn pairs(v: &[Range<usize>]) -> Vec<(usize, usize)> {
	v.iter().map(|r| (r.start, r.end)).collect()
}

#[test]
fn utf16_hits_map_to_chars() {
	// "é" is one UTF-16 unit, "𝄞" two.
	assert_eq!(pairs(&utf16_to_chars("a𝄞bc", &[(3, 5)])), [(2, 4)]);
	assert_eq!(pairs(&utf16_to_chars("sonnet", &[(0, 2), (2, 4)])), [(0, 4)]);
	assert!(utf16_to_chars("abc", &[(5, 9)]).is_empty());
}

#[test]
fn text_columns_grow_into_the_room_the_label_leaves() {
	let col = |id: &str, fmt: Fmt, priority: f64| Column {
		id: id.to_owned(),
		head: String::new(),
		fmt,
		priority,
		width: fmt.width(),
		natural: fmt.width(),
	};
	let mut cols = vec![col("model", Fmt::Text, 2.0), col("thinking", Fmt::Dim, 1.0)];
	let items: HashMap<_, _> =
		[("role:smol", "anthropic/claude-haiku-4-5"), ("role:tiny", "auto → x")]
			.into_iter()
			.filter_map(|(id, model)| {
				Item::read(&json!({ "id": id, "label": "R", "facts": { "model": model } }), 0.0)
			})
			.collect();
	measure_columns(&mut cols, &items);
	let natural = fact_px("anthropic/claude-haiku-4-5");
	assert_eq!(cols[0].natural, natural);
	// Room for the whole model: no cut.
	assert_eq!(fit_columns(&cols, 700.0, LABEL_MIN), (vec![natural, 64.0], 0));
	// Less room: the model narrows (not under its default) before any hides.
	let (widths, hidden) = fit_columns(&cols, 480.0, LABEL_MIN);
	assert_eq!(hidden, 0);
	assert!(widths[0] > 96.0 && widths[0] < natural, "{widths:?}");
	assert!((widths[0] + 64.0 + 2.0 * FACT_GAP + LABEL_MIN - 480.0).abs() < 0.01);
	// Too little even at the defaults: the lowest priority hides.
	assert_eq!(fit_columns(&cols, 400.0, LABEL_MIN).1, 0b10);
	// A label line that needs more room than the default hides the
	// lowest priority where the default kept every column.
	assert_eq!(fit_columns(&cols, 460.0, LABEL_MIN).1, 0);
	assert_eq!(fit_columns(&cols, 460.0, 300.0).1, 0b10);
}

#[test]
fn a_composer_sheet_covers_the_composer_when_no_side_has_room() {
	let layer = gfx::Size { w: 900.0, h: 600.0 };
	let at = |y: f32, h: f32, want: f32| {
		Rise::beside(layer, gfx::Rect { x: 40.0, y, w: 820.0, h }, want, None)
	};
	// Docked at the bottom with the transcript above: it rises over it.
	let docked = at(460.0, 120.0, RISE_MAX_H);
	assert_eq!((docked.at, docked.edge, docked.room), (Toward::Above, 148.0, 444.0));
	// High in a fresh session: it drops under it.
	let fresh = at(120.0, 160.0, RISE_MAX_H);
	assert_eq!((fresh.at, fresh.edge, fresh.room), (Toward::Below, 288.0, 304.0));
	// A tall draft leaves 154px below and none above: it covers the
	// composer, rising from inside its bottom edge.
	let tall = at(10.0, 420.0, RISE_MAX_H);
	assert_eq!((tall.at, tall.edge, tall.room, tall.left), (Toward::Over, 178.0, 414.0, 48.0));
	// A short list that fits a short side stays beside the composer.
	assert_eq!(at(176.0, 300.0, 150.0).at, Toward::Above);
	assert_eq!(at(176.0, 300.0, RISE_MAX_H).at, Toward::Over);
}

#[test]
fn caret_anchor_shifts_left_clamped_inside_composer() {
	let layer = gfx::Size { w: 1000.0, h: 600.0 };
	let composer = gfx::Rect { x: 40.0, y: 460.0, w: 820.0, h: 120.0 };
	let base = Rise::beside(layer, composer, RISE_MAX_H, None);
	let max_left = composer.x + composer.w - base.width;
	// Caret near the middle: shifts to caret_x - 16.
	let mid = Rise::beside(layer, composer, RISE_MAX_H, Some(200.0));
	assert_eq!(mid.left, 184.0);
	// Caret near left edge: clamps to composer.x.
	let left = Rise::beside(layer, composer, RISE_MAX_H, Some(45.0));
	assert_eq!(left.left, composer.x);
	// Caret near right edge: clamps to composer.right() - width.
	let right = Rise::beside(layer, composer, RISE_MAX_H, Some(840.0));
	assert_eq!(right.left, max_left);
}

#[test]
fn mono_paths_split_after_the_last_slash() {
	let read = |v| Item::read(&v, 0.0).expect("item").1;
	let item = read(json!({ "id": "a", "label": "groq/openai/gpt-oss-20b", "mono": true }));
	assert_eq!(path_split(&item), Some(("groq/openai/", "gpt-oss-20b")));
	// Sans labels and labels without a slash stay whole.
	assert_eq!(path_split(&read(json!({ "id": "b", "label": "a/b" }))), None);
	assert_eq!(path_split(&read(json!({ "id": "c", "label": "demo", "mono": true }))), None);
}

#[test]
fn hits_split_across_the_path_parts() {
	// "openai/gpt" with hits on "ai/g": the dir keeps "ai/", the name "g".
	let marks = std::iter::once(4..8).collect::<Vec<_>>();
	assert_eq!(pairs(&marks_in(&marks, 0..7)), [(4, 7)]);
	assert_eq!(pairs(&marks_in(&marks, 7..usize::MAX)), [(0, 1)]);
	let early = std::iter::once(0..2).collect::<Vec<_>>();
	assert!(marks_in(&early, 7..usize::MAX).is_empty());
}
