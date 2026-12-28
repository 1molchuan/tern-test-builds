//! A two-pane transfer view in a remote Files block. Each side uses the
//! Explorer worker for its own host. Transfers belong to the window, so
//! closing the view never interrupts a copy.

use std::{
	path::{Path, PathBuf},
	rc::Rc,
};

use stencil_files::model::Load;
use stencil_hash::HashSet;
use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_ui::{
	Document, DropOp, Event, ItemSelection, Key, NodeId, PointerButton, Tag, gfx::Vec2, ui,
};
use stencil_window::system::{DialogResult, OpenDialog, Pick};
use tern_icons::Icon;

use super::{
	ExplorerView,
	backend::ExplorerBackend,
	items::{Press, entry_stamp},
	model::{EntryItem, format_mtime, format_size, sort_entries},
};
use crate::{
	daemon::open::Remote,
	session::{
		Session,
		explorer::{SortKey, ViewMode},
		hosts::{self, HostId},
	},
	view::{Tern, defer, files::drag, menus, services::Capability, transfer, upload},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
	Local,
	Remote,
}

pub(super) struct Panel {
	pub(super) root: NodeId,
	local:           Browser,
	remote:          Browser,
	queue:           NodeId,
}

struct Browser {
	root:     NodeId,
	side:     Side,
	name:     String,
	backend:  ExplorerBackend,
	entries:  Rc<Vec<EntryItem>>,
	selected: HashSet<PathBuf>,
	anchor:   Option<usize>,
	back:     Vec<PathBuf>,
	hidden:   bool,
}

#[derive(Clone)]
enum Action {
	Close,
	Up(Side),
	Back(Side),
	Go(Side, PathBuf),
	Refresh(Side),
	ChooseLocal,
	All(Side),
	Press(Side, usize, Press, bool),
	Send(Side),
	Receive(HostId, Vec<Remote>, PathBuf),
	Destination(u64),
	Clear,
}

impl Panel {
	const fn browser(&mut self, side: Side) -> &mut Browser {
		match side {
			Side::Local => &mut self.local,
			Side::Remote => &mut self.remote,
		}
	}
}

impl Browser {
	fn new(
		root: NodeId,
		side: Side,
		name: String,
		host: HostId,
		path: PathBuf,
		hidden: bool,
	) -> Self {
		Self {
			root,
			side,
			name,
			backend: ExplorerBackend::new(host, path),
			entries: Rc::default(),
			selected: HashSet::default(),
			anchor: None,
			back: Vec::new(),
			hidden,
		}
	}

	fn start(&mut self, session: &Session, wake: stencil_thread::Wake) {
		let dir = self.backend.current.clone();
		self.backend.sync_target(
			session,
			wake,
			self.backend.host,
			&dir,
			ViewMode::List,
			self.hidden,
			true,
		);
	}

	fn selected(&self) -> impl Iterator<Item = &EntryItem> {
		self
			.entries
			.iter()
			.filter(|entry| self.selected.contains(&entry.path))
	}

	fn poll(&mut self, doc: &mut Document, zoom: f32) {
		if !self.backend.poll().0 {
			return;
		}
		let (load, error, mut entries) = self.backend.current_entries(self.hidden, true);
		sort_entries(&mut entries, SortKey::Name, false, true);
		if load == Load::Loaded {
			let visible: HashSet<_> = entries.iter().map(|entry| &entry.path).collect();
			self.selected.retain(|path| visible.contains(path));
			self.anchor = self
				.anchor
				.and_then(|index| self.entries.get(index))
				.and_then(|old| entries.iter().position(|e| e.path == old.path));
		}
		self.entries = Rc::new(entries);
		self.render(doc, zoom, load, error.as_deref());
	}

	fn redraw(&self, doc: &mut Document, zoom: f32) {
		let load = self.backend.tree.load(self.backend.tree.root());
		self.render(doc, zoom, load, self.backend.error.as_deref());
	}

	fn select_all(&mut self) {
		if self.selected.len() == self.entries.len() {
			self.selected.clear();
		} else {
			self.selected = self
				.entries
				.iter()
				.map(|entry| entry.path.clone())
				.collect();
		}
		self.anchor = None;
	}

