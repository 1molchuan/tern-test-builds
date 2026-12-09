//! Drawing the picker from its props: the render pass and its section painters.

use stencil_i18n::tr;

use super::*;

// ---------------------------------------------------------------- render

/// Whether prop `key` differs from what was drawn (and records it).
fn changed(drawn: &mut HashMap<&'static str, Value>, key: &'static str, v: &Value) -> bool {
	if drawn.get(key) == Some(v) {
		return false;
	}
	drawn.insert(key, v.clone());
	true
}

/// The range (UTF-16 offsets) of the anchor editor's text the query is
/// typed as (`anchor.query`: `[from, to]`).
fn anchor_query(anchor: Option<&Value>) -> Option<(usize, usize)> {
	let range = anchor?.as_object()?.get("query")?.as_array()?;
	let at = |i: usize| usize::try_from(range.get(i)?.as_u64()?).ok();
	let (from, to) = (at(0)?, at(1)?);
	(from <= to).then_some((from, to))
}

/// Stops the rows' `elapsed` timers as the picker's element goes, and
/// gives its anchor editor the text its bar showed back.
pub fn unmount<A: 'static>(ui: &mut Ui<A>, st: &mut State, m: &Mounted) {
	let Some(ps) = m.get::<PickerState>() else {
		return;
	};
	if ps.elides {
		view::elide(ui, st, None);
	}
	for (k, row) in ps.rows.iter().enumerate() {
		stop_timers(&mut st.clocks.timers, &ps.id, ps.first + k, row.timed);
	}
	if let Some(ph) = &ps.phone {
		picker_phone::unmount(st, &ps.id, ph);
	}
}

