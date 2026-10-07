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
		(Kind::Arrow { end: v(100.0, 0.0) }, v(0.0, 50.0)),
		"tail to tip"
	);
}

#[test]
fn an_arrow_drawn_head_first_points_the_same_way() {
	let arrow = [v(80.0, 35.0), v(100.0, 50.0), v(80.0, 65.0), v(100.0, 50.0), v(0.0, 50.0)];
	let r = one(&trace(&arrow, false, 8)).unwrap();
	let Kind::Arrow { end } = r.kind else {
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
		let Kind::Arrow { end } = r.kind else {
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
