use std::sync::Arc;

use glam::{DAffine2, DVec2};

use super::*;
use crate::model::{
	Arrow, AssetId, Curve, Easing, Form, Geo, Head, Heads, Id, Image, Ink, InkPoint, Kind, Label,
	Line, Pen, Polygon, Pressure, Route, Stroke, Terminal, Text, TextStyle, ZIndex,
};

fn shape(kind: Kind) -> Shape {
	Shape::new(Id(7), ZIndex::first(), kind)
}

fn geo(form: Form, w: f64, h: f64) -> Geo {
	Geo { form, w, h, stroke: Stroke::default(), fill: None, label: Label::default() }
}

fn arrow(route: Route, end: DVec2) -> Arrow {
	Arrow {
		start: Terminal { point: DVec2::ZERO, bind: None },
		end: Terminal { point: end, bind: None },
		route,
		bend: None,
		waypoints: Vec::new(),
		stroke: Stroke::default(),
		heads: Heads { end: Head::Filled, ..Heads::default() },
		label: String::new(),
	}
}

fn ink(pen: Pen) -> Ink {
	Ink {
		pen,
		color: Color::default(),
		size: 8.0,
		points: Arc::from([
			InkPoint { x: 0.0, y: 0.0, pressure: 0.5 },
			InkPoint { x: 50.0, y: 0.0, pressure: 0.5 },
			InkPoint { x: 100.0, y: 0.0, pressure: 0.5 },
		]),
		pressure: Pressure::Simulated,
		thinning: 0.5,
		smoothing: 0.5,
		streamline: 0.4,
		easing: Easing::Pen,
	}
}

fn text() -> Text {
	Text {
		text:     "hi".into(),
		w:        100.0,
		h:        40.0,
		style:    TextStyle::default(),
		autosize: false,
	}
}

fn image() -> Image {
	Image { asset: AssetId(1), w: 80.0, h: 60.0, crop: None }
}

#[test]
fn frames_per_kind() {
	assert_eq!(
		frame(&shape(Kind::Geo(geo(Form::Rect, 160.0, 100.0)))),
		Rect::new(0.0, 0.0, 160.0, 100.0)
	);
	// flipped boxes normalize
	assert_eq!(
		frame(&shape(Kind::Geo(geo(Form::Ellipse, -40.0, -20.0)))),
		Rect::new(-40.0, -20.0, 40.0, 20.0)
	);
	assert_eq!(frame(&shape(Kind::Text(text()))), Rect::new(0.0, 0.0, 100.0, 40.0));
	assert_eq!(frame(&shape(Kind::Image(image()))), Rect::new(0.0, 0.0, 80.0, 60.0));
	let line = Line {
		start:  DVec2::new(10.0, 50.0),
		end:    DVec2::new(-10.0, 0.0),
		stroke: Stroke::default(),
		heads:  Heads::default(),
	};
	assert_eq!(frame(&shape(Kind::Line(line))), Rect::new(-10.0, 0.0, 20.0, 50.0));
	let poly = Polygon {
		points: vec![DVec2::ZERO, DVec2::new(30.0, -10.0), DVec2::new(20.0, 40.0)],
		stroke: Stroke::default(),
		fill:   None,
		label:  Label::default(),
	};
	assert_eq!(frame(&shape(Kind::Polygon(poly))), Rect::new(0.0, -10.0, 30.0, 50.0));
	assert_eq!(frame(&shape(Kind::Group)), Rect::default());
	// a curved arrow's frame is the curve's real extent, not its control
	let curved = frame(&shape(Kind::Arrow(arrow(Route::Curve, DVec2::new(200.0, 0.0)))));
	assert!((curved.h - 28.0).abs() < 0.2, "quadratic peaks halfway to its control: {curved:?}");
	// waypoints extend straight routes
	let mut a = arrow(Route::Straight, DVec2::new(100.0, 0.0));
	a.waypoints = vec![DVec2::new(50.0, -30.0)];
	assert_eq!(frame(&shape(Kind::Arrow(a))), Rect::new(0.0, -30.0, 100.0, 30.0));
	// an open curve through three anchors
	let c = Curve {
		points: vec![DVec2::ZERO, DVec2::new(50.0, 100.0), DVec2::new(100.0, 0.0)],
		closed: false,
		stroke: Stroke::default(),
		fill:   None,
	};
	assert!((frame(&shape(Kind::Curve(c))).h - 50.0).abs() < 0.2);
}