/// Builds or patches a picker.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let root = m.el;
	let dom = if let Some(dom) = m.get::<PickerState>().and_then(|ps| ps.dom) {
		dom
	} else {
		let dom = build(cx, node, root);
		let tap = cx.env.phone && touch_bar(Props(node.props()));
		cx.ui.toggle_class(root, "pk-tap", tap);
		let phone = (cx.env.phone && !tap).then(|| {
			picker_phone::build(cx, node.id(), picker_phone::Frame {
				root,
				dim: dom.dim,
				sheet: dom.sheet,
				title: dom.title,
				search: dom.search,
				esc: dom.esc,
				bar: dom.bar,
			})
		});
		let level = picker_level::mount(cx, dom.sheet, dom.bar, node.id());
		let ps = m.state::<PickerState>();
		ps.dom = Some(dom);
		ps.phone = phone;
		ps.tap = tap;
		ps.level = Some(level);
		node.id().clone_into(&mut ps.id);
		dom
	};
	m.slot = Some(dom.pv_slot);
	// Every size the fit reads (the sheet's, bar's and list's widths)
	// follows the node's box: a pane only growing taller changes no
	// region's width. The rows the engine wants mount in every fit pass.
	m.fit = Some(FitWhen { box_size: true, always: true, ..FitWhen::default() });
	cx.st.track_items(dom.rows);
	cx.ui
		.toggle_class(dom.pv_empty, "sf-hidden", !node.children().is_empty());
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let ui = &mut *cx.ui;
	// `title` is the sheet's heading here, not the common tooltip.
	ui.remove_attr(root, "title");
	let ps = m.state::<PickerState>();
	let null = Value::Null;
	let get = |k: &str| p.get(k).unwrap_or(&null);

	// Frame classes.
	let size = p
		.str("size")
		.filter(|s| matches!(*s, "md" | "lg" | "screen"))
		.unwrap_or("lg");
	for s in ["md", "lg", "screen"] {
		ui.toggle_class(root, &format!("sz-{s}"), s == size);
	}
	let layout = Layout::parse(p.str("layout"));
	for l in Layout::ALL {
		ui.toggle_class(root, &format!("lay-{}", l.class()), l == layout);
	}
	let modeless = p.get("modal") == Some(&Value::Bool(false));
	ps.modeless = modeless;
	ui.toggle_class(root, "pk-inline", modeless);
	ui.toggle_class(dom.dim, "sf-hidden", size == "screen" || modeless);
	if modeless {
		ui.remove_attr(dom.sheet, "aria-modal");
	} else {
		ui.set_attr(dom.sheet, "aria-modal", "true");
	}
	// Search in the list (`search: "list"`): the head row goes, the search
	// leads the column heads' row and the head actions top the scopes.
	// Snug rows (`density: "snug"`): shorter rows and group headers, tighter
	// rail and level (`.snug`).
	let snug = p.str("density") == Some("snug") && ps.phone.is_none() && !ps.tap;
	if snug != ps.snug {
		ps.snug = snug;
		ui.toggle_class(root, "snug", snug);
		ps.drawn.remove("order");
		let parts = ui.children(dom.sheet).to_vec();
		for part in parts {
			if snug {
				ui.style(part).set(P::Zoom, SNUG_SCALE);
			} else {
				ui.style(part).clear(P::Zoom);
			}
		}
	}
	let search_none = p.str("search") == Some("none") && ps.phone.is_none();
	ui.toggle_class(root, "sq-none", search_none);
	let inline = p.str("search") == Some("list") && ps.phone.is_none();
	if inline != ps.inline {
		ps.inline = inline;
		ui.toggle_class(root, "sq-list", inline);
		ps.homed = false;
		// The rows redraw their group heads with or without the columns',
		// and the icon becomes the search's glyph.
		ps.drawn.remove("columns");
		ps.drawn.remove("order");
		ps.drawn.remove("head");
	}
	// The fit places a sheet rising from the composer (`.at-composer` once
	// it found one).
	let anchor = p.get("anchor");
	let anchor_caret = anchor
		.and_then(Value::as_object)
		.and_then(|o| o.get("caret"))
		.and_then(Value::as_str)
		.map(str::to_owned);
	ps.at_composer = (anchor.and_then(Value::as_str) == Some("composer") || anchor_caret.is_some())
		&& ps.phone.is_none();
	ps.anchor_caret = if ps.at_composer { anchor_caret } else { None };
	if !ps.at_composer && ps.placed.take().is_some() {
		ui.remove_class(root, "at-composer");
		ui.remove_class(root, "drop");
		ui.remove_class(root, "moored");
	}
	// The preview: beside the list, under it, none, or (`aside`) a card of
	// its own beside an anchored md sheet, which a sheet without an anchor
	// draws as `side` and a phone not at all.
	let default_pv = if size == "md" { "none" } else { "side" };
	let preview = match p
		.str("preview")
		.filter(|s| matches!(*s, "side" | "below" | "none" | "aside"))
		.unwrap_or(default_pv)
	{
		"aside" if ps.phone.is_some() => "none",
		"aside" if !(ps.at_composer && size == "md") => "side",
		pv => pv,
	};
	for pv in ["side", "below", "none", "aside"] {
		ui.toggle_class(root, &format!("pv-{pv}"), pv == preview);
	}
	ps.pv_side = preview == "side";
	ui.toggle_class(dom.pv, "sf-hidden", preview == "none");
	// The aside card is the sheet's sibling, as the scope bar is: out of the
	// sheet's clip and glass, over the backdrop.
	let aside = preview == "aside";
	if aside != ps.aside {
		ps.aside = aside;
		ui.append(if aside { root } else { dom.center }, dom.pv);
		ps.aside_at = None;
		ui.remove_class(root, "aside-off");
	}
	// The search and scopes in a bar beside the sheet (`search: "bar"`),
	// which only an anchored sheet has a side for.
	let barred = p.str("search") == Some("bar") && ps.at_composer;
	if barred != ps.barred {
		ps.barred = barred;
		ui.toggle_class(root, "sq-bar", barred);
		ps.homed = false;
		ps.drawn.remove("bar");
	}
	// A list reading up from its bar (`flow: "up"`): the first entry sits by
	// the bar, at the bottom, and the sheet always rises.
	let up = barred && p.str("flow") == Some("up");
	if up != ps.up {
		ps.up = up;
		ui.toggle_class(root, "flow-up", up);
		ps.drawn.remove("order");
	}
	// The bar is where the query is typed (`anchor.query`): its anchor
	// editor leaves that part of its text, and its caret, to the pill. Not
	// on a phone, whose text input keeps its caret and selection on the
	// draft as typed.
	let elided = ps
		.anchor_caret
		.clone()
		.filter(|_| barred && !ps.tap)
		.zip(anchor_query(anchor));
	if elided.is_some() || ps.elides {
		ps.elides = elided.is_some();
		ui.toggle_class(root, "sq-held", ps.elides);
		view::elide(ui, cx.st, elided);
	}
	let focus = p.str("focus").unwrap_or("list");
	for f in ["list", "scopes", "tabs", "strip", "preview"] {
		ui.toggle_class(dom.sheet, &format!("f-{f}"), f == focus);
	}
	let state = p.str("state").unwrap_or("ready");
	for s in ["loading", "error"] {
		ui.toggle_class(root, &format!("st-{s}"), s == state);
	}

	// Head.
	if changed(
		&mut ps.drawn,
		"head",
		&json!([get("title"), get("subtitle"), get("icon"), get("placeholder"), get("noun")]),
	) {
		let icon = if ps.inline {
			Some(Icon::Search)
		} else {
			p.str("icon").and_then(icons::named).or(Some(Icon::List))
		};
		chips::set_icon(ui, dom.icon, icon);
		ui.clear_children(dom.title);
		// Without a title the head is the icon and the search alone; the
		// placeholder (else the noun) names the sheet.
		let title = p.text("title");
		let sub = p.text("subtitle");
		let plain = text::plain(&title);
		let untitled = plain.is_empty();
		ui.toggle_class(root, "no-title", untitled);
		ui.toggle_class(dom.title, "sf-hidden", untitled);
		if untitled {
			let name = p
				.str("placeholder")
				.or_else(|| p.str("noun"))
				.unwrap_or_default();
			ui.set_attr(dom.sheet, "aria-label", name.trim_end_matches('…').to_owned());
		} else {
			let t = el(ui, dom.title, Tag::Span, "t");
			text::append(ui, t, &title);
			if sub.is_empty() {
				ui.set_attr(dom.title, "title", plain.clone());
			} else {
				let s = el(ui, dom.title, Tag::Span, "sub");
				text::append(ui, s, &sub);
				ui.set_attr(dom.title, "title", format!("{plain} · {}", text::plain(&sub)));
			}
			ui.set_attr(dom.sheet, "aria-label", plain);
		}
	}
	let query = p.str("query");
	if changed(
		&mut ps.drawn,
		"search",
		&json!([get("query"), get("cursor"), get("placeholder"), get("noun")]),
	) {
		ui.toggle_class(dom.search, "sf-hidden", query.is_none());
		// Without a search an md sheet's head is the title's alone: it wraps
		// there whole, the subtitle under it (a question with its options).
		ui.toggle_class(root, "no-query", query.is_none());
		ui.clear_children(dom.search);
		// The bar's completion lives in the search line: drawn again with it.
		ps.drawn.remove("ghost");
		let q = query.unwrap_or("");
		ps.filtering = !q.is_empty();
		ui.toggle_class(root, "filtering", ps.filtering);
		ps.query = query.map(|q| (q.to_owned(), p.count("cursor")));
		ps.all = false;
		if q.is_empty() {
			let noun = p.str("noun").unwrap_or("items");
			let ph = p
				.str("placeholder")
				.map_or_else(|| tr!("picker_render.search_noun", noun = noun), str::to_owned);
			el(ui, dom.search, Tag::Span, "caret");
			text_el(ui, dom.search, "ph", &ph);
		} else {
			draw_query(ui, dom.search, q, p.count("cursor"), false);
		}
	}

	// Actions (the head's esc and the backdrop use the one bound to escape).
	if changed(&mut ps.drawn, "actions", get("actions")) {
		draw_actions(ui, dom, p.arr("actions"));
		// New buttons: the next fit measures them unfolded.
		ps.fold = Fold::None;
		ps.fold.apply(ui, root);
	}

	// Scopes. The active one follows the keys into sight; counts updating
	// leave a column scrolled by hand where it is.
	let opened = !ps.drawn.contains_key("scope");
	let moved =
		changed(&mut ps.drawn, "scope", get("scope")) | changed(&mut ps.drawn, "tab", get("tab"));
	ps.reveal_scope |= moved;
	ps.rescoped |= moved && !opened;
	let scope_style = p.str("scopeStyle");
	let rail = scope_style == Some("rail");
	ui.toggle_class(root, "sc-rail", rail);
	if changed(&mut ps.drawn, "scopes", &json!([get("scopes"), get("scope"), rail])) {
		ps.scopes = draw_scopes(ui, dom, p.arr("scopes"), p.str("scope"), rail);
	}

	if ps.barred {
		let fresh = changed(&mut ps.drawn, "bar", &json!([get("scopes"), get("scope")]));
		let bar = ps.bar.get_or_insert_with(|| bar::build(ui, root, ps.tap));
		if fresh {
			bar.draw(ui, p.arr("scopes"), p.str("scope"));
		}
		bar.type_in(ps.filtering);
	}

	// Tabs. A redrawn chip row starts scrolled to its start: the active
	// chip comes into sight.
	if changed(&mut ps.drawn, "tabs", &json!([get("tabs"), get("tab")])) {
		draw_tabs(ui, dom, p.arr("tabs"), p.str("tab"));
		ps.reveal_tab = true;
	}

	// Columns.
	let mut regrow = changed(&mut ps.drawn, "columns", get("columns"));
	if regrow {
		ps.columns = p
			.arr("columns")
			.iter()
			.filter_map(|c| {
				let c = Props(c.as_object()?);
				let fmt = Fmt::parse(c.str("format"));
				#[expect(clippy::cast_precision_loss, reason = "small ch counts")]
				let min = c
					.count("min")
					.map_or_default(|ch| ch as f32 * FACT_CH + 4.0);
				let width = fmt.width().max(min);
				Some(Column {
					id: c.str("id")?.to_owned(),
					head: c.str("head").unwrap_or("").to_owned(),
					fmt,
					priority: c.num("priority").unwrap_or(100.0),
					width,
					natural: width,
				})
			})
			.take(MAX_COLUMNS)
			.collect();
		// The search and its glyph wait in the head while their row is
		// rebuilt.
		if let Some(head) = ui.parent(dom.esc) {
			ui.insert_before(head, dom.search, Some(dom.count));
			let first = ui.children(head).first().copied();
			ui.insert_before(head, dom.icon, first);
		}
		ui.clear_children(dom.colhead);
		el(ui, dom.colhead, Tag::Span, "pk-ch-fill");
		draw_heads(ui, dom.colhead, &ps.columns);
		ps.homed = false;
		ps.heads = ps.columns.iter().any(|c| !c.head.is_empty());
		ps.hidden = u32::MAX;
	}

	// Catalog.
	let reset = changed(&mut ps.drawn, "items", get("items"));
	let now = cx.env.now;
	if reset {
		ps.items = p
			.arr("items")
			.iter()
			.filter_map(|v| Item::read(v, now))
			.collect();
		regrow = true;
	}
	// Patches apply on top of the catalog: again after it was replaced.
	if changed(&mut ps.drawn, "itemsPatch", &json!([get("itemsAdd"), get("itemsDel")])) || reset {
		for v in p.arr("itemsAdd") {
			if let Some((id, item)) = Item::read(v, now) {
				ps.items.insert(id, item);
			}
		}
		for id in p.arr("itemsDel").iter().filter_map(Value::as_str) {
			ps.items.remove(id);
		}
		regrow = true;
	}
	// Columns or values changed: `text` columns measure again.
	if regrow {
		measure_columns(&mut ps.columns, &ps.items);
		ps.fact_w.clear();
		let items = &ps.items;
		ps.lines.retain(|id, _| items.contains_key(id));
	}
	if changed(&mut ps.drawn, "hits", get("hits")) {
		ps.hits = p.obj("hits").map_or_default(|h| {
			h.0.iter()
				.map(|(k, v)| (k.clone(), ranges(Some(v))))
				.collect()
		});
		regrow = true;
	}
	if changed(&mut ps.drawn, "current", get("current")) {
		ps.current = p
			.arr("current")
			.iter()
			.filter_map(Value::as_str)
			.map(str::to_owned)
			.collect();
		ui.toggle_class(root, "has-cur", !ps.current.is_empty());
		regrow = true;
	}
	let mut arrive = false;
	let order_changed = changed(&mut ps.drawn, "order", get("order"));
	let window_changed = changed(&mut ps.drawn, "window", get("window"));
	if order_changed || window_changed || layout != ps.layout || regrow {
		let order = p.arr("order");
		// A phone's roles fold their fallbacks into the role's page.
		let folded = ps.phone.is_some() && p.str("noun") == Some("roles");
		let tracked = ps.selection_in_view(ui, ps.kz(cx.st.zoom));
		let old = std::mem::take(&mut ps.entries);
		let loaded = |o: &Value| {
			o.as_str()
				.filter(|id| ps.items.contains_key(*id) && !(folded && id.starts_with("fallback:")))
				.map(str::to_owned)
		};
		// A list reading down lays out the whole list of which `order` is
		// the window `at…`: placeholders where it has no item, as tall as
		// its first item.
		let window = p
			.obj("window")
			.filter(|_| !ps.up && layout != Layout::Tiles)
			.and_then(|w| Some((w.count("at")?, w.count("size")?.min(WINDOW_MAX))));
		let was_windowed = ps.windowed;
		ps.windowed = window.is_some();
		if window.is_some() {
			let first = order
				.iter()
				.find_map(loaded)
				.and_then(|id| ps.items.get(&id));
			let bare = Item::default();
			ps.pend_h = layout.row_h(Some(first.unwrap_or(&bare)), ps.density());
		} else {
			ps.asked = None;
		}
		let entries = if let Some((at, size)) = window {
			let mut entries = vec![Entry::Pending; size];
			for (slot, o) in entries.iter_mut().skip(at).zip(order) {
				if let Some(id) = loaded(o) {
					*slot = Entry::Item(id);
				}
			}
			entries
		} else if p.get("order").is_some() {
			order
				.iter()
				.filter_map(|o| match o {
					Value::String(id) => (ps.items.contains_key(id)
						&& !(folded && id.starts_with("fallback:")))
					.then(|| Entry::Item(id.clone())),
					Value::Object(g) => {
						let g = Props(g);
						g.get("group").map(|_| Entry::Group {
							label: g.text("label"),
							count: g.count("count").map(|c| c as u64),
						})
					},
					_ => None,
				})
				.collect()
		} else {
			let mut ids: Vec<(usize, String)> = p
				.arr("items")
				.iter()
				.enumerate()
				.filter_map(|(i, v)| Some((i, v.get("id")?.as_str()?.to_owned())))
				.filter(|(_, id)| ps.items.contains_key(id))
				.collect();
			ids.sort_by_key(|(i, _)| *i);
			ids.into_iter().map(|(_, id)| Entry::Item(id)).collect()
		};
		ps.entries = if ps.up { upward(entries) } else { entries };
		ps.first_group = if ps.windowed {
			None
		} else {
			ps.entries
				.iter()
				.position(|e| matches!(e, Entry::Group { .. }))
		};
		// A window moving over the same list is no new row set.
		let new_set =
			old != ps.entries && !(was_windowed && ps.windowed && window_moved(&old, &ps.entries));
		arrive = new_set && !old.is_empty();
		// Rows coming and going keep a selection the reader was watching in
		// view; a list scrolled away from it stays put however the live
		// updates (costs ticking, new activity) reshuffle it. A list reading
		// up stays by its bar.
		ps.reveal |= old.is_empty() || layout != ps.layout || ((tracked || ps.up) && new_set);
		ps.layout = layout;
		ps.sync_entries(ui, ps.kz(cx.st.zoom));
		ps.generation += 1;
		// The heads ride on the first group header when the list opens
		// with one; otherwise they get their own row.
		let own_row =
			ps.inline || (ps.heads && !matches!(ps.entries.first(), Some(Entry::Group { .. })));
		ui.toggle_class(dom.colhead, "sf-hidden", !own_row);
	}
	ps.arrive = arrive;

	// Selection.
	let selected = p.str("selected").map(str::to_owned);
	if selected != ps.selected {
		if ps.clicked.as_deref() != selected.as_deref() {
			ps.clicked = None;
		}
		ps.selected = selected;
		ps.reveal = true;
	}
	if let Some(i) = ps.selected_index() {
		let (y, h) = (ui.item_top(dom.rows, i) / ps.kz(cx.st.zoom), ps.entry_h(i));
		ui.remove_class(dom.selbar, "sf-hidden");
		ui.style(dom.selbar)
			.set(P::Transform, TransformFn::translate_y(y))
			.set(P::Height, h);
		set_attr_opt(
			ui,
			dom.rows,
			"aria-activedescendant",
			ps.selected.as_deref().map(|s| format!("pk-{s}")).as_deref(),
		);
	} else {
		ui.add_class(dom.selbar, "sf-hidden");
		ui.remove_attr(dom.rows, "aria-activedescendant");
	}

	if layout == Layout::Tiles
		&& changed(&mut ps.drawn, "tiles", &json!([ps.generation, ps.selected, get("columns")]))
	{
		draw_tiles(ui, dom, ps);
	}

	// Confirm strip over the selected row.
	if changed(&mut ps.drawn, "confirm", &json!([get("confirm"), get("selected"), ps.generation])) {
		let confirm = p.obj("confirm");
		let at = ps.selected_index();
		ps.confirm = confirm.is_some() && at.is_some();
		ui.toggle_class(dom.rows, "confirming", ps.confirm);
		ui.toggle_class(dom.confirm, "sf-hidden", !ps.confirm);
		ui.clear_children(dom.confirm);
		if let (Some(c), Some(i)) = (confirm, at) {
			let top = ui.item_top(dom.rows, i) / ps.kz(cx.st.zoom);
			ui.style(dom.confirm)
				.set(P::Top, top)
				.set(P::Height, ps.entry_h(i));
			chips::append_icon(ui, dom.confirm, Icon::Trash);
			let t = el(ui, dom.confirm, Tag::Span, "pk-ct");
			text::append(ui, t, &c.text("text"));
			// Their keys show in their tooltips (the keycaps are hidden, as
			// on the bar's buttons).
			let label = c
				.str("label")
				.map_or_else(|| tr!("picker_render.delete"), std::borrow::Cow::Borrowed);
			let yes = el(ui, dom.confirm, Tag::Button, "pk-btn danger");
			ui.set_attr(yes, "data-pk", "act");
			ui.set_attr(yes, "data-v", c.str("act").unwrap_or("confirm").to_owned());
			ui.set_attr(yes, "title", format!("{label}  {}", keys_title(&["enter".to_owned()])));
			ui.append_text(yes, &label);
			keycaps(ui, yes, &["enter".to_owned()]);
			let no = el(ui, dom.confirm, Tag::Button, "pk-btn");
			ui.set_attr(no, "data-pk", "act");
			ui.set_attr(no, "data-v", "cancel");
			ui.set_attr(
				no,
				"title",
				tr!("picker_render.keep_shortcut", keys = keys_title(&["esc".to_owned()])),
			);
			ui.append_text(no, &tr!("picker_render.keep"));
			keycaps(ui, no, &["esc".to_owned()]);
		}
	}

	// The search and head actions where `search` puts them.
	if !ps.homed {
		ps.homed = true;
		if ps.inline {
			let first = ui.children(dom.colhead).first().copied();
			ui.insert_before(dom.colhead, dom.icon, first);
			ui.insert_before(dom.colhead, dom.search, first);
			if let Some(body) = ui.parent(dom.scopes) {
				ui.insert_before(body, dom.hacts, Some(dom.scopes));
			}
		} else if let Some(head) = ui.parent(dom.esc) {
			let first = ui.children(head).first().copied();
			ui.insert_before(head, dom.icon, first);
			ui.insert_before(head, dom.search, Some(dom.count));
			ui.insert_before(head, dom.hacts, Some(dom.esc));
		}
		if ps.barred
			&& let Some(bar) = ps.bar.as_mut()
		{
			bar.adopt(ui, dom.search);
		}
	}

	// The bar completes the query with the selected item: what accepting it
	// adds (`completion`), else the rest of its label when that extends the
	// query, else its label; its icon in place of the search glyph, and its
	// last text fact in place of the scope's count.
	if ps.barred
		&& changed(
			&mut ps.drawn,
			"ghost",
			&json!([get("completion"), get("query"), ps.selected, ps.generation]),
		)
		&& let Some(bar) = &mut ps.bar
	{
		let item = ps.selected.as_ref().and_then(|id| ps.items.get(id));
		let q = query.unwrap_or_default();
		let ghost = match (p.str("completion").filter(|c| !c.is_empty()), item) {
			(Some(rest), _) => bar::Ghost::Rest(rest.to_owned()),
			(None, Some(item)) => {
				let label = text::plain(&item.label);
				match label.get(..q.len()) {
					Some(head) if !q.is_empty() && head.eq_ignore_ascii_case(q) => {
						bar::Ghost::Rest(label[q.len()..].to_owned())
					},
					_ => bar::Ghost::Label(label),
				}
			},
			(None, None) => bar::Ghost::None,
		};
		let fact = item.and_then(|item| {
			ps.columns
				.iter()
				.rev()
				.find_map(|c| match item.fact(&c.id)? {
					Fact::Text(t) => Some(text::plain(t)).filter(|t| !t.is_empty()),
					Fact::Num(_) => None,
				})
		});
		bar.complete(ui, bar::Shown {
			id: item.and_then(|_| ps.selected.clone()),
			ghost,
			icon: item.and_then(|item| item.icon),
			fact,
		});
	}

	// Strip, level.
	if changed(&mut ps.drawn, "strip", get("strip")) {
		draw_strip(ui, dom, p.obj("strip"));
	}
	if changed(&mut ps.drawn, "level", get("level"))
		&& let Some(lv) = &mut ps.level
	{
		picker_level::draw(ui, lv, p.obj("level"));
	}
	if let Some(ph) = &mut ps.phone {
		picker_phone::render(ui, ph, &ps.drawn, p.get("level").is_some());
	}

	// Count, states: a window's list counts whole.
	let shown = if ps.windowed {
		ps.entries.len()
	} else {
		ps.entries
			.iter()
			.filter(|e| matches!(e, Entry::Item(_)))
			.count()
	} as u64;
	let total = p.count("total").map(|t| t as u64);
	let count = match (state, total) {
		("loading", _) => "…".to_owned(),
		(_, Some(t)) if t != shown => format!("{} of {}", thousands(shown), thousands(t)),
		_ => thousands(shown),
	};
	if ui.text_content(dom.count) != count {
		ui.set_text(dom.count, &count);
	}
	if changed(
		&mut ps.drawn,
		"state",
		&json!([
			state,
			get("message"),
			get("empty"),
			shown == 0,
			get("query"),
			get("noun"),
			get("actions")
		]),
	) {
		draw_state(ui, dom, p, state, shown == 0);
	}
	let listing = state != "loading" && state != "error" && shown > 0;
	ui.toggle_class(dom.list, "sf-hidden", !listing);
	ui.toggle_class(dom.colhead, "pk-off", !listing && !ps.inline);
	ps.fill(ui, &mut cx.st.clocks.timers, now);
	crate::agents::picker(cx, node, root);
}

