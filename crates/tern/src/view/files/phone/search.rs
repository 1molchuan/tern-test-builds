//! Search (files-browse-06 A): the thumb zone's pill becomes the field and
//! rides the keyboard up; scope chips choose the whole root, this folder, or
//! ignored files too (the desktop's Search Ignored Files, made visible).
//! Results are the tree's filter ([`filetree::set_filter`]): each a strong
//! leaf with the hit marked over its dim folder. Return opens the top hit;
//! Cancel puts the folder back as it was.

use stencil_icons::{Entry as IconEntry, Icon as FileIcon};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, EventKind, Key, NodeId, Tag, ui};

use super::gesture::{self, Target};
use crate::{
	filetree,
	view::{
		Tern,
		touch::{self, Haptic},
	},
};

/// Most results listed.
const SHOWN: usize = 200;

/// The search in progress.
pub struct Search {
	/// Only under the shown folder.
	here:  bool,
	/// The field.
	input: NodeId,
}

/// Starts searching: the pill becomes the field, the keyboard rises.
pub fn start(app: &mut Tern) {
	super::acts::dismiss(app);
	gesture::reset(app);
	app.tree.phone.picked = None;
	app.tree.phone.search = Some(Search { here: false, input: NodeId::default() });
	app.tree.phone.listed = None;
	app.tree.phone.chrome = None;
	app.render();
	if let Some(input) = app.tree.phone.search.as_ref().map(|s| s.input) {
		app.ui.focus(input);
	}
}

/// Cancel: the folder comes back with its scroll.
pub fn cancel(app: &mut Tern) {
	if app.tree.phone.search.take().is_none() {
		return;
	}
	filetree::set_filter(&mut app.session, "");
	app.tree.phone.listed = None;
	app.tree.phone.chrome = None;
	app.ui.blur();
	super::restore_scroll(app);
	app.render();
}

/// The field and Cancel in the thumb zone; the scope chips under the nav.
pub fn bar(app: &mut Tern) {
	let bar = app.tree.phone.dom.bar;
	let query = app
		.session
		.files
		.root()
		.and_then(|r| r.filter.as_ref())
		.map_or_default(|f| f.query.clone());
	let ui = &mut app.ui;
	ui.clear_children(bar);
	ui.remove_attr(bar, "hidden");
	ui.add_class(bar, "find");
	let pill = ui!(ui, bar => <label class="fb-spill field"><i:search/></label>).root;
	let input = ui.create(Tag::Input);
	ui.add_class(input, "fb-sin");
	ui.set_attr(input, "type", "search");
	ui.set_attr(input, "placeholder", stencil_i18n::tr!("files_carly.files_phone_search.search"));
	ui.set_attr(
		input,
		"aria-label",
		stencil_i18n::tr!("files_carly.files_phone_search.search_files"),
	);
	ui.set_attr(input, "spellcheck", "false");
	ui.set_attr(input, "autocapitalize", "off");
	ui.set_attr(input, "enterkeyhint", "open");
	ui.append(pill, input);
	ui.set_input_value(input, &query);
	ui.on(input, EventKind::Input, move |app: &mut Tern, _: &mut Event| {
		let q = app.ui.input_value(input).to_owned();
		filetree::set_filter(&mut app.session, &q);
		app.render();
	});
	ui.on(input, EventKind::KeyDown, |app: &mut Tern, ev: &mut Event| {
		if ev.key == Some(Key::Enter) {
			ev.prevent();
			open_top(app);
		}
	});
	ui!(ui, bar =>
		<button class="fb-cancel tp-press tp-btn" type="button" on:click={|app: &mut Tern, _| cancel(app)}>{stencil_i18n::tr!("files_carly.files_phone_search.cancel")}</button>
	);
	let was = app.tree.phone.search.as_ref().map(|s| s.input);
	if let Some(s) = app.tree.phone.search.as_mut() {
		s.input = input;
	}
	// The field rebuilt under the finger keeps the keyboard.
	if was.is_some_and(|w| app.ui.focused() == Some(w) || w == NodeId::default()) {
		app.ui.focus(input);
	}
	chips(app);
}

