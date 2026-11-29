//! Stashed `PiPs` and decks: the stash tabs, the decks' `+N` chips, a deck
//! fanned out, and a stashed card brought back.

use stencil_i18n::tr;

use super::*;

/// Positions the stash tabs (pooled buttons).
pub(super) fn sync_tabs(app: &mut Tern, tabs: &[Stashed], prev: &[Placed]) {
	while app.pip.tab_pool.len() < tabs.len() {
		let host = app.pip.tabs;
		let ui = &mut app.ui;
		let node = ui!(ui, host => <button class="tn-pip-tab"/>).root;
		// Over a page, or the page would hide it.
		ui.set_native_hole(node, true);
		let index = app.pip.tab_pool.len();
		app.ui
			.on(node, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				if let Some(Some(pane)) = app.pip.tab_pool.get(index).map(|t| t.1) {
					unstash(app, pane);
				}
			});
		app.ui
			.on(node, EventKind::PointerDown, |_: &mut Tern, ev: &mut Event| ev.stop());
		app.pip.tab_pool.push((node, None));
	}
	let size = app.pip.stage;
	for (i, (node, shown)) in app.pip.tab_pool.clone().into_iter().enumerate() {
		let Some(t) = tabs.get(i) else {
			app.ui.toggle_class(node, "on", false);
			app.pip.tab_pool[i].1 = None;
			continue;
		};
		let corner = Corner::of(t.side == Side::Right, false);
		app.ui
			.set_style(node, box_style(t.bx, &t.frame, corner, size));
		app.ui.toggle_class(node, "on", true);
		app.ui.toggle_class(node, "r", t.side == Side::Right);
		let fresh = !app.pip.tabs_laid.iter().any(|x| x.pane == t.pane)
			&& prev.iter().any(|p| p.pane == t.pane);
		app.ui.toggle_class(node, "arrive", fresh);
		if shown != Some(t.pane) {
			app.pip.tab_pool[i].1 = Some(t.pane);
			let pane = app.session.pane(t.pane);
			let name = pane.map_or_default(|p| p.label());
			let glyph = pane.map_or(Icon::Terminal, crate::session::Pane::icon);
			let alert = pane.is_some_and(|p| p.signals.alert.is_some());
			let ui = &mut app.ui;
			ui.clear_children(node);
			let chev = if t.side == Side::Right {
				Icon::Back
			} else {
				Icon::ChevR
			};
			Component::<Tern>::mount(chev, ui, node);
			Component::<Tern>::mount(glyph, ui, node);
			if alert {
				ui!(ui, node => <span class="tn-pip-dot"/>);
			}
			let title = tr!(
				"blocks.pip.show_name_shortcut",
				name = &name,
				shortcut = Command::PipStashAll.shortcut()
			);
			ui.set_attr(node, "title", title);
			ui.set_attr(
				node,
				"aria-label",
				tr!("blocks.pip.show_name", name = stencil_i18n::Arg::display(&name)),
			);
		}
	}
}

/// Puts a `+N` chip on each deck's front card (pooled).
pub(super) fn sync_chips(app: &mut Tern, placed: &[Placed]) {
	let fronts: Vec<(&Placed, usize)> = placed
		.iter()
		.filter(|p| p.deck == Deck::Whole)
		.filter_map(|p| {
			let behind = placed
				.iter()
				.filter(|q| q.owner == p.owner && q.corner == p.corner && q.deck != Deck::Whole)
				.count();
			(behind > 0).then_some((p, behind))
		})
		.collect();
	while app.pip.chip_pool.len() < fronts.len() {
		let stage = app.stage.root();
		let ui = &mut app.ui;
		let node =
			ui!(ui, stage => <button class="tn-pip-chip" title={tr!("blocks.pip.show_all")} aria-label={tr!("blocks.pip.show_all")}/>)
				.root;
		let index = app.pip.chip_pool.len();
		app.ui
			.on(node, EventKind::PointerDown, |_: &mut Tern, ev: &mut Event| ev.stop());
		app.ui
			.on(node, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				let front =
					app.pip
						.laid
						.iter()
						.filter(|p| p.deck == Deck::Whole)
						.filter(|p| {
							app.pip.laid.iter().any(|q| {
								q.owner == p.owner && q.corner == p.corner && q.deck != Deck::Whole
							})
						})
						.nth(index)
						.map(|p| (p.owner, p.corner));
				if let Some((owner, corner)) = front {
					fan(app, owner, corner);
				}
			});
		app.pip.chip_pool.push(node);
	}
	let size = app.pip.stage;
	for (i, &node) in app.pip.chip_pool.clone().iter().enumerate() {
		let Some(&(p, behind)) = fronts.get(i) else {
			app.ui.toggle_class(node, "on", false);
			continue;
		};
		// On the front card's inner top (or bottom) corner.
		let (cw, ch) = (30.0, 20.0);
		let x = if p.corner.right() {
			p.bx.x - cw / 2.0
		} else {
			p.bx.x + p.bx.w - cw / 2.0
		};
		let y = if p.corner.bottom() {
			p.bx.y - ch / 2.0
		} else {
			p.bx.y + p.bx.h - ch / 2.0
		};
		let s = box_style(gfx::Rect::new(x, y, cw, ch), &p.frame, p.corner, size)
			.with(Property::ZIndex, p.z + 1);
		app.ui.set_style(node, s);
		app.ui.toggle_class(node, "on", true);
		app.ui
			.set_text(node, &tr!("blocks.pip.behind", behind = behind));
		let label = tr!(
			"blocks.pip.count_plural_one_picture_in_picture_other_pictures_in",
			count = behind + 1,
			corner = p.corner.label()
		);
		app.ui.set_attr(
			node,
			"aria-label",
			tr!("blocks.pip.show_all_label", label = stencil_i18n::Arg::display(&label)),
		);
	}
}

/// Fans the deck in `owner`'s `corner` into an overlapping column.
pub(super) fn fan(app: &mut Tern, owner: u64, corner: Corner) {
	app.pip.fan = Some((owner, corner, None));
	app.render();
}

/// Brings stashed `PiP` `pane` back to its corner.
pub fn unstash(app: &mut Tern, pane: u64) {
	app.pip.unstash = Some(pane);
	app.session.stash_pip(pane, None);
	app.render();
}

// ------------------------------------------------------------ pointer