/// The action bar (plus the head's esc target). Secondary actions sit on
/// the left, those flagged `end` on the right, and the primary one last,
/// in the corner, as in a macOS sheet. The head's esc button shows only
/// when no bar action is bound to escape, or once a tight bar folds that
/// action away ([`Fold`]).
fn draw_actions<A: 'static>(ui: &mut Ui<A>, dom: Dom, actions: &[Value]) {
	ui.clear_children(dom.bar);
	ui.clear_children(dom.hacts);
	let mut close = None;
	let mut folds = false;
	let mut spacer = false;
	let mut in_bar = false;
	let (primary, rest): (Vec<Props<'_>>, Vec<Props<'_>>) = actions
		.iter()
		.filter_map(|a| a.as_object().map(Props))
		.partition(|a| a.flag("primary"));
	for a in rest.into_iter().chain(primary) {
		let Some(id) = a.str("id") else { continue };
		let label = a.str("label").unwrap_or(id);
		let keys: Vec<String> = a
			.arr("keys")
			.iter()
			.filter_map(Value::as_str)
			.map(str::to_owned)
			.collect();
		if a.flag("head") {
			draw_head_action(ui, dom.hacts, a, id, label, &keys);
			continue;
		}
		in_bar = true;
		let escape = keys.iter().any(|k| matches!(k.as_str(), "escape" | "esc"));
		let primary = a.flag("primary");
		if escape {
			close = Some(id.to_owned());
			folds = !primary;
		}
		if (a.flag("end") || primary) && !spacer {
			el(ui, dom.bar, Tag::Span, "pk-bar-fill");
			spacer = true;
		}
		let b = el(ui, dom.bar, Tag::Button, "pk-btn");
		ui.toggle_class(b, "primary", primary);
		// A tight bar folds this one into the head's esc ([`Fold::Esc`]).
		ui.toggle_class(b, "esc", escape && !primary);
		ui.toggle_class(b, "danger", a.flag("danger"));
		if let Some(on) = a.bool("on") {
			ui.toggle_class(b, "on", on);
			ui.set_attr(b, "aria-pressed", if on { "true" } else { "false" });
		}
		ui.set_attr(b, "data-pk", "act");
		ui.set_attr(b, "data-v", id.to_owned());
		text_el(ui, b, "lbl", label);
		keycaps(ui, b, &keys);
		let reason = disabled(a.get("disabled"));
		let title = match &reason {
			Some(r) if !r.is_empty() => r.clone(),
			_ if keys.is_empty() => label.to_owned(),
			_ => format!("{label}  {}", keys_title(&keys)),
		};
		ui.set_attr(b, "title", title);
		if reason.is_some() {
			ui.add_class(b, "off");
			ui.set_attr(b, "aria-disabled", "true");
		}
	}
	ui.toggle_class(dom.bar, "sf-hidden", !in_bar);
	let no_hacts = ui.children(dom.hacts).is_empty();
	ui.toggle_class(dom.hacts, "sf-hidden", no_hacts);
	ui.toggle_class(dom.esc, "dup", close.is_some());
	ui.toggle_class(dom.esc, "folds", folds);
	let close = close.unwrap_or_else(|| "close".to_owned());
	ui.set_attr(dom.esc, "data-v", close.clone());
	ui.set_attr(dom.esc, "title", tr!("picker_render.close_esc"));
	ui.set_attr(dom.dim, "data-v", close);
}