	fn select(&mut self, index: usize, press: Press, toggle: bool) {
		let path = &self.entries[index].path;
		if press.mods.shift
			&& let Some(anchor) = self.anchor.filter(|&a| a < self.entries.len())
		{
			if !press.mods.primary {
				self.selected.clear();
			}
			self.selected.extend(
				self.entries[anchor.min(index)..=anchor.max(index)]
					.iter()
					.map(|entry| entry.path.clone()),
			);
			return;
		}
		if toggle || press.mods.primary || press.touch {
			if !self.selected.remove(path) {
				self.selected.insert(path.clone());
			}
		} else if !self.selected.contains(path) {
			self.selected.clear();
			self.selected.insert(path.clone());
		}
		self.anchor = Some(index);
	}
}

pub(super) fn open(app: &mut Tern, pane: u64) {
	let host = hosts::host_of(pane);
	let Some(block) = app.session.pane(pane).and_then(|p| p.explorer()) else {
		return;
	};
	let Some(view) = app.stage.registered::<ExplorerView>(pane) else {
		return;
	};
	if view.transfers.is_some() || hosts::on_this_machine(host) {
		return;
	}
	let Some(parent) = app.ui.parent(view.root) else {
		return;
	};
	let mut local = transfer::downloads_dir();
	if !local.is_dir() {
		local = crate::session::home_dir();
	}
	let name = upload::host_name(app, host);
	let zoom = crate::view::zoom::factor(app);
	let wake = app.service_wake(Capability::Explorer);
	let doc = &mut app.ui;
	let root = doc.create(Tag::Div);
	doc.append(parent, root);
	doc.attach_component_sheets(root, "tn-explorer", &[super::views::EXPLORER]);
	doc.set_attr(view.root, "hidden", true);
	let mut left = NodeId::default();
	let mut right = NodeId::default();
	let mut queue = NodeId::default();
	ui!(patch doc, root =>
		<div class="ex-root xf-panel" role="region" tabindex="-1" aria-label={tr!("files_carly.explorer.transfer")}
			on:keydown={|doc, ev| {
				if ev.key == Some(Key::Escape) {
					ev.stop();
					ev.prevent();
					doc.emit(ev.current, Action::Close);
				}
			}}>
			<div class="xf-top">
				<button type="button" class="icon-btn sm ex-tbtn xf-close" on:click={Action::Close}
					title={tr!("files_carly.explorer.back")} aria-label={tr!("files_carly.explorer.back")}><i:back/></button>
				<span>{tr!("files_carly.explorer.transfer")}</span>
			</div>
			<div class="xf-pair">
				<div ref={&mut left}/>
				<div ref={&mut right}/>
			</div>
			<div ref={&mut queue}/>
		</div>
	);
	let mut panel = Panel {
		root,
		local: Browser::new(
			left,
			Side::Local,
			tr!("files_carly.explorer.local_machine").into_owned(),
			hosts::LOCAL,
			local,
			false,
		),
		remote: Browser::new(right, Side::Remote, name, host, block.dir.clone(), block.show_hidden),
		queue,
	};
	panel.remote.selected.clone_from(&view.selected);
	for browser in [&mut panel.local, &mut panel.remote] {
		browser.start(&app.session, wake.clone());
		browser.redraw(doc, zoom);
	}
	doc.on_action::<Action>(root, move |doc, action| {
		let action = action.clone();
		defer(doc, move |app| act(app, pane, action));
		true
	});
	doc.focus(root);
	if let Some(view) = app.stage.registered_mut::<ExplorerView>(pane) {
		view.transfers = Some(panel);
	}
	sync_activity(app);
}

pub(super) fn poll(app: &mut Tern, pane: u64) {
	let zoom = crate::view::zoom::factor(app);
	if let Some(panel) = app
		.stage
		.registered_mut::<ExplorerView>(pane)
		.and_then(|v| v.transfers.as_mut())
	{
		panel.local.poll(&mut app.ui, zoom);
		panel.remote.poll(&mut app.ui, zoom);
	}
}

pub(in crate::view) fn refresh(app: &mut Tern, host: HostId, dir: &Path) {
	for pane in &app.session.panes {
		if let Some(panel) = app
			.stage
			.registered_mut::<ExplorerView>(pane.id)
			.and_then(|v| v.transfers.as_mut())
		{
			for browser in [&mut panel.local, &mut panel.remote] {
				if browser.backend.host == host && browser.backend.current == dir {
					browser.backend.refresh();
				}
			}
		}
	}
}

