use std::f64::consts::{PI, TAU};

use glam::DVec2;

use super::*;

fn v(x: f64, y: f64) -> DVec2 {
	DVec2::new(x, y)
}

/// A small deterministic generator for jitter.
struct Jitter(u64);

impl Jitter {
	/// Uniform in `-amount..amount`.
	fn next(&mut self, amount: f64) -> f64 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 7;
		self.0 ^= self.0 << 17;
		((self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) * amount
	}
}

/// `per_edge` samples per edge through `corners`, closed when asked.
fn trace(corners: &[DVec2], closed: bool, per_edge: usize) -> Vec<DVec2> {
	let edges = if closed {
		corners.len()
	} else {
		corners.len() - 1
	};
	let mut points = Vec::new();
	for i in 0..edges {
		let (a, b) = (corners[i], corners[(i + 1) % corners.len()]);
		points.extend((0..per_edge).map(|s| a.lerp(b, s as f64 / per_edge as f64)));
	}
	points.push(if closed {
		corners[0]
	} else {
		corners[corners.len() - 1]
	});
	points
}

fn ellipse(center: DVec2, rx: f64, ry: f64, n: usize) -> Vec<DVec2> {
	(0..=n)
		.map(|i| center + DVec2::from_angle(i as f64 / n as f64 * TAU) * v(rx, ry))
		.collect()
}