/// Head action `a` (`head: true`): an icon-only button in the head (its
/// `icon`, else its label's initial), the label and keys as tooltip, `on`
/// pressed, `disabled` dimmed and silent.
fn draw_head_action<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	a: Props<'_>,
	id: &str,
	label: &str,
	keys: &[String],
) {
	let b = el(ui, parent, Tag::Button, "pk-hact");
	ui.set_attr(b, "data-pk", "act");
	ui.set_attr(b, "data-v", id.to_owned());
	ui.set_attr(b, "aria-label", label.to_owned());
	if let Some(icon) = a.str("icon").and_then(icons::named) {
		chips::append_icon(ui, b, icon);
	} else {
		text_el(ui, b, "pk-hact-l", &label.chars().take(1).collect::<String>());
	}
	if let Some(on) = a.bool("on") {
		ui.toggle_class(b, "on", on);
		ui.set_attr(b, "aria-pressed", if on { "true" } else { "false" });
	}
	let reason = disabled(a.get("disabled"));
	let title = match &reason {
		Some(r) if !r.is_empty() => r.clone(),
		_ if keys.is_empty() => label.to_owned(),
		_ => format!("{label}  {}", keys_title(keys)),
	};
	ui.set_attr(b, "title", title);
	if reason.is_some() {
		ui.add_class(b, "off");
		ui.set_attr(b, "aria-disabled", "true");
	}
}