fn act(app: &mut Tern, pane: u64, action: Action) {
	let zoom = crate::view::zoom::factor(app);
	let wake = app.service_wake(Capability::Explorer);
	let Some(view) = app.stage.registered_mut::<ExplorerView>(pane) else {
		return;
	};
	let Some(panel) = &mut view.transfers else {
		return;
	};
	let host = panel.remote.backend.host;
	match action {
		Action::Close => {
			app.ui.remove(panel.root);
			view.transfers = None;
			app.ui.remove_attr(view.root, "hidden");
			app.ui.focus(view.root);
			super::sync(app, pane);
		},
		Action::ChooseLocal => {
			let dialog = OpenDialog {
				directory: Some(panel.local.backend.current.clone()),
				pick: Pick::Directories,
				..OpenDialog::default()
			};
			app.system
				.open_dialog_then(dialog, move |app: &mut Tern, result| {
					if let DialogResult::Open { files, .. } = result
						&& let Some(path) = files.into_iter().next()
					{
						act(app, pane, Action::Go(Side::Local, path));
					}
				});
		},
		Action::Go(side, _) | Action::Back(side) | Action::Up(side) => {
			let browser = panel.browser(side);
			let dir = &browser.backend.current;
			let going_back = matches!(action, Action::Back(_));
			let path = match action {
				Action::Go(_, path) if path.is_absolute() => Some(path),
				Action::Go(_, path) => Some(dir.join(path)),
				Action::Back(_) => browser.back.pop(),
				_ => dir.parent().map(Path::to_owned),
			};
			let Some(path) = path.filter(|p| p != dir) else {
				return;
			};
			if !going_back {
				browser.back.push(dir.clone());
			}
			browser.backend = ExplorerBackend::new(browser.backend.host, path);
			browser.start(&app.session, wake);
			browser.entries = Rc::default();
			browser.selected.clear();
			browser.anchor = None;
			browser.redraw(&mut app.ui, zoom);
			app.ui.focus(browser.root);
		},
		Action::Refresh(side) => panel.browser(side).backend.refresh(),
		Action::All(side) => {
			let browser = panel.browser(side);
			browser.select_all();
			browser.redraw(&mut app.ui, zoom);
		},
		Action::Press(side, index, press, toggle) => {
			let browser = panel.browser(side);
			let Some(entry) = browser.entries.get(index) else {
				return;
			};
			if press.button == PointerButton::Secondary {
				let path = entry.path.clone();
				if !browser.selected.contains(&path) {
					browser.selected.clear();
					browser.selected.insert(path);
					browser.redraw(&mut app.ui, zoom);
				}
				let (label, icon) = match side {
					Side::Local => (tr!("stage.transfer.upload"), Icon::ArrowUp),
					Side::Remote => (tr!("files_carly.explorer.download_local"), Icon::Download),
				};
				let item = MenuItem::new(label)
					.lead(icon)
					.on_click(move |doc: &mut Document| {
						defer(doc, move |app| act(app, pane, Action::Send(side)));
					});
				menus::open_at(app, press.x, press.y, vec![item]);
				return;
			}
			if press.button != PointerButton::Primary {
				return;
			}
			if entry.is_dir() && !toggle && (press.clicks >= 2 || press.touch) {
				let path = entry.path.clone();
				act(app, pane, Action::Go(side, path));
				return;
			}
			browser.select(index, press, toggle);
			let paths = browser
				.selected()
				.map(|entry| (entry.path.clone(), entry.is_dir()))
				.collect();
			let from = browser.backend.host;
			browser.redraw(&mut app.ui, zoom);
			app.ui.focus(browser.root);
			if !toggle && !press.touch {
				drag::arm_paths(app, from, paths, Vec2::new(press.x, press.y), None);
			}
		},
		Action::Send(Side::Local) => {
			let paths: Vec<_> = panel
				.local
				.selected()
				.map(|entry| entry.path.clone())
				.collect();
			let dir = panel.remote.backend.current.to_string_lossy().into_owned();
			if paths.is_empty() {
				transfer::pick_upload(app, host, dir, None);
			} else {
				transfer::upload(app, host, paths, dir, None);
			}
		},
		Action::Send(Side::Remote) => {
			let files = panel
				.remote
				.selected()
				.map(|entry| Remote {
					path: entry.path.to_string_lossy().into_owned(),
					dir:  entry.is_dir(),
				})
				.collect();
			let directory = panel.local.backend.current.clone();
			receive(app, pane, host, files, directory);
		},
		Action::Receive(from, files, directory) => {
			receive(app, pane, from, files, directory);
		},
		Action::Destination(id) => {
			let Some(row) = app
				.desktop
				.transfers
				.activity
				.iter()
				.find(|row| row.id == id && row.host == host)
			else {
				return;
			};
			let target = if row.upload {
				Side::Remote
			} else {
				Side::Local
			};
			let dir = row.destination.clone();
			act(app, pane, Action::Go(target, dir));
		},
		Action::Clear => {
			app.desktop
				.transfers
				.activity
				.retain(|row| row.host != host || row.result.is_none());
			sync_activity(app);
		},
	}
}