#[test]
fn bounds_cover_strokes_heads_and_labels() {
	let rect = shape(Kind::Geo(Geo {
		stroke: Stroke { width: 4.0, ..Stroke::default() },
		..geo(Form::Rect, 100.0, 50.0)
	}));
	assert!(bounds(&rect).contains_rect(&frame(&rect).inflate(2.0)));
	let mut a = arrow(Route::Straight, DVec2::new(100.0, 0.0));
	a.stroke.width = 10.0;
	let b = bounds(&shape(Kind::Arrow(a.clone())));
	// head size 40 → wings ±18 across the shaft
	assert!(b.y <= -18.0 && b.max().y >= 18.0);
	a.label = "a fairly long label".into();
	let with_label = bounds(&shape(Kind::Arrow(a.clone())));
	assert!(with_label.contains_rect(&label_box(&a).unwrap()));
	assert_eq!(bounds(&shape(Kind::Text(text()))), frame(&shape(Kind::Text(text()))));
	assert_eq!(bounds(&shape(Kind::Group)), Rect::default());
}

#[test]
fn sketch_never_escapes_bounds() {
	for form in [Form::Rect, Form::Ellipse, Form::Diamond, Form::Triangle] {
		let s = shape(Kind::Geo(Geo { fill: Some(Color::default()), ..geo(form, 3.0, 200.0) }));
		let b = bounds(&s);
		for part in outline(&s, Look::Sketch).parts {
			let pb = part.path.bounds().unwrap();
			assert!(b.contains_rect(&pb), "{form:?}: {pb:?} outside {b:?}");
		}
	}
}

#[test]
fn outline_parts_clean_and_sketch() {
	let hollow = shape(Kind::Geo(geo(Form::Rect, 100.0, 50.0)));
	let o = outline(&hollow, Look::Clean);
	assert_eq!(o.parts.len(), 1);
	assert!(
		matches!(o.parts[0].paint, Paint::Stroke { width, dash: Dash::Solid, .. } if width == 2.0)
	);
	assert_eq!((o.alpha, o.blend), (1.0, Blend::Normal));
	assert_eq!(outline(&hollow, Look::Mono), o);

	let mut g = geo(Form::Ellipse, 100.0, 50.0);
	g.fill = Some(Color::default());
	g.stroke.dash = Dash::Dashed;
	let filled = shape(Kind::Geo(g));
	let o = outline(&filled, Look::Clean);
	assert_eq!(o.parts.len(), 2);
	assert!(matches!(o.parts[0].paint, Paint::Fill(_)));
	assert!(matches!(o.parts[1].paint, Paint::Stroke { dash: Dash::Dashed, .. }));
	assert!(
		o.parts[0]
			.path
			.els
			.iter()
			.any(|e| matches!(e, El::Cubic(..))),
		"clean ellipse is exact"
	);

	// sketch: hachure strokes (behind) + two passes per edge
	let s = outline(&filled, Look::Sketch);
	assert_eq!(s.parts.len(), 2);
	assert!(
		matches!(s.parts[0].paint, Paint::Stroke { width, dash: Dash::Solid, .. } if (width - 1.2).abs() < 1e-6)
	);
	let rect = outline(&hollow, Look::Sketch);
	let moves = rect.parts[0]
		.path
		.els
		.iter()
		.filter(|e| matches!(e, El::Move(_)))
		.count();
	assert_eq!(moves, 8, "four edges, two passes each");

	// text, images and groups paint nothing here
	for kind in [Kind::Text(text()), Kind::Image(image()), Kind::Group] {
		assert!(outline(&shape(kind), Look::Sketch).parts.is_empty());
	}

	// arrows: route stroke + one fill per filled head; open heads stroke
	let mut a = arrow(Route::Elbow, DVec2::new(100.0, 80.0));
	a.heads = Heads { start: Head::Open, end: Head::Dot, size: None };
	let o = outline(&shape(Kind::Arrow(a.clone())), Look::Clean);
	assert_eq!(o.parts.len(), 3);
	assert!(matches!(o.parts[1].paint, Paint::Stroke { .. }));
	assert!(matches!(o.parts[2].paint, Paint::Fill(_)));
	assert_eq!(outline(&shape(Kind::Arrow(a)), Look::Sketch).parts.len(), 3);
}