/// The scope column, or the icon `rail` (group heads become separators,
/// labels tooltips, and it never folds into the head); returns `(id,
/// label)` pairs for the narrow menu.
fn draw_scopes<A: 'static>(
	ui: &mut Ui<A>,
	dom: Dom,
	scopes: &[Value],
	active: Option<&str>,
	rail: bool,
) -> Vec<(String, String)> {
	ui.clear_children(dom.scopes);
	let mut out = Vec::new();
	let mut group: Option<&str> = None;
	let mut active_label = None;
	for s in scopes {
		let Some(s) = s.as_object().map(Props) else {
			continue;
		};
		let Some(id) = s.str("id") else { continue };
		let g = s.str("group");
		if g != group {
			if let Some(g) = g.filter(|_| !rail) {
				let h = el(ui, dom.scopes, Tag::Div, "pk-sgh");
				ui.set_attr(h, "role", "presentation");
				ui.append_text(h, g);
			} else if !out.is_empty() {
				el(ui, dom.scopes, Tag::Div, "pk-ssep");
			}
			group = g;
		}
		let label = s.text("label");
		let plain = text::plain(&label);
		let row = el(ui, dom.scopes, Tag::Div, "pk-scope nav-row");
		let on = Some(id) == active;
		ui.toggle_class(row, "on", on);
		ui.set_attr(row, "role", "tab");
		ui.set_attr(row, "aria-selected", if on { "true" } else { "false" });
		ui.set_attr(row, "data-pk", "scope");
		ui.set_attr(row, "data-v", id.to_owned());
		if let Some(mark) = mark(s.get("mark")) {
			draw_mark(ui, row, &mark);
		} else if let Some(icon) = s.str("icon").and_then(icons::named) {
			chips::append_icon(ui, row, icon);
		} else {
			el(ui, row, Tag::Span, "pk-mark none");
		}
		let l = el(ui, row, Tag::Span, "lbl");
		text::append(ui, l, &label);
		let meta = el(ui, row, Tag::Span, "meta");
		if let Some(dot) = tone(s.get("dot")) {
			let d = el(ui, meta, Tag::Span, "pk-dot");
			ui.set_attr(d, "data-tone", dot);
		}
		if let Some(n) = s.count("count") {
			ui.append_text(meta, &thousands(n as u64));
		}
		if let Some(reason) = disabled(s.get("disabled")) {
			ui.set_attr(row, "aria-disabled", "true");
			let lock = el(ui, row, Tag::Span, "pk-lock");
			chips::append_icon(ui, lock, Icon::KeyRound);
			let reason = if reason.is_empty() {
				format!("{plain} is unavailable")
			} else {
				reason
			};
			ui.set_attr(row, "title", format!("{reason}  ⏎"));
			// Not `.off`: a disabled scope still sends its action, and the
			// program runs its sign-in path for it.
			ui.add_class(row, "dis");
		}
		if on {
			active_label = Some(plain.clone());
		}
		let count = s
			.count("count")
			.map_or_default(|n| format!("  {}", thousands(n as u64)));
		if rail {
			ui.set_attr(row, "aria-label", plain.clone());
			// A disabled scope's reason already titles it.
			if ui.attr(row, "title").is_none() {
				ui.set_attr(row, "title", format!("{plain}{count}"));
			}
		}
		out.push((id.to_owned(), format!("{plain}{count}")));
	}
	ui.toggle_class(dom.scopes, "sf-hidden", out.is_empty());
	ui.toggle_class(dom.scopebtn, "has", !out.is_empty() && !rail);
	ui.clear_children(dom.scopebtn);
	text_el(
		ui,
		dom.scopebtn,
		"lbl",
		&active_label
			.as_deref()
			.map_or_else(|| tr!("picker_render.scope"), std::borrow::Cow::Borrowed),
	);
	chips::append_icon(ui, dom.scopebtn, Icon::Chev);
	ui.set_attr(dom.scopebtn, "title", tr!("picker_render.scope"));
	out
}

