//! CSS functions registered with their paint halves: a filter function
//! converts to its gfx filter, and a paint source runs for exactly the boxes
//! whose `background-image` uses it, inside the image's tile.
//!
//! Registrations are process-wide and freeze at the first lookup, so this
//! binary holds one test.

use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::Mutex;
use stencil_color::{Rgba, Rgba8};
use stencil_ui::{
	Document, FilterCx, FilterFnDesc, NodeId, PaintCx, Tag,
	css::{PResult, Parser, Value, grammar},
	gfx, register_filter_fn, register_paint_source,
};

/// `test-fade(<number>)`.
fn fade(input: &mut Parser<'_>) -> PResult<Vec<Value>> {
	Ok(vec![Value::Number(grammar::number(input)?)])
}

/// `test-fade(n)` as `opacity(n)`.
fn fade_filter(_: &mut FilterCx<'_>, args: &[Value], out: &mut Vec<gfx::Filter>) {
	if let [Value::Number(n)] = args {
		out.push(gfx::Filter::Opacity(*n));
	}
}

/// Paint source calls so far.
static CALLS: AtomicUsize = AtomicUsize::new(0);
/// The tile and arguments (as CSS) of the last call.
static LAST: Mutex<Option<(gfx::Rect, Vec<String>)>> = Mutex::new(None);

/// Fills its tile red.
fn red(cx: &mut PaintCx<'_>, args: &[Value]) {
	CALLS.fetch_add(1, Ordering::Relaxed);
	*LAST.lock() = Some((cx.content, args.iter().map(ToString::to_string).collect()));
	cx.scene
		.fill(cx.content, gfx::Radii::ZERO, &gfx::Paint::Solid(Rgba::new(1.0, 0.0, 0.0, 1.0)));
}

fn element(doc: &mut Document, class: &str) -> NodeId {
	let node = doc.create(Tag::Div);
	doc.add_class(node, class);
	let body = doc.body();
	doc.append(body, node);
	node
}

#[test]
fn registered_filters_convert_and_paint_sources_run_only_where_used() {
	register_filter_fn(FilterFnDesc {
		name:    "test-fade",
		parse:   fade,
		to_gfx:  fade_filter,
		active:  None,
		spatial: false,
		reach:   None,
		escapes: false,
	});
	register_paint_source("test-red", red);
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = Document::new();
	let errors = doc.add_sheet(
		"registered.css",
		r"
		body{margin:0}
		div{position:absolute;width:40px;height:40px;background:blue}
		.faded{left:0;top:0;filter:test-fade(.5)}
		.painted{left:50px;top:0;padding:5px;background-image:paint(test-red, 2px);
		 background-origin:content-box;background-repeat:no-repeat}
		.plain{left:100px;top:0}
	",
	);
	assert!(errors.is_empty(), "{errors:?}");
	doc.set_viewport(160.0, 60.0, 1.0);
	element(&mut doc, "faded");
	element(&mut doc, "painted");
	element(&mut doc, "plain");
	doc.update(0.0);
	doc.flush();
	let scene = doc.scene(&gpu, &mut renderer).clone();
	let image =
		renderer.render_to_image(&gpu, &scene, &mut doc.glyph_source(), 160, 60, 1.0, Rgba::WHITE);

	let faded = image.pixel(20, 20).0;
	assert!(faded[0].abs_diff(128) <= 2 && faded[2] == 255, "half-faded blue: {faded:?}");
	assert_eq!(CALLS.load(Ordering::Relaxed), 1, "only the box using it paints");
	let (tile, args) = LAST.lock().clone().expect("called");
	assert_eq!(tile, gfx::Rect::new(55.0, 5.0, 40.0, 40.0), "the content-box tile");
	assert_eq!(args, ["2px"]);
	assert_eq!(image.pixel(70, 20), Rgba8([255, 0, 0, 255]), "inside the tile");
	assert_eq!(image.pixel(52, 20), Rgba8([0, 0, 255, 255]), "the padding keeps the color");
	assert_eq!(image.pixel(120, 20), Rgba8([0, 0, 255, 255]));
}