#[test]
fn sketch_is_deterministic_and_local() {
	let a = shape(Kind::Geo(geo(Form::Diamond, 120.0, 80.0)));
	let mut moved = a.clone();
	moved.x = 5000.0;
	moved.y = -3.0;
	moved.rotation = 1.0;
	assert_eq!(outline(&a, Look::Sketch), outline(&a, Look::Sketch));
	assert_eq!(outline(&a, Look::Sketch), outline(&moved, Look::Sketch));
	let mut other = a.clone();
	other.id = Id(8);
	assert_ne!(outline(&a, Look::Sketch), outline(&other, Look::Sketch));
	let resized = shape(Kind::Geo(geo(Form::Diamond, 121.0, 80.0)));
	assert_ne!(
		outline(&a, Look::Sketch).parts[0].path,
		outline(&resized, Look::Sketch).parts[0].path
	);
}

#[test]
fn hit_rules() {
	let hollow = shape(Kind::Geo(geo(Form::Rect, 100.0, 100.0)));
	assert_eq!(hit(&hollow, DVec2::new(50.0, 50.0), 4.0), None, "hollow: edge only");
	// stroke 2 → half 1, tolerance 4: within 5 of the edge
	assert_eq!(hit(&hollow, DVec2::new(50.0, -5.0), 4.0), Some(Hit::Edge));
	assert_eq!(hit(&hollow, DVec2::new(50.0, -5.01), 4.0), None);
	let filled =
		shape(Kind::Geo(Geo { fill: Some(Color::default()), ..geo(Form::Rect, 100.0, 100.0) }));
	assert_eq!(hit(&filled, DVec2::new(50.0, 50.0), 4.0), Some(Hit::Inside));
	let labelled = shape(Kind::Geo(Geo {
		label: Label { text: "x".into(), ..Label::default() },
		..geo(Form::Ellipse, 100.0, 100.0)
	}));
	assert_eq!(hit(&labelled, DVec2::new(50.0, 50.0), 4.0), Some(Hit::Inside));
	// the ellipse's corner is outside it
	assert_eq!(hit(&labelled, DVec2::new(8.0, 8.0), 1.0), None);
	assert_eq!(hit(&shape(Kind::Text(text())), DVec2::new(50.0, 20.0), 1.0), Some(Hit::Inside));
	assert_eq!(hit(&shape(Kind::Image(image())), DVec2::new(40.0, 30.0), 1.0), Some(Hit::Inside));
	assert_eq!(hit(&shape(Kind::Group), DVec2::ZERO, 10.0), None);

	let line = shape(Kind::Line(Line {
		start:  DVec2::ZERO,
		end:    DVec2::new(100.0, 0.0),
		stroke: Stroke::default(),
		heads:  Heads::default(),
	}));
	assert_eq!(hit(&line, DVec2::new(50.0, 3.0), 2.0), Some(Hit::Edge));
	assert_eq!(hit(&line, DVec2::new(50.0, 3.1), 2.0), None);

	// a big filled head hits inside its triangle
	let mut a = arrow(Route::Straight, DVec2::new(100.0, 0.0));
	a.heads.size = Some(60.0);
	let s = shape(Kind::Arrow(a.clone()));
	assert_eq!(hit(&s, DVec2::new(60.0, 15.0), 0.5), Some(Hit::Edge));
	// labels hit inside their chip
	a.heads.size = None;
	a.label = "label".into();
	let s = shape(Kind::Arrow(a.clone()));
	let c = arrow_label_at(&a);
	assert_eq!(hit(&s, c + DVec2::new(20.0, 8.0), 0.5), Some(Hit::Inside));
}

#[test]
fn ink_hits_its_centerline() {
	let s = shape(Kind::Ink(ink(Pen::Ink)));
	assert_eq!(hit(&s, DVec2::new(50.0, 6.0), 2.0), Some(Hit::Edge));
	assert_eq!(hit(&s, DVec2::new(50.0, 7.0), 2.0), None);
	let o = outline(&shape(Kind::Ink(ink(Pen::Highlighter))), Look::Sketch);
	assert_eq!(o.parts.len(), 1);
	assert!(matches!(o.parts[0].paint, Paint::Fill(_)));
	assert_eq!((o.alpha, o.blend), (0.38, Blend::Multiply));
	assert_eq!(outline(&s, Look::Clean).blend, Blend::Normal);
}