/// A tab's glyph: its `icon`, else omp's model categories by id, else an icon
/// named like the id.
fn tab_icon(t: Props<'_>, id: &str) -> Option<Icon> {
	if let Some(icon) = t.str("icon").and_then(icons::named) {
		return Some(icon);
	}
	Some(match id {
		"all" => Icon::Grid,
		"chat" => Icon::Message,
		"tiny" => Icon::Bolt,
		"tts" => Icon::Volume,
		"stt" => Icon::Mic,
		"judge" => Icon::Scale,
		"embedding" => Icon::Binary,
		"rerank" => Icon::ListOrdered,
		_ => return icons::named(id),
	})
}

/// The tab row: a segmented control for up to four, chips beyond. A chip is
/// its glyph, then the label and count (`span.pk-tab-t`), which sheets may
/// leave to its tooltip (`Chat · 617`).
fn draw_tabs<A: 'static>(ui: &mut Ui<A>, dom: Dom, tabs: &[Value], active: Option<&str>) {
	ui.clear_children(dom.tabs);
	let seg = tabs.len() <= 4;
	ui.toggle_class(dom.tabs, "seg", seg);
	ui.toggle_class(dom.tabs, "chips", !seg);
	let wrap = el(ui, dom.tabs, Tag::Div, "pk-tabs-in");
	for t in tabs {
		let Some(t) = t.as_object().map(Props) else {
			continue;
		};
		let Some(id) = t.str("id") else { continue };
		let b = el(ui, wrap, Tag::Button, "pk-tab");
		let on = Some(id) == active;
		ui.toggle_class(b, "on", on);
		ui.set_attr(b, "role", "tab");
		ui.set_attr(b, "aria-selected", if on { "true" } else { "false" });
		ui.set_attr(b, "data-pk", "tab");
		ui.set_attr(b, "data-v", id.to_owned());
		if let Some(icon) = tab_icon(t, id) {
			chips::append_icon(ui, b, icon);
		}
		let words = el(ui, b, Tag::Span, "pk-tab-t");
		let l = el(ui, words, Tag::Span, "lbl");
		let label = t.text("label");
		text::append(ui, l, &label);
		let mut tip = text::plain(&label);
		if let Some(n) = t.count("count") {
			let n = thousands(n as u64);
			text_el(ui, words, "n", &n);
			tip = format!("{tip} · {n}");
		}
		ui.set_attr(b, "title", tip.clone());
		ui.set_attr(b, "aria-label", tip);
	}
	ui.toggle_class(dom.tabs, "sf-hidden", tabs.is_empty());
}

