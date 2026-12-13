use stencil_term::surface::{EpochId, InstanceUid};
use stencil_ui::{Document as UiDocument, Tag, css::Property};

use super::{FIT_SIGHT_READS, Hosts, Settled, View, isolating, spacing};

#[test]
fn a_settled_fit_holds_while_only_another_part_of_the_window_lays_out() {
	let mut ui = UiDocument::new();
	let body = ui.body();
	let [main, dock, layer, other] = [(); 4].map(|()| {
		let el = ui.create(Tag::Div);
		ui.append(body, el);
		el
	});
	let regions = [main, dock, layer];
	let grow = |ui: &mut UiDocument, parent| {
		let el = ui.create(Tag::Div);
		ui.style(el).set(Property::Height, 10.0);
		ui.append(parent, el);
		ui.update(ui.now);
	};
	ui.update(ui.now);
	let epoch = EpochId::new(InstanceUid::fresh(), 7);
	let settled = Settled::of(&ui, regions, epoch);
	grow(&mut ui, other);
	let elsewhere = Settled::of(&ui, regions, epoch);
	assert_ne!(elsewhere.generation, settled.generation, "the document did change");
	assert_ne!(elsewhere.placement, settled.placement);
	assert_eq!((elsewhere.layout, elsewhere.sight), (settled.layout, settled.sight));
	grow(&mut ui, dock);
	assert_ne!(Settled::of(&ui, regions, epoch).layout, settled.layout, "a region grew");
}

#[test]
fn a_paint_animation_keeps_settled_fit_without_reading_visibility() {
	let mut ui = UiDocument::new();
	#[expect(
		clippy::literal_string_with_formatting_args,
		reason = "CSS braces, not a format string"
	)]
	let css = "html,body{margin:0}.port{overflow:hidden;height:40px}
		.sf-main{height:80px}.pulse{animation:pulse 1s linear infinite}
		@keyframes pulse{from{background-color:#000}to{background-color:#fff}}";
	assert!(ui.add_sheet("fit.css", css).is_empty());
	let body = ui.body();
	let host = ui.create(Tag::Div);
	ui.add_class(host, "port");
	ui.append(body, host);
	let pulse = ui.create(Tag::Div);
	ui.add_class(pulse, "pulse");
	ui.append(body, pulse);
	let view = View::mount(&mut ui, Hosts { main: host, dock: host, layer: host });
	ui.update(0.0);
	ui.update(16.0);
	let mut st = view.st.borrow_mut();
	st.transcript.spacing = spacing(&ui, st.regions[0]);
	let epoch = EpochId::new(InstanceUid::fresh(), 7);
	st.scrolling.scrolled = Some((epoch.instance(), 0));
	let settled = Settled::of(&ui, st.regions, epoch);
	st.fit.settled = Some(settled);
	FIT_SIGHT_READS.with(|n| n.set(0));

	ui.update(32.0);
	assert_ne!(ui.generation(), settled.generation, "the animation changed the document");
	assert_eq!(ui.placement_epoch(), settled.placement);
	assert!(st.ui_idle(&ui, &settled));
	assert_eq!(st.fit.settled, Some(settled));
	assert_eq!(FIT_SIGHT_READS.with(|n| n.get()), 0);

	ui.set_scroll(host, 0.0, 10.0);
	ui.update(ui.now);
	assert_ne!(ui.placement_epoch(), settled.placement);
	assert!(!st.still(&ui, &settled), "scrolling exposes a different slice");
	assert_eq!(FIT_SIGHT_READS.with(|n| n.get()), 3);
}

#[test]
fn a_panic_drawing_a_view_leaves_a_crashed_page_in_its_hosts_alone() {
	let mut ui = UiDocument::new();
	let body = ui.body();
	let [main, dock, layer] = [(); 3].map(|()| {
		let el = ui.create(Tag::Div);
		ui.append(body, el);
		el
	});
	let mut view = View::mount(&mut ui, Hosts { main, dock, layer });
	let before = view.st.borrow().regions;
	let failed = view.isolated(&mut ui, |_, _| -> u8 { panic!("drawing went wrong") });
	assert_eq!(failed, Err(true), "the failure is a change the host lays out");
	assert!(!isolating(), "the depth unwinds with the panic");
	let after = view.st.borrow().regions;
	assert!(before.iter().all(|&el| ui.parent(el).is_none()), "the half-drawn regions go");
	assert_eq!(after.map(|el| ui.parent(el)), [Some(main), Some(dock), Some(layer)]);
	let shown = ui.text_content(after[0]);
	assert!(shown.contains("drawing went wrong"), "the crashed page names the panic: {shown}");
	assert_eq!(view.isolated(&mut ui, |_, _| unreachable!()), Err::<(), _>(true));
	assert_eq!(view.isolated(&mut ui, |_, _| unreachable!()), Err::<(), _>(false));
	assert_eq!(ui.text_content(view.st.borrow().regions[0]), shown, "the crashed page stays");

	view.reload.set(true);
	let failed = view.isolated(&mut ui, |_, _| -> () { panic!("failed again on reload") });
	assert_eq!(failed, Err(true), "a fresh draw can fail through the same boundary");
	let shown = ui.text_content(view.st.borrow().regions[0]);
	assert!(shown.contains("failed again on reload"), "Reload does not suppress a fresh panic");
}