#[test]
fn touches_concave_lasso_and_containment() {
	// a "U" lasso whose notch holds the shape: bboxes overlap, geometry does not
	let lasso = [
		DVec2::new(0.0, 0.0),
		DVec2::new(30.0, 0.0),
		DVec2::new(30.0, 170.0),
		DVec2::new(170.0, 170.0),
		DVec2::new(170.0, 0.0),
		DVec2::new(200.0, 0.0),
		DVec2::new(200.0, 200.0),
		DVec2::new(0.0, 200.0),
	];
	let mut inner = shape(Kind::Geo(geo(Form::Rect, 40.0, 40.0)));
	let local = |s: &Shape, pts: &[DVec2]| -> Vec<DVec2> {
		let m = DAffine2::from_translation(DVec2::new(s.x, s.y)).inverse();
		pts.iter().map(|&p| m.transform_point2(p)).collect()
	};
	inner.x = 80.0;
	inner.y = 40.0;
	assert!(!touches(&inner, &local(&inner, &lasso)));
	// moved down into the lasso's band: crossing
	inner.y = 150.0;
	assert!(touches(&inner, &local(&inner, &lasso)));
	// wholly inside the lasso's base
	inner.x = 60.0;
	inner.y = 175.0;
	let small = Shape { kind: Kind::Geo(geo(Form::Rect, 10.0, 10.0)), ..inner };
	assert!(touches(&small, &local(&small, &lasso)));
	// a marquee inside a hollow rect touches nothing; inside a filled one it
	// does
	let marquee = Rect::new(40.0, 40.0, 10.0, 10.0).corners();
	let hollow = shape(Kind::Geo(geo(Form::Rect, 100.0, 100.0)));
	assert!(!touches(&hollow, &marquee));
	let filled =
		shape(Kind::Geo(Geo { fill: Some(Color::default()), ..geo(Form::Rect, 100.0, 100.0) }));
	assert!(touches(&filled, &marquee));
}

#[test]
fn eraser_crossing() {
	let line = shape(Kind::Line(Line {
		start:  DVec2::ZERO,
		end:    DVec2::new(100.0, 0.0),
		stroke: Stroke::default(),
		heads:  Heads::default(),
	}));
	assert!(crossed(&line, DVec2::new(50.0, -20.0), DVec2::new(50.0, 20.0), 0.0));
	assert!(crossed(&line, DVec2::new(0.0, 5.0), DVec2::new(100.0, 5.0), 4.0));
	assert!(!crossed(&line, DVec2::new(0.0, 5.0), DVec2::new(100.0, 5.0), 3.9));
	let hollow = shape(Kind::Geo(geo(Form::Rect, 100.0, 100.0)));
	assert!(!crossed(&hollow, DVec2::new(40.0, 40.0), DVec2::new(60.0, 60.0), 2.0));
}

#[test]
fn text_boxes() {
	let r = text_box(&shape(Kind::Geo(geo(Form::Rect, 200.0, 100.0)))).unwrap();
	assert_eq!(r, Rect::new(8.0, 8.0, 184.0, 84.0));
	assert_eq!(
		text_box(&shape(Kind::Geo(geo(Form::Rect, 20.0, 20.0)))).unwrap(),
		Rect::new(4.0, 4.0, 12.0, 12.0)
	);
	assert_eq!(
		text_box(&shape(Kind::Geo(geo(Form::Triangle, 400.0, 400.0)))).unwrap(),
		Rect::new(12.0, 12.0, 376.0, 376.0)
	);
	assert_eq!(text_box(&shape(Kind::Text(text()))).unwrap(), Rect::new(0.0, 0.0, 100.0, 40.0));
	assert_eq!(text_box(&shape(Kind::Image(image()))), None);
}