/// Draws a `tiles` picker's items left to right: each tile its icon (named
/// in `data-icon`), label, short name (the first column's fact) and other
/// facts, which `.tf-*` faces show or drop; then lights them
/// ([`mark_tiles`]).
fn draw_tiles<A: 'static>(ui: &mut Ui<A>, dom: Dom, ps: &PickerState) {
	ui.clear_children(dom.tiles);
	for entry in &ps.entries {
		let Entry::Item(id) = entry else { continue };
		let Some(item) = ps.items.get(id) else {
			continue;
		};
		let t = el(ui, dom.tiles, Tag::Div, "pk-cell");
		ui.set_attr(t, "role", "option");
		ui.set_attr(t, "data-pk", "row");
		ui.set_attr(t, "data-v", id.clone());
		ui.set_attr(t, "id", format!("pk-{id}"));
		ui.toggle_class(t, "off", item.disabled.is_some());
		set_attr_opt(ui, t, "aria-disabled", item.disabled.is_some().then_some("true"));
		set_attr_opt(ui, t, "data-icon", item.icon.map(Icon::name));
		set_attr_opt(ui, t, "data-tone", item.tone.as_deref());
		if let Some(icon) = item.icon {
			let ic = el(ui, t, Tag::Span, "pk-cell-ic");
			chips::append_icon(ui, ic, icon);
		}
		let label = el(ui, t, Tag::Span, "pk-cell-l");
		text::append(ui, label, &item.label);
		let mut facts = ps.columns.iter().map(|c| item.fact(&c.id));
		if let Some(Some(short)) = facts.next() {
			let s = el(ui, t, Tag::Span, "pk-cell-s");
			append_fact(ui, s, short);
		}
		for fact in facts.flatten() {
			let n = el(ui, t, Tag::Span, "pk-cell-n");
			append_fact(ui, n, fact);
		}
	}
	mark_tiles(ui, ps);
}

/// Writes `fact` into `e`: its spans, a number compact.
fn append_fact<A: 'static>(ui: &mut Ui<A>, e: NodeId, fact: &Fact) {
	match fact {
		Fact::Text(spans) => text::append(ui, e, spans),
		Fact::Num(v) => {
			ui.append_text(e, &compact(*v));
		},
	}
}