/// Follow the chosen local destination, including when the user picks
/// another directory in the system sheet.
fn receive(app: &mut Tern, pane: u64, host: HostId, files: Vec<Remote>, directory: PathBuf) {
	if files.is_empty() {
		return;
	}
	transfer::choose_download(app, directory, move |app, into| {
		act(app, pane, Action::Go(Side::Local, into.clone()));
		transfer::download_into(app, host, files, into, None);
	});
}

fn press(doc: &mut Document, ev: &mut Event, side: Side, index: usize) {
	if let Some(press) = Press::of(ev) {
		ev.stop();
		let toggle = doc.closest(ev.target, ".xf-check").is_some();
		doc.emit(ev.current, Action::Press(side, index, press, toggle));
	}
}

fn accepts(doc: &Document, ev: &Event, host: HostId) -> Option<drag::Source> {
	let source = drag::source(doc, ev)?;
	let from = match &source {
		drag::Source::Outside => hosts::LOCAL,
		drag::Source::Files(s) => s.host,
	};
	(ev.allowed.contains(DropOp::Copy)
		&& hosts::on_this_machine(from) != hosts::on_this_machine(host))
	.then_some(source)
}

fn over(doc: &mut Document, ev: &mut Event, host: HostId) {
	ev.stop();
	let allowed = accepts(doc, ev, host).is_some();
	ev.set_drop_operation(allowed.then_some(DropOp::Copy));
	doc.toggle_class(ev.current, "drop", allowed);
}

fn drop_files(doc: &mut Document, ev: &mut Event, host: HostId, current: &Path) {
	ev.stop();
	doc.remove_class(ev.current, "drop");
	let Some(source) = accepts(doc, ev, host) else {
		return;
	};
	let directory = doc
		.closest(ev.target, ".xf-row.directory")
		.and_then(|node| doc.attr(node, "data-path"))
		.and_then(|v| v.text())
		.map_or_else(|| current.to_owned(), |path| PathBuf::from(path.to_string()));
	match source {
		drag::Source::Files(s) if hosts::on_this_machine(host) => {
			let files = s.remote_files();
			doc.emit(ev.current, Action::Receive(s.host, files, directory));
		},
		other => {
			let paths = match other {
				drag::Source::Files(s) => s.paths,
				drag::Source::Outside => ev.data.as_ref().map_or_default(|data| data.files.clone()),
			};
			if !paths.is_empty() {
				defer(doc, move |app| {
					transfer::upload(app, host, paths, directory.to_string_lossy().into_owned(), None);
				});
			}
		},
	}
}