#[test]
fn binding_rules() {
	assert!(can_bind(&shape(Kind::Geo(geo(Form::Rect, 1.0, 1.0)))));
	assert!(can_bind(&shape(Kind::Image(image()))));
	assert!(!can_bind(&shape(Kind::Text(text()))), "old bug B8");
	assert!(!can_bind(&shape(Kind::Arrow(arrow(Route::Straight, DVec2::X)))));
	assert!(!can_bind(&shape(Kind::Group)));

	// 200×100: zone = max(4, min(15, 16)) = 15 page units at zoom 1
	let t = shape(Kind::Geo(geo(Form::Rect, 200.0, 100.0)));
	assert_eq!(bind_at(&t, DVec2::new(115.0, 50.0), 1.0), (DVec2::splat(0.5), false));
	let (anchor, precise) = bind_at(&t, DVec2::new(115.1, 50.0), 1.0);
	assert!(precise && (anchor - DVec2::new(0.5755, 0.5)).length() < 1e-12);
	// zoomed out the zone grows in page units
	assert!(!bind_at(&t, DVec2::new(125.0, 50.0), 0.5).1);
	// tiny shapes keep a 4-unit zone
	let tiny = shape(Kind::Geo(geo(Form::Rect, 10.0, 10.0)));
	assert!(!bind_at(&tiny, DVec2::new(9.0, 5.0), 1.0).1);
}

#[test]
fn bind_points_per_form() {
	let imprecise = Bind { target: Id(1), anchor: DVec2::splat(0.5), precise: false };
	let at =
		|form, toward| bind_point(&shape(Kind::Geo(geo(form, 200.0, 100.0))), &imprecise, toward);
	let close = |a: DVec2, b: DVec2| (a - b).length() < 0.2;
	assert!(close(at(Form::Rect, DVec2::new(1000.0, 50.0)), DVec2::new(200.0, 50.0)));
	assert!(close(at(Form::Rect, DVec2::new(300.0, 250.0)), DVec2::new(150.0, 100.0)));
	// ellipse along the diagonal: (100 + 100cos θ, 50 + 50 sin θ) with tan θ =
	// 2·(dy/dx)
	let e = at(Form::Ellipse, DVec2::new(200.0, 100.0));
	let s = std::f64::consts::FRAC_1_SQRT_2;
	assert!(close(e, DVec2::new(100.0 + 100.0 * s, 50.0 + 50.0 * s)), "{e}");
	// diamond: the edge between (200,50) and (100,100) along the diagonal
	assert!(close(at(Form::Diamond, DVec2::new(1100.0, 550.0)), DVec2::new(150.0, 75.0)));
	// triangle base and slanted side
	assert!(close(at(Form::Triangle, DVec2::new(100.0, 900.0)), DVec2::new(100.0, 100.0)));
	assert!(close(at(Form::Triangle, DVec2::new(100.0, -900.0)), DVec2::new(100.0, 0.0)));
	let poly = shape(Kind::Polygon(Polygon {
		points: vec![
			DVec2::new(50.0, 0.0),
			DVec2::new(100.0, 50.0),
			DVec2::new(50.0, 100.0),
			DVec2::new(0.0, 50.0),
		],
		stroke: Stroke::default(),
		fill:   None,
		label:  Label::default(),
	}));
	assert!(close(bind_point(&poly, &imprecise, DVec2::new(900.0, 900.0)), DVec2::splat(75.0)));
	// precise ends sit on their anchor
	let precise = Bind { target: Id(1), anchor: DVec2::new(0.25, 1.0), precise: true };
	assert_eq!(
		bind_point(&shape(Kind::Geo(geo(Form::Rect, 200.0, 100.0))), &precise, DVec2::ZERO),
		DVec2::new(50.0, 100.0)
	);
	// flipped boxes anchor in their normalized frame
	let flipped = shape(Kind::Geo(geo(Form::Rect, -200.0, 100.0)));
	assert_eq!(bind_point(&flipped, &precise, DVec2::ZERO), DVec2::new(-150.0, 100.0));
}

#[test]
fn bind_point_on_a_rotated_target() {
	let mut target = shape(Kind::Geo(geo(Form::Rect, 200.0, 100.0)));
	target.x = 300.0;
	target.y = 300.0;
	target.rotation = std::f64::consts::FRAC_PI_2;
	let to_page = DAffine2::from_translation(DVec2::new(target.x, target.y))
		* DAffine2::from_angle(target.rotation);
	// the arrow's other end, far "right" of the page-space center
	let center = to_page.transform_point2(DVec2::new(100.0, 50.0));
	let toward = to_page
		.inverse()
		.transform_point2(center + DVec2::new(1000.0, 0.0));
	let bind = Bind { target: target.id, anchor: DVec2::splat(0.5), precise: false };
	let page = to_page.transform_point2(bind_point(&target, &bind, toward));
	// rotated a quarter turn the box's height (100) spans x: the rim is 50 right
	assert!((page - (center + DVec2::new(50.0, 0.0))).length() < 1e-6, "{page} vs {center}");
}