/// Lights `ps`'s selected tile (`.sel`) and the one under the pointer
/// (`.hot`), and writes the line under the tiles for the hovered one, else
/// the selected one: its short name, then its `detail`.
pub(super) fn mark_tiles<A: 'static>(ui: &mut Ui<A>, ps: &PickerState) {
	let Some(dom) = ps.dom else { return };
	let is = |v: Option<&str>, id: Option<&String>| v.is_some() && v == id.map(String::as_str);
	for t in ui.children(dom.tiles).to_vec() {
		let v = ui
			.attr(t, "data-v")
			.and_then(|v| v.text())
			.map(|v| v.into_owned());
		let sel = is(v.as_deref(), ps.selected.as_ref());
		ui.toggle_class(t, "sel", sel);
		ui.set_attr(t, "aria-selected", if sel { "true" } else { "false" });
		ui.toggle_class(t, "hot", is(v.as_deref(), ps.hot.as_ref()));
	}
	ui.clear_children(dom.tdesc);
	let shown = ps
		.hot
		.iter()
		.chain(&ps.selected)
		.find_map(|id| ps.items.get(id));
	set_attr_opt(ui, dom.tdesc, "data-icon", shown.and_then(|i| i.icon).map(Icon::name));
	let Some(item) = shown else { return };
	if let Some(short) = ps.columns.first().and_then(|c| item.fact(&c.id)) {
		let k = el(ui, dom.tdesc, Tag::Span, "k");
		append_fact(ui, k, short);
	}
	let d = el(ui, dom.tdesc, Tag::Span, "d");
	text::append(ui, d, &item.detail);
}

/// The chip strip docked above the action bar.
fn draw_strip<A: 'static>(ui: &mut Ui<A>, dom: Dom, strip: Option<Props<'_>>) {
	ui.clear_children(dom.strip);
	let Some(s) = strip else {
		ui.add_class(dom.strip, "sf-hidden");
		return;
	};
	ui.remove_class(dom.strip, "sf-hidden");
	let label = s.text("label");
	if !label.is_empty() {
		let l = el(ui, dom.strip, Tag::Span, "pk-strip-l");
		text::append(ui, l, &label);
	}
	let chips_el = el(ui, dom.strip, Tag::Div, "pk-strip-chips");
	let selected = s.str("selected");
	for c in s.arr("items") {
		let Some(c) = c.as_object().map(Props) else {
			continue;
		};
		let Some(id) = c.str("id") else { continue };
		let b = el(ui, chips_el, Tag::Button, "pk-schip");
		let on = c.flag("on");
		ui.toggle_class(b, "on", on);
		ui.toggle_class(b, "sel", Some(id) == selected);
		ui.set_attr(b, "role", "switch");
		ui.set_attr(b, "aria-checked", if on { "true" } else { "false" });
		ui.set_attr(b, "data-pk", "strip");
		ui.set_attr(b, "data-v", id.to_owned());
		if let Some(dot) = c.str("dot") {
			let d = el(ui, b, Tag::I, "pk-cdot");
			ui.style(d).text(
				P::Background,
				&crate::tokens::fill_color(dot).unwrap_or_else(|| "var(--t3)".to_owned()),
			);
		}
		let l = el(ui, b, Tag::Span, "lbl");
		text::append(ui, l, &c.text("label"));
	}
}

/// Loading skeleton, error card and empty states in the list area.
fn draw_state<A: 'static>(ui: &mut Ui<A>, dom: Dom, p: Props<'_>, state: &str, empty: bool) {
	ui.clear_children(dom.state);
	for c in ["loading", "error", "empty"] {
		ui.remove_class(dom.state, c);
	}
	let action = |ui: &mut Ui<A>, parent: NodeId, id: &str, label: &str, keys: &[String]| {
		let b = el(ui, parent, Tag::Button, "pk-btn");
		ui.set_attr(b, "data-pk", "act");
		ui.set_attr(b, "data-v", id.to_owned());
		text_el(ui, b, "lbl", label);
		keycaps(ui, b, keys);
	};
	let find_action = |pred: &dyn Fn(Props<'_>) -> bool| {
		p.arr("actions")
			.iter()
			.filter_map(|a| a.as_object().map(Props))
			.find(|a| pred(*a))
			.and_then(|a| {
				let keys = a
					.arr("keys")
					.iter()
					.filter_map(Value::as_str)
					.map(str::to_owned)
					.collect::<Vec<_>>();
				Some((a.str("id")?.to_owned(), a.str("label").unwrap_or("").to_owned(), keys))
			})
	};
	match state {
		"loading" => {
			ui.add_class(dom.state, "loading");
			ui.set_attr(dom.state, "aria-busy", "true");
			for i in 0..SKELETON_ROWS {
				let r = el(ui, dom.state, Tag::Div, "pk-sk");
				skeleton_bars(ui, r, i);
			}
		},
		"error" => {
			ui.add_class(dom.state, "error");
			ui.remove_attr(dom.state, "aria-busy");
			let card = el(ui, dom.state, Tag::Div, "pk-err");
			ui.set_attr(card, "role", "alert");
			let ic = el(ui, card, Tag::Span, "ic");
			chips::append_icon(ui, ic, Icon::Warn);
			let msg = el(ui, card, Tag::Div, "msg");
			text::append(ui, msg, &p.text("message"));
			if let Some((id, label, keys)) = find_action(&|a| a.str("id") == Some("retry")) {
				action(ui, card, &id, if label.is_empty() { "Retry" } else { &label }, &keys);
			}
		},
		_ if empty => {
			ui.add_class(dom.state, "empty");
			ui.remove_attr(dom.state, "aria-busy");
			let q = p.str("query").unwrap_or("").trim();
			let noun = p.str("noun").unwrap_or("items");
			let box_ = el(ui, dom.state, Tag::Div, "pk-empty");
			if q.is_empty() {
				let t = el(ui, box_, Tag::Div, "t");
				let empty = p.text("empty");
				if empty.is_empty() {
					ui.append_text(t, &tr!("picker_render.no_items", noun = noun));
				} else {
					text::append(ui, t, &empty);
				}
				if let Some((id, label, keys)) =
					find_action(&|a| a.arr("keys").iter().any(|k| k.as_str() == Some("tab")))
				{
					action(ui, box_, &id, &label, &keys);
				}
			} else {
				text_el(ui, box_, "t", &tr!("picker_render.no_matches", noun = noun, query = q));
				action(ui, box_, "clear", &tr!("picker_render.clear_search"), &["esc".to_owned()]);
			}
		},
		_ => {
			ui.remove_attr(dom.state, "aria-busy");
			ui.add_class(dom.state, "sf-hidden");
			return;
		},
	}
	ui.remove_class(dom.state, "sf-hidden");
}