impl Browser {
	fn render(&self, doc: &mut Document, zoom: f32, load: Load, error: Option<&str>) {
		let side = self.side;
		let local = side == Side::Local;
		let host = self.backend.host;
		let dir = self.backend.current.clone();
		let at_root = dir.parent().is_none();
		let rows = &self.entries;
		let marked: Rc<Vec<bool>> = Rc::new(
			rows
				.iter()
				.map(|entry| self.selected.contains(&entry.path))
				.collect(),
		);
		let count = marked.iter().filter(|&&on| on).count();
		let all = count > 0 && count == rows.len();
		let selected = Rc::clone(&marked);
		let data = Rc::clone(rows);
		let now = jiff::Timestamp::now().as_second();
		let mut field = NodeId::default();
		let active_path = self.backend.current.to_string_lossy().into_owned();
		let caption = if count == 0 {
			tr!("files_carly.explorer.items_count", total = rows.len())
		} else {
			tr!("files_carly.explorer.items_selected", n = count)
		};
		let disabled = !local && count == 0;
		let empty = if let Some(error) = error {
			error.to_owned()
		} else if load == Load::Loaded {
			tr!("files_carly.explorer.this_folder_is_empty").into_owned()
		} else {
			tr!("files_carly.explorer.reading_folder").into_owned()
		};
		ui!(patch doc, self.root =>
			<div class="xf-browser" class:local={local} class:remote={!local} tabindex="0"
				role="region" aria-label={self.name.clone()}
				on:keydown={move |doc,ev| {
					if !doc.has_class(ev.target, "xf-path") && ev.mods.primary && matches!(ev.key, Some(Key::Char('a' | 'A'))) {
						ev.stop(); ev.prevent();
						doc.emit(ev.current, Action::All(side));
					}
				}}
				on:dragenter={move |doc, ev| over(doc, ev, host)}
				on:dragover={move |doc, ev| over(doc, ev, host)}
				on:dragleave={|doc, ev| doc.remove_class(ev.current, "drop")}
				on:drop={move |doc, ev| drop_files(doc, ev, host, &dir)}>
				<div class="xf-head">
					if local { <i:laptop/> } else { <i:server/> }
					<span class="xf-label">{self.name.clone()}</span>
					<span class="xf-count">{caption}</span>
					<button type="button" class="xf-send" class:dis={disabled} disabled={disabled.then_some("")}
						on:click={Action::Send(side)}>
						if local {
							<span>{tr!("stage.transfer.upload")}</span><i:arrow-up/>
						} else {
							<i:download/><span>{tr!("files_carly.files_menu.download")}</span>
						}
					</button>
				</div>
				<div class="xf-nav">
					<button type="button" class="icon-btn sm ex-tbtn xf-back" class:dis={self.back.is_empty()}
						title={tr!("files_carly.explorer.back")} aria-label={tr!("files_carly.explorer.back")}
						on:click={Action::Back(side)}><i:back/></button>
					<button type="button" class="icon-btn sm ex-tbtn xf-up" class:dis={at_root}
						title={tr!("files_carly.explorer.parent_folder")} aria-label={tr!("files_carly.explorer.parent_folder")}
						on:click={Action::Up(side)}><i:arrow-up/></button>
					<input ref={&mut field} class="xf-path" type="text" aria-label={tr!("files_carly.explorer.location")}
						on:blur={move |doc, ev| doc.set_input_value(ev.current, &active_path)}
						on:keydown={move |doc,ev| {
							if ev.key == Some(Key::Enter) {
								ev.prevent(); ev.stop();
								let path = PathBuf::from(doc.input_value(ev.current).trim());
								if !path.as_os_str().is_empty() {doc.emit(ev.current, Action::Go(side, path));}
							}
						}}/>
					if local {
						<button type="button" class="icon-btn sm ex-tbtn xf-choose" on:click={Action::ChooseLocal}
							title={tr!("files_carly.explorer.choose_local")} aria-label={tr!("files_carly.explorer.choose_local")}><i:folder-open/></button>
					}
					<button type="button" class="icon-btn sm ex-tbtn xf-refresh" on:click={Action::Refresh(side)}
						title={tr!("files_carly.explorer.refresh")} aria-label={tr!("files_carly.explorer.refresh")}><i:refresh/></button>
				</div>
				<div class="xf-cols">
					<button type="button" class="xf-check xf-all" class:on={all} aria-label={tr!("files_carly.file_context_menu.select_all")}
						title={tr!("files_carly.file_context_menu.select_all")} on:click={Action::All(side)}>
						if all { <i:check/> } else if count > 0 { <i:minus/> }
					</button>
					<span class="xf-name">{tr!("files_carly.files_phone_acts.name")}</span>
					<span class="xf-modified">{tr!("files_carly.explorer.modified_date")}</span>
					<span class="xf-size">{tr!("files_carly.explorer.size")}</span>
				</div>
				if rows.is_empty() {
					<div class="xf-empty"><span>{empty}</span></div>
				} else {
					<VirtualList class="xf-list" role="listbox" aria-multiselectable="true"
						selection={ItemSelection::Widget}
						rows={rows.iter().zip(marked.iter()).map(|(entry, on)| (stencil_hash::hash(&entry.path), stencil_hash::hash((entry_stamp(entry), on))))}
						estimate={move |_, _| zoom * 32.0}>
						|index, _key| <div class="xf-row" class:directory={data[index].is_dir()} class:sel={selected[index]}
							data-path={data[index].path.to_string_lossy().into_owned()}
							role="option" aria-selected={if selected[index] { "true" } else { "false" }}
							on:pointerdown={move |doc,ev| press(doc,ev,side,index)}
							on:click={move |doc,ev| press(doc,ev,side,index)}>
							<span class="xf-check" class:on={selected[index]} aria-hidden="true">
								if selected[index] { <i:check/> }
							</span>
							<div class="xf-file"><span class="ex-row-ico"><i:{data[index].icon}/></span><span class="xf-name">{data[index].name.clone()}</span></div>
							<span class="xf-modified">{format_mtime(data[index].mtime, data[index].has_meta, now)}</span>
							<span class="xf-size">{if data[index].is_dir() || !data[index].has_meta { String::from("—") } else {format_size(data[index].size)}}</span>
						</div>
					</VirtualList>
				}
			</div>
		);
		if doc.focused() != Some(field) {
			doc.set_input_value(field, &self.backend.current.to_string_lossy());
		}
	}
}