/// The scope chips: All of the root · In the folder · + Ignored.
fn chips(app: &mut Tern) {
	let chips = app.tree.phone.dom.chips;
	let here = app.tree.phone.search.as_ref().is_some_and(|s| s.here);
	let ignored = app.session.settings.file_tree.search_ignored;
	let root = super::root_name(app);
	let folder = super::leaf(app, &app.tree.phone.dir);
	let at_root = app.tree.phone.dir.is_empty();
	let ui = &mut app.ui;
	ui.clear_children(chips);
	ui.remove_attr(chips, "hidden");
	let add = |ui: &mut stencil_ui::Ui<Tern>, label: String, on: bool, f: fn(&mut Tern)| {
		let b = ui!(ui, chips =>
			<button class="fb-chip tp-press tp-btn" type="button" role="radio"
				on:click={move |app: &mut Tern, _| {
					touch::haptic(app, Haptic::Selection);
					f(app);
				}}>{label}</button>
		)
		.root;
		ui.toggle_class(b, "on", on);
		ui.set_attr(b, "aria-checked", if on { "true" } else { "false" });
	};
	add(
		ui,
		stencil_i18n::tr!(
			"files_carly.files_phone_search.all_of_root",
			root = stencil_i18n::Arg::display(&root)
		),
		!here,
		|app| set_here(app, false),
	);
	if !at_root {
		add(
			ui,
			stencil_i18n::tr!(
				"files_carly.files_phone_search.in_folder",
				folder = stencil_i18n::Arg::display(&folder)
			),
			here,
			|app| set_here(app, true),
		);
	}
	add(
		ui,
		stencil_i18n::tr!("files_carly.files_phone_search.ignored").into_owned(),
		ignored,
		|app| {
			let s = &mut app.session.settings.file_tree;
			s.search_ignored = !s.search_ignored;
			app.session.save_settings();
			filetree::rebuild_rows(&mut app.session);
			let q = app
				.session
				.files
				.root()
				.and_then(|r| r.filter.as_ref())
				.map_or_default(|f| f.query.clone());
			filetree::set_filter(&mut app.session, &q);
			app.tree.phone.built = None;
			app.tree.phone.listed = None;
			app.render();
		},
	);
}

/// Searches the folder (`true`) or the whole root.
fn set_here(app: &mut Tern, here: bool) {
	if let Some(s) = app.tree.phone.search.as_mut() {
		s.here = here;
	}
	app.tree.phone.listed = None;
	app.tree.phone.chrome = None;
	app.render();
}

/// The results, best first: (root-relative path, a folder).
fn results(app: &Tern) -> Vec<(Vec<u8>, bool)> {
	let Some(root) = app.session.files.root() else {
		return Vec::new();
	};
	let Some(f) = root.filter.as_ref().filter(|f| f.answered) else {
		return Vec::new();
	};
	let here = app.tree.phone.search.as_ref().is_some_and(|s| s.here);
	let dir = &app.tree.phone.dir;
	let best = f.sel.cursor().copied();
	let mut out: Vec<(Vec<u8>, bool)> = Vec::new();
	for row in f.flat.rows() {
		let node = row.tail;
		if !f.matched.contains(&node) {
			continue;
		}
		let rel = f.tree.rel(node);
		if here && !(rel.starts_with(dir) && rel.get(dir.len()) == Some(&b'/')) {
			continue;
		}
		let item = (rel, f.tree.kind(node).is_dir());
		if Some(node) == best {
			out.insert(0, item);
		} else {
			out.push(item);
		}
		if out.len() >= SHOWN {
			break;
		}
	}
	out
}