/// Each point pushed up to `amount` each way by a hand's tremor: random
/// offsets every few samples, eased between.
fn jittered(points: &[DVec2], amount: f64, seed: u64) -> Vec<DVec2> {
	const EVERY: usize = 4;
	let mut j = Jitter(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
	let knots: Vec<DVec2> = (0..=points.len() / EVERY + 1)
		.map(|_| v(j.next(amount), j.next(amount)))
		.collect();
	points
		.iter()
		.enumerate()
		.map(|(i, &p)| {
			let t = (i % EVERY) as f64 / EVERY as f64;
			let t = t * t * (3.0 - 2.0 * t);
			p + knots[i / EVERY].lerp(knots[i / EVERY + 1], t)
		})
		.collect()
}

fn turned(points: &[DVec2], angle: f64, about: DVec2) -> Vec<DVec2> {
	let r = DVec2::from_angle(angle);
	points
		.iter()
		.map(|&p| about + r.rotate(p - about))
		.collect()
}

fn one(points: &[DVec2]) -> Option<Recognized> {
	recognize(&[points])
}

fn geo(r: &Recognized) -> (Form, f64, f64) {
	match r.kind {
		Kind::Geo { form, w, h } => (form, w, h),
		other => panic!("expected a box figure, got {other:?}"),
	}
}

fn assert_box(r: &Recognized, form: Form, w: f64, h: f64, origin: DVec2) {
	let (f, rw, rh) = geo(r);
	assert_eq!((f, r.rotation), (form, 0.0), "{r:?}");
	assert!((rw - w).abs() < 1e-6 && (rh - h).abs() < 1e-6, "{rw}×{rh}");
	assert!(r.origin.distance(origin) < 1e-6, "{}", r.origin);
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> [DVec2; 4] {
	[v(x, y), v(x + w, y), v(x + w, y + h), v(x, y + h)]
}

#[test]
fn clean_figures() {
	let r = one(&trace(&rect(0.0, 0.0, 120.0, 80.0), true, 10)).unwrap();
	assert_box(&r, Form::Rect, 120.0, 80.0, v(0.0, 0.0));
	assert!(r.score >= CONFIDENCE && r.strokes == 1);

	let diamond = [v(50.0, 0.0), v(100.0, 50.0), v(50.0, 100.0), v(0.0, 50.0)];
	let r = one(&trace(&diamond, true, 10)).unwrap();
	assert_box(&r, Form::Diamond, 100.0, 100.0, v(0.0, 0.0));

	let triangle = [v(50.0, 0.0), v(100.0, 100.0), v(0.0, 100.0)];
	let r = one(&trace(&triangle, true, 10)).unwrap();
	assert_box(&r, Form::Triangle, 100.0, 100.0, v(0.0, 0.0));

	let r = one(&ellipse(v(60.0, 40.0), 60.0, 40.0, 56)).unwrap();
	let (form, w, h) = geo(&r);
	assert_eq!(form, Form::Ellipse);
	assert!((w - 120.0).abs() < 0.5 && (h - 80.0).abs() < 0.5);
	assert!(r.origin.distance(v(0.0, 0.0)) < 0.5 && r.rotation == 0.0);

	let r = one(&trace(&[v(0.0, 10.0), v(100.0, 12.0)], false, 24)).unwrap();
	assert_eq!((r.kind, r.origin), (Kind::Line { end: v(100.0, 2.0) }, v(0.0, 10.0)));

	let arrow = [v(0.0, 50.0), v(100.0, 50.0), v(80.0, 35.0), v(100.0, 50.0), v(80.0, 65.0)];
	let r = one(&trace(&arrow, false, 8)).unwrap();
	assert_eq!(
		(r.kind, r.origin),
		(Kind::Arrow { end: v(100.0, 0.0), double: false }, v(0.0, 50.0)),
		"tail to tip"
	);
}

#[test]
fn an_arrow_drawn_head_first_points_the_same_way() {
	let arrow = [v(80.0, 35.0), v(100.0, 50.0), v(80.0, 65.0), v(100.0, 50.0), v(0.0, 50.0)];
	let r = one(&trace(&arrow, false, 8)).unwrap();
	let Kind::Arrow { end, double: false } = r.kind else {
		panic!("an arrow: {r:?}");
	};
	assert!(
		r.origin.distance(v(0.0, 50.0)) < 1e-9 && (r.origin + end).distance(v(100.0, 50.0)) < 1e-9
	);
}

#[test]
fn jittered_figures() {
	for seed in 1..=12 {
		let jitter = |points: &[DVec2]| jittered(points, 2.5, seed);

		let r = one(&jitter(&trace(&rect(0.0, 0.0, 160.0, 100.0), true, 14))).unwrap();
		let (form, w, h) = geo(&r);
		assert_eq!((form, r.rotation), (Form::Rect, 0.0), "seed {seed}");
		assert!((w - 160.0).abs() < 6.0 && (h - 100.0).abs() < 6.0, "seed {seed}: {w}×{h}");

		let r = one(&jitter(&ellipse(v(0.0, 0.0), 80.0, 50.0, 64))).unwrap();
		assert_eq!(geo(&r).0, Form::Ellipse, "seed {seed}");

		let triangle = [v(60.0, 0.0), v(120.0, 110.0), v(0.0, 110.0)];
		let r = one(&jitter(&trace(&triangle, true, 14))).unwrap();
		assert_eq!((geo(&r).0, r.rotation), (Form::Triangle, 0.0), "seed {seed}");

		let diamond = [v(60.0, 0.0), v(120.0, 60.0), v(60.0, 120.0), v(0.0, 60.0)];
		let r = one(&jitter(&trace(&diamond, true, 14))).unwrap();
		assert_eq!((geo(&r).0, r.rotation), (Form::Diamond, 0.0), "seed {seed}");

		let r = one(&jitter(&trace(&[v(0.0, 0.0), v(200.0, 30.0)], false, 30))).unwrap();
		assert!(matches!(r.kind, Kind::Line { .. }), "seed {seed}: {r:?}");

		let arrow = [v(0.0, 50.0), v(150.0, 50.0), v(125.0, 30.0), v(150.0, 50.0), v(125.0, 70.0)];
		let r = one(&jitter(&trace(&arrow, false, 12))).unwrap();
		let Kind::Arrow { end, double: false } = r.kind else {
			panic!("seed {seed}: an arrow, got {r:?}");
		};
		assert!((r.origin + end).distance(v(150.0, 50.0)) < 5.0, "seed {seed}");
	}
}

/// A sloppy rectangle (±4 px on 350×200), started anywhere
/// along its outline, is a rectangle, not an ellipse.
#[test]
fn sloppy_rectangles_are_rectangles() {
	let corners = rect(0.0, 0.0, 350.0, 200.0);
	let outline = trace(&corners, true, 25);
	for seed in 1..=20 {
		let start = (seed as usize * 37) % (outline.len() - 1);
		let mut points: Vec<DVec2> = outline[start..outline.len() - 1].to_vec();
		points.extend_from_slice(&outline[..=start]);
		let mut j = Jitter(seed * 7919 + 1);
		// Jitter across each edge, as a shaky hand does.
		let points: Vec<DVec2> = points
			.iter()
			.map(|&p| {
				let on_vertical = p.x < 1e-9 || p.x > 350.0 - 1e-9;
				if on_vertical {
					p + v(j.next(4.0), 0.0)
				} else {
					p + v(0.0, j.next(4.0))
				}
			})
			.collect();
		let heuristics = propose(&points).map(|(form, _)| form);
		assert_eq!(heuristics, Some(Form::Rect), "seed {seed} (start {start}): corners alone");
		let r = one(&points).unwrap_or_else(|| panic!("seed {seed} (start {start}) unrecognized"));
		let (form, w, h) = geo(&r);
		assert_eq!((form, r.rotation), (Form::Rect, 0.0), "seed {seed} (start {start})");
		assert!((w - 350.0).abs() < 9.0 && (h - 200.0).abs() < 9.0);
	}
}

/// Closing a figure, a hand runs on past where it started: the end lands
/// somewhere along the first edge (or the first arc), not at the start.
#[test]
fn figures_closed_with_an_overshoot_are_recognized() {
	let corners = rect(0.0, 0.0, 300.0, 180.0);
	// Round once, then on along the top edge for 20%–90% of it.
	for share in [0.2, 0.5, 0.9] {
		let mut points = trace(&corners, true, 30);
		let on = (30.0 * share) as usize;
		points.extend((1..=on).map(|s| corners[0].lerp(corners[1], s as f64 / 30.0)));
		let points = jittered(&points, 3.0, 7);
		let (form, w, h) = geo(&one(&points).expect("an overshot rectangle"));
		assert_eq!(form, Form::Rect, "overshoot {share}");
		assert!((w - 300.0).abs() < 12.0 && (h - 180.0).abs() < 12.0, "{w}×{h}");
	}
	// An ellipse drawn 1.3 times round.
	let n = 120;
	let looped: Vec<DVec2> = (0..=n * 13 / 10)
		.map(|i| v(200.0, 120.0) + DVec2::from_angle(i as f64 / n as f64 * TAU) * v(160.0, 90.0))
		.collect();
	assert_eq!(geo(&one(&jittered(&looped, 3.0, 3)).expect("an ellipse")).0, Form::Ellipse);
	// A triangle that runs on halfway up its first side again.
	let triangle = [v(150.0, 0.0), v(300.0, 220.0), v(0.0, 220.0)];
	let mut points = trace(&triangle, true, 30);
	points.extend((1..=15).map(|s| triangle[0].lerp(triangle[1], s as f64 / 30.0)));
	assert_eq!(geo(&one(&jittered(&points, 3.0, 5)).expect("a triangle")).0, Form::Triangle);
}

#[test]
fn tilted_figures_keep_their_tilt() {
	let tilt = 30.0_f64.to_radians();
	let center = v(500.0, 300.0);
	let square = rect(325.0, 200.0, 350.0, 200.0);
	let points = turned(&jittered(&trace(&square, true, 20), 2.0, 3), tilt, center);
	let r = one(&points).unwrap();
	let (form, w, h) = geo(&r);
	assert_eq!(form, Form::Rect);
	// The long side's direction, up to a half turn.
	let (long, w, h) = if w > h {
		(r.rotation, w, h)
	} else {
		(r.rotation + PI / 2.0, h, w)
	};
	assert!(normalize_angle(2.0 * (long - tilt)).abs() < 4.0_f64.to_radians(), "{}", r.rotation);
	assert!((w - 350.0).abs() < 8.0 && (h - 200.0).abs() < 8.0, "{w}×{h}");
	// The box's center is the drawing's.
	let mid = r.origin + DVec2::from_angle(r.rotation).rotate(v(geo(&r).1, geo(&r).2) / 2.0);
	assert!(mid.distance(center) < 4.0, "{mid}");

	let points = turned(&ellipse(center, 150.0, 60.0, 64), -0.6, center);
	let r = one(&points).unwrap();
	let (form, w, h) = geo(&r);
	assert_eq!(form, Form::Ellipse);
	assert!((w.max(h) - 300.0).abs() < 6.0 && (w.min(h) - 120.0).abs() < 6.0, "{w}×{h}");

	// A circle has no tilt worth keeping.
	let r = one(&jittered(&ellipse(center, 80.0, 80.0, 64), 1.5, 9)).unwrap();
	assert_eq!((geo(&r).0, r.rotation), (Form::Ellipse, 0.0));
}

#[test]
fn an_upside_down_triangle_is_turned_over() {
	let triangle = [v(0.0, 0.0), v(120.0, 0.0), v(60.0, 100.0)];
	let r = one(&trace(&triangle, true, 14)).unwrap();
	let (form, w, h) = geo(&r);
	assert_eq!(form, Form::Triangle);
	assert!((r.rotation.abs() - PI).abs() < 1e-9, "{}", r.rotation);
	assert!((w - 120.0).abs() < 1e-6 && (h - 100.0).abs() < 1e-6);
	// The apex (local top middle) lands on the drawn apex.
	let apex = r.origin + DVec2::from_angle(r.rotation).rotate(v(w / 2.0, 0.0));
	assert!(apex.distance(v(60.0, 100.0)) < 1e-6, "{apex}");
}

#[test]
fn scribbles_and_open_shapes_are_left_alone() {
	let zigzag: Vec<DVec2> = (0..8)
		.map(|i| v(if i % 2 == 0 { 0.0 } else { 100.0 }, 12.0 + 6.0 * f64::from(i)))
		.collect();
	let scribble = trace(&zigzag, false, 6);
	assert!(is_scribble(&scribble));
	assert!(one(&scribble).is_none());

	let noise =
		[v(0.0, 12.0), v(100.0, 20.0), v(15.0, 60.0), v(85.0, 5.0), v(10.0, 40.0), v(100.0, 70.0)];
	assert!(one(&trace(&noise, false, 6)).is_none());

	let l = trace(&[v(0.0, 0.0), v(0.0, 100.0), v(100.0, 100.0)], false, 10);
	assert!(one(&l).is_none());
	let u = trace(&[v(0.0, 0.0), v(0.0, 100.0), v(100.0, 100.0), v(100.0, 0.0)], false, 10);
	assert!(one(&u).is_none(), "a U is not a rectangle");
	let c: Vec<DVec2> = (0..=90)
		.map(|i| v(100.0, 100.0) + DVec2::from_angle(PI * 0.25 + f64::from(i) / 120.0 * TAU) * 80.0)
		.collect();
	assert!(one(&c).is_none(), "a C is not an ellipse");
	assert!(!is_scribble(&l));
	assert!(!is_scribble(&trace(&rect(0.0, 0.0, 100.0, 60.0), true, 10)));
	assert!(one(&[v(0.0, 0.0), v(10.0, 5.0), v(20.0, 0.0), v(30.0, 5.0), v(40.0, 0.0)]).is_none());
}

#[test]
fn two_strokes_make_one_rectangle() {
	let first = trace(&[v(0.0, 0.0), v(0.0, 100.0), v(160.0, 100.0)], false, 12);
	for second in [
		trace(&[v(160.0, 100.0), v(160.0, 0.0), v(0.0, 0.0)], false, 12),
		// Drawn the other way round.
		trace(&[v(0.0, 0.0), v(160.0, 0.0), v(160.0, 100.0)], false, 12),
	] {
		assert!(one(&second).is_none(), "half a rectangle is nothing");
		let r = recognize(&[&first, &second]).unwrap();
		assert_box(&r, Form::Rect, 160.0, 100.0, v(0.0, 0.0));
		assert_eq!(r.strokes, 2);
	}
	// A shape of its own wins over a union that is no better.
	let circle = ellipse(v(400.0, 400.0), 50.0, 50.0, 48);
	let r = recognize(&[&first, &circle]).unwrap();
	assert_eq!((geo(&r).0, r.strokes), (Form::Ellipse, 1));
}

/// How far, on average, the figure `drawn` (page points, clean) and the
/// outline `r` snapped to stray from each other, both ways: small only
/// when the snap has the drawing's form, size, turn and place.
fn strays(r: &Recognized, drawn: &[DVec2]) -> f64 {
	let (form, w, h) = geo(r);
	let back = DVec2::from_angle(-r.rotation);
	let points = drawn.iter().map(|&p| back.rotate(p - r.origin)).collect();
	open::mutual_distance(&Polyline { points, closed: false }, &geom::form_contours(form, w, h))
}

/// `points` moved by `at`.
fn placed(at: DVec2, points: &[DVec2]) -> Vec<DVec2> {
	points.iter().map(|&p| at + p).collect()
}

/// The corners of the hexagon the form draws in a `w`×`h` box.
fn hexagon(w: f64, h: f64) -> Vec<DVec2> {
	let q = (0.25 * w).min(0.29 * h);
	vec![v(q, 0.0), v(w - q, 0.0), v(w, h / 2.0), v(w - q, h), v(q, h), v(0.0, h / 2.0)]
}

/// A parallelogram's corners, its top shifted `lean` right of its bottom
/// (left when negative).
fn parallelogram(w: f64, h: f64, lean: f64) -> Vec<DVec2> {
	let s = lean.abs();
	if lean >= 0.0 {
		vec![v(s, 0.0), v(w, 0.0), v(w - s, h), v(0.0, h)]
	} else {
		vec![v(0.0, 0.0), v(w - s, 0.0), v(w, h), v(s, h)]
	}
}

/// A five-pointed star's outline (ten corners) about `center`, a point
/// straight up when `turn` is zero.
fn star(center: DVec2, radius: f64, turn: f64) -> Vec<DVec2> {
	(0..10)
		.map(|i| {
			let r = if i % 2 == 0 { radius } else { radius * 0.382 };
			center + DVec2::from_angle(turn - PI / 2.0 + f64::from(i) * PI / 5.0) * r
		})
		.collect()
}

/// The five lines a hand draws a star with, point to point.
fn pentagram(center: DVec2, radius: f64, turn: f64) -> Vec<DVec2> {
	[0, 2, 4, 1, 3]
		.map(|i| center + DVec2::from_angle(turn - PI / 2.0 + f64::from(i) * TAU / 5.0) * radius)
		.to_vec()
}

/// A cylinder's cap (an ellipse from its left end round) and body (from
/// the cap's left end down, round the bottom and up to its right end).
fn cylinder(center: DVec2, rx: f64, ry: f64, depth: f64) -> (Vec<DVec2>, Vec<DVec2>) {
	let cap = (0..=48)
		.map(|i| center + DVec2::from_angle(PI + f64::from(i) / 48.0 * TAU) * v(rx, ry))
		.collect();
	let mut body = trace(&[center + v(-rx, 0.0), center + v(-rx, depth)], false, 10);
	body.extend((1..=24).map(|i| {
		center + v(0.0, depth) + DVec2::from_angle(PI - f64::from(i) / 24.0 * PI) * v(rx, ry)
	}));
	body.extend(
		trace(&[center + v(rx, depth), center + v(rx, 0.0)], false, 10)
			.into_iter()
			.skip(1),
	);
	(cap, body)
}

/// A `{`, `depth` deep and `length` long, from its top tip: curls and
/// the run into its point `curl` long.
fn brace(depth: f64, length: f64, curl: f64) -> Vec<DVec2> {
	let quad = |a: DVec2, c: DVec2, b: DVec2| {
		(1..=10).map(move |i| {
			let t = f64::from(i) / 10.0;
			a * (1.0 - t) * (1.0 - t) + c * 2.0 * t * (1.0 - t) + b * t * t
		})
	};
	let (spine, mid) = (depth / 2.0, length / 2.0);
	let mut points = vec![v(depth, 0.0)];
	points.extend(quad(v(depth, 0.0), v(spine, 0.0), v(spine, curl)));
	points.extend(
		trace(&[v(spine, curl), v(spine, mid - curl)], false, 8)
			.into_iter()
			.skip(1),
	);
	points.extend(quad(v(spine, mid - curl), v(spine, mid), v(0.0, mid)));
	points.extend(quad(v(0.0, mid), v(spine, mid), v(spine, mid + curl)));
	points.extend(
		trace(&[v(spine, mid + curl), v(spine, length - curl)], false, 8)
			.into_iter()
			.skip(1),
	);
	points.extend(quad(v(spine, length - curl), v(spine, length), v(depth, length)));
	points
}

/// Whether `r` is one of the figures added for diagrams (brackets, braces,
/// hexagons, parallelograms, stars, cylinders, arcs, double arrows).
fn diagram_figure(r: Option<Recognized>) -> bool {
	match r.map(|r| r.kind) {
		Some(Kind::Geo { form, .. }) => {
			!matches!(form, Form::Rect | Form::Ellipse | Form::Triangle | Form::Diamond)
		},
		Some(Kind::Curve { .. } | Kind::Elbow { .. } | Kind::Arrow { double: true, .. }) => true,
		_ => false,
	}
}

#[test]
fn hexagons_and_parallelograms_snap_in_any_turn() {
	let turns = [0.0, 25.0_f64.to_radians(), PI / 2.0, -40.0_f64.to_radians(), PI];
	for seed in 1..=8 {
		for (i, &turn) in turns.iter().enumerate() {
			let (w, h) = [(180.0, 100.0), (240.0, 150.0), (130.0, 110.0)][i % 3];
			let about = v(400.0, 300.0) + v(w, h) / 2.0;
			let figure = |corners: Vec<DVec2>| {
				turned(&placed(v(400.0, 300.0), &trace(&corners, true, 16)), turn, about)
			};

			let drawn = figure(hexagon(w, h));
			let r = one(&jittered(&drawn, 2.0, seed)).unwrap_or_else(|| panic!("seed {seed}"));
			assert_eq!(geo(&r).0, Form::Hexagon, "seed {seed}, turn {turn}: {r:?}");
			assert!(strays(&r, &drawn) < 3.5, "seed {seed}, turn {turn}: {r:?}");

			for lean in [0.35, -0.35] {
				let drawn = figure(parallelogram(w, h, lean * w.min(h)));
				let r = one(&jittered(&drawn, 2.0, seed)).unwrap_or_else(|| panic!("seed {seed}"));
				let (form, rw, _) = geo(&r);
				assert_eq!(form, Form::Parallelogram, "seed {seed}, turn {turn}, lean {lean}: {r:?}");
				assert_eq!(rw < 0.0, lean < 0.0, "a left lean mirrors the box: {r:?}");
				assert!(strays(&r, &drawn) < 3.5, "seed {seed}, turn {turn}, lean {lean}: {r:?}");
			}
		}
	}
	// A hand leans its parallelograms anywhere from a fifth to a half of
	// the height.
	for (seed, lean) in [(1, 0.2), (2, 0.3), (3, 0.5), (4, -0.25), (5, -0.45)] {
		let drawn = trace(&parallelogram(200.0, 100.0, lean * 100.0), true, 16);
		let r = one(&jittered(&drawn, 2.5, seed)).unwrap();
		assert_eq!(geo(&r).0, Form::Parallelogram, "lean {lean}: {r:?}");
	}
}

#[test]
fn stars_snap_drawn_as_an_outline_or_point_to_point() {
	let center = v(300.0, 300.0);
	for seed in 1..=8 {
		for (radius, turn) in [(80.0, 0.0), (60.0, 0.3), (110.0, PI), (90.0, -0.5)] {
			let drawn = trace(&star(center, radius, turn), true, 8);
			let r = one(&jittered(&drawn, 2.0, seed)).unwrap_or_else(|| panic!("seed {seed}"));
			assert_eq!(geo(&r).0, Form::Star, "seed {seed}, turn {turn}: {r:?}");
			assert!(strays(&r, &drawn) < 3.5, "seed {seed}, turn {turn}: {r:?}");

			let lines = trace(&pentagram(center, radius, turn), true, 20);
			let r = one(&jittered(&lines, 2.0, seed)).unwrap_or_else(|| panic!("seed {seed}"));
			assert_eq!(geo(&r).0, Form::Star, "seed {seed}, turn {turn}: {r:?}");
			assert!(strays(&r, &drawn) < 0.06 * radius, "seed {seed}, turn {turn}: {r:?}");
		}
	}
}

#[test]
fn cylinders_snap_from_a_cap_and_a_body_or_one_stroke() {
	for seed in 1..=8 {
		for (turn, rx, ry, depth) in
			[(0.0, 70.0, 18.0, 150.0), (PI / 2.0, 90.0, 24.0, 120.0), (0.4, 60.0, 15.0, 160.0)]
		{
			let center = v(300.0, 200.0);
			let (cap, body) = cylinder(center, rx, ry, depth);
			let middle = center + v(0.0, depth / 2.0);
			let (cap, body) = (turned(&cap, turn, middle), turned(&body, turn, middle));
			let (j_cap, j_body) = (jittered(&cap, 2.0, seed), jittered(&body, 2.0, seed + 50));
			for (first, second) in [(&j_cap, &j_body), (&j_body, &j_cap)] {
				let r = recognize(&[first, second]).unwrap_or_else(|| panic!("seed {seed}"));
				assert_eq!((geo(&r).0, r.strokes), (Form::Cylinder, 2), "seed {seed}: {r:?}");
				let mut drawn = cap.clone();
				drawn.extend_from_slice(&body);
				assert!(strays(&r, &drawn) < 0.08 * rx, "seed {seed}, turn {turn}: {r:?}");
			}
			let mut stroke = j_cap;
			stroke.extend_from_slice(&j_body[1..]);
			let r = one(&stroke).unwrap_or_else(|| panic!("seed {seed}: one stroke"));
			assert_eq!((geo(&r).0, r.strokes), (Form::Cylinder, 1), "seed {seed}: {r:?}");
		}
	}
	// The cap alone is an ellipse, the body alone no cylinder.
	let (cap, body) = cylinder(v(0.0, 0.0), 70.0, 18.0, 150.0);
	assert_eq!(geo(&one(&cap).unwrap()).0, Form::Ellipse);
	assert!(!matches!(one(&body).map(|r| r.kind), Some(Kind::Geo { form: Form::Cylinder, .. })));
	// An ellipse and an arrow leaving it are no cylinder.
	let arrow = trace(&[v(70.0, 0.0), v(250.0, 0.0), v(230.0, -15.0), v(250.0, 0.0)], false, 10);
	assert!(!matches!(
		recognize(&[&cap, &arrow]).map(|r| r.kind),
		Some(Kind::Geo { form: Form::Cylinder, .. })
	));
}

#[test]
fn brackets_and_braces_snap_in_any_turn_and_handedness() {
	let turns = [0.0, PI, PI / 2.0, -PI / 2.0, 0.5, -2.4];
	for seed in 1..=8 {
		for (i, &turn) in turns.iter().enumerate() {
			let (depth, length) = [(30.0, 180.0), (50.0, 140.0), (20.0, 260.0)][i % 3];
			let at = v(500.0, 200.0);
			let about = at + v(depth, length) / 2.0;
			let corners = [v(depth, 0.0), v(0.0, 0.0), v(0.0, length), v(depth, length)];
			let drawn = turned(&placed(at, &trace(&corners, false, 14)), turn, about);
			let r = one(&jittered(&drawn, 1.5, seed)).unwrap_or_else(|| panic!("seed {seed}"));
			assert_eq!(geo(&r).0, Form::Bracket, "seed {seed}, turn {turn}: {r:?}");
			assert!(strays(&r, &drawn) < 3.0, "seed {seed}, turn {turn}: {r:?}");

			let drawn = turned(&placed(at, &brace(depth, length, 0.12 * length)), turn, about);
			let r = one(&jittered(&drawn, 1.5, seed)).unwrap_or_else(|| panic!("seed {seed}"));
			assert_eq!(geo(&r).0, Form::Brace, "seed {seed}, turn {turn}: {r:?}");
			assert!(strays(&r, &drawn) < 3.5, "seed {seed}, turn {turn}: {r:?}");
		}
	}
	// Serifs of different lengths, drawn bottom first; braces with tighter
	// or looser curls.
	for seed in 1..=6 {
		let corners = [v(30.0, 160.0), v(0.0, 160.0), v(0.0, 0.0), v(45.0, 0.0)];
		let r = one(&jittered(&trace(&corners, false, 14), 2.0, seed)).unwrap();
		assert_eq!((geo(&r).0, r.rotation), (Form::Bracket, 0.0), "seed {seed}: {r:?}");
		for curl in [12.0, 30.0] {
			let r = one(&jittered(&brace(36.0, 200.0, curl), 2.0, seed)).unwrap();
			assert_eq!((geo(&r).0, r.rotation), (Form::Brace, 0.0), "seed {seed}: {r:?}");
		}
	}
}

#[test]
fn parentheses_snap_to_arcs() {
	let center = v(200.0, 200.0);
	for seed in 1..=6 {
		for (from, sweep, radius) in [(2.1, 2.1, 90.0), (-0.9, 1.6, 140.0), (0.3, 3.0, 70.0)] {
			let n = 40;
			let drawn: Vec<DVec2> = (0..=n)
				.map(|i| {
					center + DVec2::from_angle(from + sweep * f64::from(i) / f64::from(n)) * radius
				})
				.collect();
			let r = one(&jittered(&drawn, 1.5, seed)).unwrap_or_else(|| panic!("seed {seed}"));
			let Kind::Curve { points } = r.kind else {
				panic!("seed {seed}: an arc, got {r:?}");
			};
			for (i, p) in points.iter().enumerate() {
				let t = i as f64 / (points.len() - 1) as f64;
				let on = center + DVec2::from_angle(from + sweep * t) * radius;
				assert!((r.origin + *p).distance(on) < 0.06 * radius, "seed {seed}: {r:?}");
			}
		}
	}
}

#[test]
fn double_headed_arrows_get_both_heads() {
	let (tail, tip) = (v(0.0, 50.0), v(220.0, 50.0));
	let shapes = [
		// From a barb of the tail's head, through the stem, to the tip's.
		vec![v(25.0, 32.0), tail, v(25.0, 68.0), tail, tip, v(195.0, 32.0), tip, v(195.0, 68.0)],
		// One barb at each end.
		vec![v(24.0, 30.0), tail, tip, v(196.0, 70.0)],
	];
	for seed in 1..=8 {
		for (i, corners) in shapes.iter().enumerate() {
			for turn in [0.0, 0.7, PI / 2.0, -2.0] {
				let drawn = turned(&trace(corners, false, 10), turn, v(110.0, 50.0));
				let r = one(&jittered(&drawn, 2.0, seed)).unwrap_or_else(|| panic!("seed {seed}"));
				let Kind::Arrow { end, double: true } = r.kind else {
					panic!("seed {seed}, shape {i}, turn {turn}: a double arrow, got {r:?}");
				};
				let (a, b) =
					(turned(&[tail], turn, v(110.0, 50.0))[0], turned(&[tip], turn, v(110.0, 50.0))[0]);
				let ends = [r.origin, r.origin + end];
				assert!(
					ends[0].distance(a) < 6.0 && ends[1].distance(b) < 6.0,
					"seed {seed}, shape {i}: {ends:?}"
				);
			}
		}
	}
}

#[test]
fn steps_snap_to_elbow_connectors_hooked_or_not() {
	let step = |w: f64, h: f64, bend: f64| vec![v(0.0, 0.0), v(bend, 0.0), v(bend, h), v(w, h)];
	for seed in 1..=8 {
		for corners in [step(200.0, 100.0, 100.0), step(200.0, -80.0, 60.0), step(240.0, 60.0, 30.0)]
		{
			for turn in [0.0, PI / 2.0, 0.4, PI, -2.0] {
				let drawn = turned(&trace(&corners, false, 12), turn, v(0.0, 0.0));
				let r = one(&jittered(&drawn, 2.0, seed)).unwrap_or_else(|| panic!("seed {seed}"));
				let Kind::Elbow { end, bend, head: false } = r.kind else {
					panic!("seed {seed}, turn {turn}: an elbow, got {r:?}");
				};
				// The snapped route runs through the drawn corners.
				let page = |p: DVec2| r.origin + DVec2::from_angle(r.rotation).rotate(p);
				let route = [v(0.0, 0.0), v(bend, 0.0), v(bend, end.y), end].map(page);
				let drawn_corners = turned(&corners, turn, v(0.0, 0.0));
				for (a, b) in route.iter().zip(&drawn_corners) {
					assert!(a.distance(*b) < 6.0, "seed {seed}, turn {turn}: {route:?}");
				}
			}
		}
		// A hooked end gets a head.
		let mut hooked = step(200.0, 100.0, 100.0);
		hooked.extend([v(185.0, 88.0), v(200.0, 100.0), v(185.0, 112.0)]);
		let r = one(&jittered(&trace(&hooked, false, 12), 2.0, seed)).unwrap();
		assert!(matches!(r.kind, Kind::Elbow { head: true, .. }), "seed {seed}: {r:?}");
	}
}

#[test]
fn stadiums_snap_to_pills_and_slightly_rounded_boxes_stay_rectangles() {
	// A box with corners rounded by `share` of its shorter side.
	let rounded = |w: f64, h: f64, share: f64| {
		let r = share * w.min(h);
		let mut corners = Vec::new();
		for (c, from) in
			[(v(w - r, r), -PI / 2.0), (v(w - r, h - r), 0.0), (v(r, h - r), PI / 2.0), (v(r, r), PI)]
		{
			corners
				.extend((0..=6).map(|i| c + DVec2::from_angle(from + f64::from(i) / 12.0 * PI) * r));
		}
		trace(&corners, true, 3)
	};
	for seed in 1..=8 {
		for (w, h) in [(200.0, 100.0), (160.0, 80.0), (300.0, 90.0)] {
			for share in [0.4, 0.5] {
				let r = one(&jittered(&rounded(w, h, share), 2.0, seed)).unwrap();
				assert_eq!(geo(&r).0, Form::Pill, "seed {seed}, {w}×{h}, {share}: {r:?}");
			}
			let r = one(&jittered(&rounded(w, h, 0.1), 2.0, seed)).unwrap();
			assert_eq!(geo(&r).0, Form::Rect, "seed {seed}, {w}×{h}: {r:?}");
		}
	}
}

#[test]
fn handwriting_and_open_strokes_are_no_diagram_figures() {
	let arch = |x: f64| {
		(0..=12).map(move |i| {
			v(
				x + 20.0 - 20.0 * (f64::from(i) / 12.0 * PI).cos(),
				60.0 - 50.0 * (f64::from(i) / 12.0 * PI).sin(),
			)
		})
	};
	let m: Vec<DVec2> = arch(0.0).chain(arch(40.0)).chain(arch(80.0)).collect();
	let s: Vec<DVec2> = (0..=24)
		.map(|i| v(40.0, 30.0) + DVec2::from_angle(-0.3 - f64::from(i) / 24.0 * 1.4 * PI) * 30.0)
		.chain((0..=24).map(|i| {
			v(40.0, 90.0) + DVec2::from_angle(-PI / 2.0 + f64::from(i) / 24.0 * 1.4 * PI) * 30.0
		}))
		.collect();
	let spiral: Vec<DVec2> = (0..=60)
		.map(|i| {
			let t = f64::from(i) / 60.0;
			v(100.0, 100.0) + DVec2::from_angle(t * 3.0 * PI) * (30.0 + 70.0 * t)
		})
		.collect();
	let lines = |corners: &[DVec2]| trace(corners, false, 12);
	let strokes = [
		m,
		s,
		spiral,
		lines(&[v(0.0, 0.0), v(0.0, 100.0), v(100.0, 100.0)]),
		lines(&[v(0.0, 0.0), v(0.0, 160.0), v(100.0, 160.0)]),
		lines(&[v(160.0, 100.0), v(160.0, 0.0), v(0.0, 0.0)]),
		lines(&[v(0.0, 40.0), v(25.0, 70.0), v(90.0, 0.0)]),
		lines(&[v(0.0, 0.0), v(50.0, 100.0), v(100.0, 0.0)]),
		lines(&[v(0.0, 0.0), v(20.0, 60.0), v(40.0, 20.0), v(60.0, 60.0), v(80.0, 0.0)]),
		lines(&[v(0.0, 100.0), v(0.0, 0.0), v(80.0, 100.0), v(80.0, 0.0)]),
		lines(&[v(0.0, 0.0), v(80.0, 0.0), v(0.0, 100.0), v(80.0, 100.0)]),
		lines(&[v(0.0, 0.0), v(0.0, 100.0), v(100.0, 100.0), v(100.0, 0.0)]),
		lines(&[v(0.0, 0.0), v(0.0, 80.0), v(100.0, 80.0), v(100.0, 0.0)]),
	];
	for (i, stroke) in strokes.iter().enumerate() {
		for seed in 1..=6 {
			for turn in [0.0, 0.6, PI / 2.0] {
				let points = turned(&jittered(stroke, 2.0, seed), turn, v(50.0, 50.0));
				assert!(!diagram_figure(one(&points)), "stroke {i}, seed {seed}, turn {turn}");
			}
		}
	}
}