/// The list carries progress while the Files block is in front.
pub(in crate::view) fn showing(app: &Tern, host: HostId) -> bool {
	app.session
		.focus_id()
		.and_then(|pane| app.stage.registered::<ExplorerView>(pane))
		.and_then(|view| view.transfers.as_ref())
		.is_some_and(|panel| panel.remote.backend.host == host)
}

pub(in crate::view) fn sync_activity(app: &mut Tern) {
	for pane in &app.session.panes {
		let Some(panel) = app
			.stage
			.registered::<ExplorerView>(pane.id)
			.and_then(|v| v.transfers.as_ref())
		else {
			continue;
		};
		let host = panel.remote.backend.host;
		let rows: Vec<_> = app
			.desktop
			.transfers
			.activity
			.iter()
			.filter(|row| row.host == host)
			.collect();
		let finished = rows.iter().any(|row| row.result.is_some());
		let doc = &mut app.ui;
		ui!(patch doc, panel.queue =>
			<div class="xf-queue">
				<div class="xf-qhead">
					<span class="xf-label">{tr!("files_carly.explorer.transfers")}</span>
					if finished {
						<button class="xf-clear" type="button" on:click={Action::Clear}>{tr!("files_carly.explorer.clear_finished")}</button>
					}
				</div>
				if rows.is_empty() {
					<div class="xf-empty"><span>{tr!("files_carly.explorer.drop_hint")}</span></div>
				} else {
					<div class="xf-history">
						for row in rows.iter(), key = row.id {
							<div class="xf-job">
								if row.upload { <i:arrow-up/> } else { <i:download/> }
								<span class="xf-name">{row.name.clone()}</span>
								<div class="xf-route">
									if let Some(source) = &row.source {
										<span class="xf-dest">{source.to_string_lossy().into_owned()}</span>
										<i:arrow-right/>
									}
									<span class="xf-dest">{row.destination.to_string_lossy().into_owned()}</span>
								</div>
								if let Some(Err(message)) = &row.result {
									<span class="xf-failure">{message.clone()}</span>
								} else {
									<span class="xf-progress">{row.progress.clone()}</span>
									if row.result.is_some() {
										<span class="xf-done">{tr!("files_carly.explorer.completed")}</span>
										<button class="icon-btn sm ex-tbtn xf-open-destination" type="button"
											title={tr!("files_carly.explorer.open_folder")} aria-label={tr!("files_carly.explorer.open_folder")}
											on:click={Action::Destination(row.id)}><i:folder-go/></button>
									} else if row.upload {
										<span>{tr!("files_carly.explorer.uploading")}</span>
									} else {
										<span>{tr!("files_carly.explorer.downloading")}</span>
									}
								}
							</div>
						}
					</div>
				}
			</div>
		);
	}
}