/// Rebuilds the results when they changed.
pub fn sync(app: &mut Tern) {
	use std::hash::{Hash, Hasher};
	let list = app.tree.phone.dom.list;
	let query = app
		.session
		.files
		.root()
		.and_then(|r| r.filter.as_ref())
		.map_or_default(|f| (f.query.clone(), f.generation, f.answered, f.done));
	let found = results(app);
	let mut h = stencil_hash::hasher();
	4u8.hash(&mut h);
	query.hash(&mut h);
	found.hash(&mut h);
	let key = h.finish();
	if app.tree.phone.listed == Some(key) {
		return;
	}
	app.tree.phone.listed = Some(key);
	super::changed::clear(app, list);
	let q = query.0;
	let ui = &mut app.ui;
	if q.is_empty() {
		ui!(ui, list => <p class="fb-hint">{stencil_i18n::tr!("files_carly.files_phone_search.type_a_name_or_part_of_a_path")}</p>);
		return;
	}
	if found.is_empty() {
		let text = if query.3 {
			stencil_i18n::tr!(
				"files_carly.files_phone_search.nothing_matches_q",
				q = stencil_i18n::Arg::display(&q)
			)
		} else {
			stencil_i18n::tr!("files_carly.files_phone_search.searching").into_owned()
		};
		ui!(ui, list => <p class="fb-hint">{text}</p>);
		return;
	}
	let head = ui!(ui, list =>
		<div class="fb-sect"><span class="fb-sect-t">{stencil_i18n::tr!("files_carly.files_phone_search.names_matching_q", q = stencil_i18n::Arg::display(&q))}</span><span class="fb-sect-n">{found.len().to_string()}</span></div>
	)
	.root;
	let _ = head;
	let group = ui!(ui, list => <div class="fb-grp" role="list" aria-label={stencil_i18n::tr!("files_carly.files_phone_search.results")}/>).root;
	for (k, (rel, dir)) in found.into_iter().enumerate() {
		let text = String::from_utf8_lossy(&rel).into_owned();
		let (parent, name) = text
			.rsplit_once('/')
			.map_or(("", text.as_str()), |(d, n)| (d, n));
		let ui = &mut app.ui;
		let node = ui.create(Tag::Div);
		ui.add_class(node, "fb-row");
		ui.add_class(node, "tp-press");
		ui.set_attr(node, "role", "listitem");
		ui.set_attr(node, "tabindex", "0");
		ui.toggle_class(node, "top", k == 0);
		ui.append(group, node);
		let slide = ui!(ui, node => <div class="fb-slide"/>).root;
		let ic = ui!(ui, slide => <span class="fb-ic" aria-hidden="true"/>).root;
		let icon = FileIcon::for_entry(
			name,
			if dir {
				IconEntry::Folder { open: false }
			} else {
				IconEntry::File { exec: false }
			},
		);
		Component::<Tern>::mount(icon, ui, ic);
		let tx = ui!(ui, slide => <span class="fb-tx"/>).root;
		let n = ui!(ui, tx => <span class="fb-n"/>).root;
		mark(ui, n, name, &q);
		ui!(ui, tx => <span class="fb-sb">{if parent.is_empty() { String::from("./") } else { format!("{parent}/") }}</span>);
		if k == 0 {
			ui!(ui, slide => <span class="fb-tr"><span class="fb-kbd">{stencil_i18n::tr!("files_carly.files_phone_search.open")}</span></span>);
		}
		ui.set_attr(
			node,
			"aria-label",
			stencil_i18n::tr!(
				"files_carly.files_phone_search.name_in_parent",
				name = stencil_i18n::Arg::display(&name),
				parent = stencil_i18n::Arg::display(&parent)
			),
		);
		app.tree
			.phone
			.targets
			.insert(node, Target::Entry { rel, dir });
		gesture::bind(app, node);
	}
}

/// Writes `name` into `n` with `q`'s characters marked: the substring when
/// it has one, else each in turn.
fn mark(ui: &mut stencil_ui::Ui<Tern>, n: NodeId, name: &str, q: &str) {
	let lower = name.to_lowercase();
	let ql = q.to_lowercase();
	let leaf_q = ql.rsplit('/').next().unwrap_or(&ql);
	if let Some(at) = lower
		.find(leaf_q)
		.filter(|_| !leaf_q.is_empty() && lower.len() == name.len())
	{
		ui.append_text(n, &name[..at]);
		ui!(ui, n => <mark>{name[at..at + leaf_q.len()].to_owned()}</mark>);
		ui.append_text(n, &name[at + leaf_q.len()..]);
		return;
	}
	let mut want = leaf_q.chars().peekable();
	let mut plain = String::new();
	for c in name.chars() {
		if want
			.peek()
			.is_some_and(|w| c.to_lowercase().eq(w.to_lowercase()))
		{
			want.next();
			if !plain.is_empty() {
				ui.append_text(n, &std::mem::take(&mut plain));
			}
			ui!(ui, n => <mark>{c.to_string()}</mark>);
		} else {
			plain.push(c);
		}
	}
	if !plain.is_empty() {
		ui.append_text(n, &plain);
	}
}

/// Return: opens the top hit.
fn open_top(app: &mut Tern) {
	let Some((rel, dir)) = results(app).into_iter().next() else {
		touch::haptic(app, Haptic::Error);
		return;
	};
	gesture::activate(app, &Target::Entry { rel, dir });
}
