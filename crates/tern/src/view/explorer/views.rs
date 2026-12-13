//! Rendering and retained components for every surface of the Files (Explorer)
//! block: toolbar and breadcrumbs, the Places sidebar, the stage host, Preview
//! & Inspector, Quick Look and the status bar.

use std::path::{Path, PathBuf};

use stencil_files::model::Load;
use stencil_tern_icons::Icon;
use stencil_ui::{Document, Key, NodeId, PointerButton, RetainedComponent, Tag, ui};

use super::{
	ExplorerView, GripDrag,
	backend::ExplorerBackend,
	items::{
		self, ColMetaProps, Cx, GalFolderProps, GalHeadItem, GalHeadProps, RenameAct, StageAct,
		StagePane, StageProps,
	},
	model::{
		EntryItem, PlaceItem, breadcrumbs, format_mode, format_mtime, format_size, git_badge,
		group_entries, local_volumes, sort_entries, standard_favorites,
	},
	ops,
};
use crate::{
	session::{
		explorer::{ExplorerBlock, GroupBy, MAX_GRID_SIZE, MIN_GRID_SIZE, ViewMode},
		file::{FileRef, Where},
		hosts::{self, HostId},
	},
	view::Tern,
};

/// Typed actions emitted by the Explorer pane's toolbar, sidebar, grips and
/// footer controls up to the pane root.
#[derive(Clone)]
pub(super) enum PaneAct {
	ToggleSidebar,
	GoBack,
	GoForward,
	GoUp,
	StartPathEdit,
	CommitPath(String),
	CancelPathEdit,
	BlurPathEdit,
	TogglePin,
	SetFilter(String),
	ToggleRecursive,
	ClearFilter,
	SetMode(ViewMode),
	ShowSortMenu(NodeId),
	ToggleHidden,
	NewFolder,
	TogglePreview,
	Navigate(PathBuf),
	PlaceMenu { host: HostId, path: PathBuf, pinned: bool, x: f32, y: f32 },
	OpenRemote(HostId),
	GripStart { left: bool, x: f32 },
	GripMove { x: f32 },
	GripEnd,
	Undo,
	Redo,
	SetGridSize(u16),
	FitWidth(f32),
}

/// One control of the Explorer's detail chrome (Miller metadata, Gallery
/// header, Inspector, Quick Look).
#[derive(Clone, Copy)]
pub(super) enum DetailAct {
	/// Open the current item; `alt` (⌥/Alt) and `beside` both open it in
	/// place beside.
	Open {
		beside: bool,
		alt:    bool,
	},
	/// Toggle the Quick Look overlay.
	ToggleQuickLook,
	/// Step the Quick Look cursor by `delta` items.
	Step(isize),
	/// Close Quick Look and open the current item.
	OpenQuickLook {
		beside: bool,
	},
	/// Selection operations.
	Copy,
	Cut,
	Duplicate,
	Trash,
	/// Toggle the current folder's pin.
	TogglePin,
	/// Open a terminal at the current item (a file's folder for a file).
	Terminal,
	/// Open a terminal at the current folder.
	TerminalHere,
	/// Copy the current item's path.
	CopyPath,
	/// Reveal the current item in the OS file manager.
	Reveal,
	/// Create a new folder in the current folder.
	NewFolder,
	/// Open the repository in the Git block.
	OpenGit,
}

#[derive(Clone)]
struct CrumbData {
	label: String,
	path:  PathBuf,
	tip:   String,
}

#[derive(Clone)]
struct SidebarSection {
	title: &'static str,
	rows:  Vec<PlaceItem>,
}

#[derive(Clone, Default)]
enum InspHeadData {
	#[default]
	Empty,
	Multi(usize),
	Item {
		icon:   Icon,
		name:   String,
		is_dir: bool,
	},
	Folder(String),
}

#[derive(Clone, Default)]
enum InspMetaData {
	#[default]
	Empty,
	Multi {
		breakdown: String,
		size:      String,
	},
	Item {
		kind:     &'static str,
		size:     String,
		modified: String,
		perms:    String,
		git_tone: Option<(&'static str, &'static str)>,
		path:     String,
		is_dir:   bool,
		pinned:   bool,
		local:    bool,
	},
	Folder {
		items_summary: String,
		files_size:    String,
		location:      String,
		has_repo:      bool,
	},
}

#[derive(Clone)]
struct QlHeadData {
	icon: Option<(Icon, String, String, String)>,
}

/// Complete declarative snapshot rendered by [`ExplorerPane`].
#[derive(Clone, Default)]
pub(super) struct ExplorerProps {
	// Toolbar & breadcrumbs
	sidebar_open:     bool,
	can_back:         bool,
	can_forward:      bool,
	can_up:           bool,
	pinned:           bool,
	mode:             ViewMode,
	show_hidden:      bool,
	preview_open:     bool,
	recursive_search: bool,
	filter_empty:     bool,
	filter_count:     Option<usize>,
	editing_path:     bool,
	remote_name:      Option<String>,
	crumbs:           Vec<CrumbData>,
	branch:           Option<String>,

	// Sidebar
	sidebar_width: u16,
	current_dir:   PathBuf,
	sections:      Vec<SidebarSection>,
	remote_hosts:  Vec<(HostId, String)>,

	// Inspector & Quick Look
	insp_open:     bool,
	preview_width: u16,
	ql_open:       bool,
	insp_head:     InspHeadData,
	insp_meta:     InspMetaData,
	ql_head:       QlHeadData,

	// Footer
	foot_text: String,
	live:      bool,
	can_undo:  bool,
	can_redo:  bool,
	grid_size: u16,

	// Stage
	stage: StageProps,
}

impl Default for QlHeadData {
	fn default() -> Self {
		Self { icon: None }
	}
}

impl ExplorerProps {
	pub(super) const fn ql_open(&self) -> bool {
		self.ql_open
	}
}

/// Walk only the requested direct children, never the virtualized rows or
/// the editor's document.
pub(super) fn part(doc: &Document, root: NodeId, path: &[&str]) -> Option<NodeId> {
	path.iter().try_fold(root, |parent, class| {
		doc.children(parent)
			.iter()
			.copied()
			.find(|&n| doc.has_class(n, class))
	})
}

pub(super) fn filter_input(doc: &Document, root: NodeId) -> Option<NodeId> {
	part(doc, root, &["ex-bar", "ex-search-box", "ex-search-in"])
}

pub(super) fn is_input(doc: &Document, node: NodeId) -> bool {
	doc.has_class(node, "ex-search-in")
		|| doc.has_class(node, "ex-path-in")
		|| doc.has_class(node, "ex-ren")
}

const EXPLORER: stencil_ui::Sheet = stencil_ui::sheet!(
	"explorer.css",
	"../../../styles/explorer.css",
	tokens = "styles/sheets.tokens"
);

/// Root retained component for a Files (Explorer) block.
pub(super) struct ExplorerPane;

impl RetainedComponent for ExplorerPane {
	type Action = std::convert::Infallible;
	type Props<'a> = ExplorerProps;
	type State = ExplorerProps;

	const SHEET: Option<(&'static str, &'static stencil_ui::Sheet)> =
		Some(("tn-explorer", &EXPLORER));

	fn mount(doc: &mut Document, parent: NodeId, props: ExplorerProps) -> (NodeId, ExplorerProps) {
		let root = doc.create(Tag::Div);
		doc.append(parent, root);
		(root, props)
	}

	fn slot(doc: &Document, root: NodeId, props: &ExplorerProps) -> NodeId {
		let slot = if props.ql_open {
			part(doc, root, &["ex-main", "ex-ql-overlay", "ex-ql-body"])
		} else if props.stage.preview_mode().is_some() {
			part(doc, root, &["ex-main", "ex-stage"])
				.map(|stage| doc.component_slot::<StagePane>(stage))
		} else {
			part(doc, root, &["ex-main", "ex-insp", "ex-insp-pv"])
		};
		slot.unwrap_or(root)
	}

	fn patch(_doc: &mut Document, _root: NodeId, state: &mut ExplorerProps, props: ExplorerProps) {
		*state = props;
	}

	fn render(doc: &mut Document, root: NodeId, p: &mut ExplorerProps) {
		let root_cls =
			format!("ex-root mode-{}{}", p.mode.code(), if p.ql_open { " ql-open" } else { "" },);
		let side_style = format!("width:{}px", p.sidebar_width);
		let insp_style = format!("width:{}px", p.preview_width);
		let smaller_grid = p.grid_size.saturating_sub(16).max(MIN_GRID_SIZE);
		let larger_grid = p.grid_size.saturating_add(16).min(MAX_GRID_SIZE);

		ui!(patch doc, root =>
			<div class={root_cls} tabindex="-1" role="region" aria-label="Files">
				<div class="ex-bar">
					<div class="ex-nav-grp">
						<button class="icon-btn sm ex-tbtn" class:on={p.sidebar_open} type="button"
							title="Toggle sidebar (⌥⌘S)" aria-label="Toggle sidebar"
							on:click={PaneAct::ToggleSidebar}><i:sidebar/></button>
						<button class="icon-btn sm ex-tbtn" class:dis={!p.can_back} type="button"
							title="Back (⌘[)" aria-label="Back"
							on:click={PaneAct::GoBack}><i:back/></button>
						<button class="icon-btn sm ex-tbtn" class:dis={!p.can_forward} type="button"
							title="Forward (⌘])" aria-label="Forward"
							on:click={PaneAct::GoForward}><i:forward/></button>
						<button class="icon-btn sm ex-tbtn" class:dis={!p.can_up} type="button"
							title="Enclosing folder (⌘↑)" aria-label="Up"
							on:click={PaneAct::GoUp}><i:arrow-up/></button>
					</div>

					<div class="ex-addr" class:editing={p.editing_path}
						on:click={PaneAct::StartPathEdit}>
						<div class="ex-crumbs">
							<div class="ex-crumbs-row">
								if let Some(ref name) = p.remote_name {
									<span class="ex-host-chip">{name.clone()}</span>
								}
								for (i, seg) in p.crumbs.iter().enumerate(), key = seg.path.clone() {
									<button class="ex-crumb" class:cur={i + 1 == p.crumbs.len()}
										type="button" title={seg.tip.clone()}
										on:click={move |doc, ev| {
											ev.stop();
											let path = doc
												.inclusive_ancestors(ev.current)
												.find_map(|n| doc.component_state::<ExplorerPane>(n))
												.and_then(|s| s.crumbs.get(i))
												.map(|c| c.path.clone());
											if let Some(path) = path {
												doc.emit(ev.current, PaneAct::Navigate(path));
											}
										}}>
										if i > 0 {
											<span class="ex-crumb-sep" aria-hidden="true"><i:chev-r/></span>
										}
										<span class="ex-crumb-lbl">{seg.label.clone()}</span>
									</button>
								}
								if let Some(ref branch) = p.branch {
									<span class="ex-git-pill" title="Git branch">
										<span class="ex-git-ico" aria-hidden="true"><i:branch/></span>
										<span class="ex-git-lbl">{branch.clone()}</span>
									</span>
								}
							</div>
						</div>
						<input class="ex-path-in" type="text" placeholder="Enter path…"
							on:click={|_, ev| ev.stop()}
							on:keydown={|doc, ev| {
								match ev.key {
									Some(Key::Enter) => {
										ev.prevent();
										ev.stop();
										let raw = doc.input_value(ev.current).to_owned();
										doc.emit(ev.current, PaneAct::CommitPath(raw));
									},
									Some(Key::Escape) => {
										ev.prevent();
										ev.stop();
										doc.emit(ev.current, PaneAct::CancelPathEdit);
									},
									_ => {},
								}
							}}
							on:blur={|doc, ev| doc.emit(ev.current, PaneAct::BlurPathEdit)}/>
						<button class="icon-btn sm ex-pin-btn" class:on={p.pinned} type="button"
							title="Pin current folder to sidebar" aria-label="Pin folder"
							on:click={|doc, ev| {
								ev.stop();
								doc.emit(ev.current, PaneAct::TogglePin);
							}}><i:pin/></button>
					</div>

					<div class="ex-search-box">
						<span class="ex-search-ico" aria-hidden="true"><i:search/></span>
						<input class="ex-search-in" type="text" placeholder="Filter…"
							on:input={|doc, ev| {
								let q = doc.input_value(ev.current).to_owned();
								doc.emit(ev.current, PaneAct::SetFilter(q));
							}}/>
						<span class="ex-search-cnt" class:off={p.filter_count.is_none()}>
							{p.filter_count.map_or(String::new(), |n| n.to_string())}
						</span>
						<button class="icon-btn sm ex-rec-btn" class:on={p.recursive_search} type="button"
							title="Search subfolders recursively" aria-label="Recursive search"
							on:click={PaneAct::ToggleRecursive}><i:list-tree/></button>
						<button class="icon-btn sm ex-clr-btn" class:off={p.filter_empty} type="button"
							title="Clear filter" aria-label="Clear filter"
							on:click={PaneAct::ClearFilter}><i:x/></button>
					</div>

					<div class="ex-seg" role="group" aria-label="View mode">
						<button class="ex-seg-btn" class:on={p.mode == ViewMode::List} type="button"
							title="List view (⌘1)" aria-label="List view"
							on:click={PaneAct::SetMode(ViewMode::List)}><i:list/></button>
						<button class="ex-seg-btn" class:on={p.mode == ViewMode::Grid} type="button"
							title="Grid view (⌘2)" aria-label="Grid view"
							on:click={PaneAct::SetMode(ViewMode::Grid)}><i:grid/></button>
						<button class="ex-seg-btn" class:on={p.mode == ViewMode::Columns} type="button"
							title="Columns view (⌘3)" aria-label="Columns view"
							on:click={PaneAct::SetMode(ViewMode::Columns)}><i:columns/></button>
						<button class="ex-seg-btn" class:on={p.mode == ViewMode::Gallery} type="button"
							title="Gallery view (⌘4)" aria-label="Gallery view"
							on:click={PaneAct::SetMode(ViewMode::Gallery)}><i:cards/></button>
					</div>

					<div class="ex-tools-grp">
						<button class="icon-btn sm ex-tbtn" type="button"
							title="Sort & group" aria-label="Sort and group"
							on:click={|doc, ev| doc.emit(ev.current, PaneAct::ShowSortMenu(ev.current))}><i:sliders/></button>
						<button class="icon-btn sm ex-tbtn" class:on={p.show_hidden} type="button"
							title="Show hidden files (⌘.)" aria-label="Show hidden files"
							on:click={PaneAct::ToggleHidden}><i:eye/></button>
						<button class="icon-btn sm ex-tbtn" type="button"
							title="New folder (⇧⌘N)" aria-label="New folder"
							on:click={PaneAct::NewFolder}><i:folder-plus/></button>
						<button class="icon-btn sm ex-tbtn" class:on={p.preview_open} type="button"
							title="Toggle preview & inspector (⌥⌘P)" aria-label="Toggle preview"
							on:click={PaneAct::TogglePreview}><i:dock-right/></button>
					</div>
				</div>

				<div class="ex-main">
					<aside class="ex-side" class:off={!p.sidebar_open} style={side_style} aria-label="Places">
						<div class="ex-side-scroll">
							for (sec_idx, sec) in p.sections.iter().enumerate(), key = sec.title {
								<div class="ex-side-sec">
									<div class="ex-side-head">{sec.title}</div>
									<div class="ex-side-items">
										for (row_idx, place) in sec.rows.iter().enumerate(), key = place.path.clone() {
											<button class="ex-side-row" class:on={place.path == p.current_dir}
												type="button" title={place.path.display().to_string()}
												on:click={move |doc, ev| {
													let path = doc
														.inclusive_ancestors(ev.current)
														.find_map(|n| doc.component_state::<ExplorerPane>(n))
														.and_then(|s| s.sections.get(sec_idx))
														.and_then(|s| s.rows.get(row_idx))
														.map(|r| r.path.clone());
													if let Some(path) = path {
														doc.emit(ev.current, PaneAct::Navigate(path));
													}
												}}
												on:pointerdown={move |doc, ev| {
													if ev.button == PointerButton::Secondary {
														ev.stop();
														let menu = doc
															.inclusive_ancestors(ev.current)
															.find_map(|n| doc.component_state::<ExplorerPane>(n))
															.and_then(|s| s.sections.get(sec_idx))
															.and_then(|s| s.rows.get(row_idx))
															.map(|r| PaneAct::PlaceMenu {
																host: r.host,
																path: r.path.clone(),
																pinned: r.pinned,
																x: ev.x,
																y: ev.y,
															});
														if let Some(menu) = menu {
															doc.emit(ev.current, menu);
														}
													}
												}}>
												<span class="ex-side-ico" aria-hidden="true"><i:{place.icon}/></span>
												<span class="ex-side-lbl">{place.label.clone()}</span>
											</button>
										}
										if sec.title == "Locations" {
											for (rh_id, rh_name) in p.remote_hosts.iter(), key = *rh_id {
												<button class="ex-side-row" type="button"
													title={format!("Open remote host {rh_name}")}
													on:click={PaneAct::OpenRemote(*rh_id)}>
													<span class="ex-side-ico" aria-hidden="true"><i:server/></span>
													<span class="ex-side-lbl">{rh_name.clone()}</span>
												</button>
											}
										}
									</div>
								</div>
							}
						</div>
					</aside>
					<div class="ex-grip" class:off={!p.sidebar_open}
						on:pointerdown={|doc, ev| {
							if ev.button == PointerButton::Primary {
								ev.prevent();
								ev.stop();
								doc.set_pointer_capture(ev.current);
								doc.emit(ev.current, PaneAct::GripStart { left: true, x: ev.x });
							}
						}}
						on:pointermove={|doc, ev| {
							doc.emit(ev.current, PaneAct::GripMove { x: ev.x });
						}}
						on:pointerup={|doc, ev| {
							doc.release_pointer_capture();
							doc.emit(ev.current, PaneAct::GripEnd);
						}}/>

					<StagePane props={p.stage.clone()}/>

					<div class="ex-grip" class:off={!p.insp_open}
						on:pointerdown={|doc, ev| {
							if ev.button == PointerButton::Primary {
								ev.prevent();
								ev.stop();
								doc.set_pointer_capture(ev.current);
								doc.emit(ev.current, PaneAct::GripStart { left: false, x: ev.x });
							}
						}}
						on:pointermove={|doc, ev| {
							doc.emit(ev.current, PaneAct::GripMove { x: ev.x });
						}}
						on:pointerup={|doc, ev| {
							doc.release_pointer_capture();
							doc.emit(ev.current, PaneAct::GripEnd);
						}}/>
					<aside class="ex-insp" class:off={!p.insp_open} style={insp_style} aria-label="Preview and Inspector">
						<div class="ex-insp-head">
							match &p.insp_head {
								InspHeadData::Empty => {},
								InspHeadData::Multi(n) => {
									<span class="ex-insp-title">{format!("{n} items selected")}</span>
								},
								InspHeadData::Item { icon, name, is_dir } => {
									<span class="ex-row-ico" aria-hidden="true"><i:{*icon}/></span>
									<span class="ex-insp-title" title={name.clone()}>{name.clone()}</span>
									if !*is_dir {
										<button class="icon-btn sm" type="button" title="Full-pane preview (Space)"
											on:click={DetailAct::ToggleQuickLook}><i:full-screen/></button>
									}
									<button class="btn sm accent" type="button" title="Open (⏎)"
										on:click={|doc, ev| {
											doc.emit(ev.current, DetailAct::Open { beside: false, alt: ev.mods.alt });
										}}>"Open"</button>
								},
								InspHeadData::Folder(name) => {
									<span class="ex-row-ico" aria-hidden="true"><i:folder/></span>
									<span class="ex-insp-title">{name.clone()}</span>
								},
							}
						</div>
						<div class="ex-insp-pv"/>
						<div class="ex-insp-meta">
							match &p.insp_meta {
								InspMetaData::Empty => {},
								InspMetaData::Multi { breakdown, size } => {
									<div class="ex-kv">
										<div class="ex-k">"Selection"</div><div class="ex-v">{breakdown.clone()}</div>
										<div class="ex-k">"Total Size"</div><div class="ex-v tab">{size.clone()}</div>
									</div>
									<div class="ex-insp-acts">
										<button class="btn sm" type="button" on:click={DetailAct::Copy}>"Copy"</button>
										<button class="btn sm" type="button" on:click={DetailAct::Cut}>"Cut"</button>
										<button class="btn sm" type="button" on:click={DetailAct::Duplicate}>"Duplicate"</button>
										<button class="btn sm bad" type="button" on:click={DetailAct::Trash}>"Trash"</button>
									</div>
								},
								InspMetaData::Item { kind, size, modified, perms, git_tone, path, is_dir, pinned, local } => {
									<div class="ex-kv">
										<div class="ex-k">"Kind"</div><div class="ex-v">{*kind}</div>
										<div class="ex-k">"Size"</div><div class="ex-v tab">{size.clone()}</div>
										<div class="ex-k">"Modified"</div><div class="ex-v tab">{modified.clone()}</div>
										if !perms.is_empty() {
											<div class="ex-k">"Permissions"</div><div class="ex-v mono">{perms.clone()}</div>
										}
										if let Some((label, tone)) = *git_tone {
											<div class="ex-k">"Git"</div>
											<div class={format!("ex-v {tone}")}>{label}</div>
										}
										<div class="ex-k">"Path"</div><div class="ex-v ex-v-path" title={path.clone()}>{path.clone()}</div>
									</div>
									<div class="ex-insp-acts">
										if *is_dir {
											<button class="btn sm" type="button" on:click={DetailAct::TogglePin}>{if *pinned { "Unpin" } else { "Pin" }}</button>
										} else {
											<button class="btn sm" type="button" on:click={DetailAct::Open { beside: true, alt: false }}>"Open Beside"</button>
										}
										<button class="btn sm" type="button" on:click={DetailAct::Terminal}>"Terminal"</button>
										<button class="btn sm" type="button" on:click={DetailAct::CopyPath}>"Copy Path"</button>
										if *local {
											<button class="btn sm" type="button" on:click={DetailAct::Reveal}>"Reveal"</button>
										}
									</div>
								},
								InspMetaData::Folder { items_summary, files_size, location, has_repo } => {
									<div class="ex-kv">
										<div class="ex-k">"Items"</div><div class="ex-v tab">{items_summary.clone()}</div>
										<div class="ex-k">"Files Size"</div><div class="ex-v tab">{files_size.clone()}</div>
										<div class="ex-k">"Location"</div><div class="ex-v ex-v-path" title={location.clone()}>{location.clone()}</div>
									</div>
									<div class="ex-insp-acts">
										<button class="btn sm" type="button" on:click={DetailAct::NewFolder}>"New Folder"</button>
										<button class="btn sm" type="button" on:click={DetailAct::TerminalHere}>"Terminal Here"</button>
										if *has_repo {
											<button class="btn sm" type="button" on:click={DetailAct::OpenGit}>"Git"</button>
										}
									</div>
								},
							}
						</div>
					</aside>

					<div class="ex-ql-overlay" class:off={!p.ql_open}>
						<div class="ex-ql-head">
							if let Some((icon, ref name, ref meta, ref pos)) = p.ql_head.icon {
								<span class="ex-row-ico" aria-hidden="true"><i:{icon}/></span>
								<span class="ex-ql-name" title={name.clone()}>{name.clone()}</span>
								<span class="ex-ql-meta">{meta.clone()}</span>
								<span class="ex-spacer"/>
								<span class="ex-ql-pos">{pos.clone()}</span>
								<button class="icon-btn sm" type="button" title="Previous (↑)"
									on:click={DetailAct::Step(-1)}><i:arrow-up/></button>
								<button class="icon-btn sm" type="button" title="Next (↓)"
									on:click={DetailAct::Step(1)}><i:arrow-down/></button>
								<button class="btn sm" type="button"
									on:click={DetailAct::OpenQuickLook { beside: true }}>"Open Beside"</button>
								<button class="btn sm accent" type="button"
									on:click={DetailAct::OpenQuickLook { beside: false }}>"Open"</button>
								<button class="icon-btn sm" type="button" title="Close preview (Space / Esc)"
									on:click={DetailAct::ToggleQuickLook}><i:x/></button>
							}
						</div>
						<div class="ex-ql-body"/>
					</div>
				</div>

				<footer class="ex-foot">
					<div class="ex-foot-l">
						<span class="ex-foot-txt">{p.foot_text.clone()}</span>
						if !p.live {
							<span class="ex-foot-chip">"Polling"</span>
						}
					</div>
					<div class="ex-foot-r">
						if p.can_undo {
							<button class="ex-foot-btn" type="button" title="Undo file operation (⌘Z)"
								on:click={PaneAct::Undo}>"Undo"</button>
						}
						if p.can_redo {
							<button class="ex-foot-btn" type="button" title="Redo file operation (⇧⌘Z)"
								on:click={PaneAct::Redo}>"Redo"</button>
						}
						if p.mode == ViewMode::Grid {
							<div class="ex-size-ctl" title="Grid icon size">
								<button class="ex-foot-btn" type="button" title="Smaller icons"
									on:click={PaneAct::SetGridSize(smaller_grid)}>"−"</button>
								<span class="ex-foot-txt tab">{format!("{}px", p.grid_size)}</span>
								<button class="ex-foot-btn" type="button" title="Larger icons"
									on:click={PaneAct::SetGridSize(larger_grid)}>"+"</button>
							</div>
						}
					</div>
				</footer>
			</div>
		);
	}
}

/// Checks whether the breadcrumb bar overflows and toggles `.clip`.
pub fn fit_crumbs(app: &mut Tern, pane_id: u64) {
	let Some(root) = app
		.stage
		.registered::<ExplorerView>(pane_id)
		.map(|v| v.root)
	else {
		return;
	};
	let Some(clip) = part(&app.ui, root, &["ex-bar", "ex-addr", "ex-crumbs"]) else {
		return;
	};
	if let Some(row) = part(&app.ui, clip, &["ex-crumbs-row"]) {
		let over = app.ui.box_size(row).w > app.ui.box_size(clip).w + 0.5;
		app.ui.toggle_class(clip, "clip", over);
	}
}

/// Reflow a Grid only when its measured width changes the column count.
fn fit_width(app: &mut Tern, pane_id: u64, width: f32) {
	let zoom = crate::view::zoom::factor(app).max(0.5);
	let Some(view) = app.stage.registered_mut::<ExplorerView>(pane_id) else {
		return;
	};
	let Some(block) = app.session.pane(pane_id).and_then(|p| p.explorer()) else {
		return;
	};
	if view.stage.set_width(block, width / zoom) {
		super::sync(app, pane_id);
	}
}

/// Registers the pane's receivers for typed actions emitted from toolbar,
/// sidebar, grips, detail chrome, stage items and inline rename.
pub(super) fn mount_actions(ui: &mut Document, root: NodeId, pane_id: u64) {
	ui.on_action::<DetailAct>(root, move |doc, act| {
		let act = *act;
		crate::view::defer(doc, move |app| detail_action(app, pane_id, act));
		true
	});
	ui.on_action::<PaneAct>(root, move |doc, act| {
		let act = act.clone();
		crate::view::defer(doc, move |app| pane_action(app, pane_id, &act));
		true
	});
	ui.on_action::<StageAct>(root, move |doc, act| {
		let act = act.clone();
		crate::view::defer(doc, move |app| stage_action(app, pane_id, &act));
		true
	});
	ui.on_action::<RenameAct>(root, move |doc, act| {
		let act = act.clone();
		crate::view::defer(doc, move |app| rename_action(app, pane_id, &act));
		true
	});
}

fn pane_action(app: &mut Tern, pane_id: u64, act: &PaneAct) {
	match act {
		PaneAct::ToggleSidebar => {
			app.session
				.update_explorer(pane_id, |b| b.sidebar_open = !b.sidebar_open);
			app.render();
		},
		PaneAct::GoBack => ops::go_back(app, pane_id),
		PaneAct::GoForward => ops::go_forward(app, pane_id),
		PaneAct::GoUp => ops::go_up(app, pane_id),
		PaneAct::StartPathEdit => super::start_path_edit(app, pane_id),
		PaneAct::CommitPath(raw) => super::commit_path_edit(app, pane_id, raw),
		PaneAct::CancelPathEdit => {
			if let Some(v) = app.stage.registered_mut::<ExplorerView>(pane_id) {
				v.editing_path = false;
			}
			app.render();
			super::focus_content(app, pane_id);
		},
		PaneAct::BlurPathEdit => {
			if let Some(v) = app.stage.registered_mut::<ExplorerView>(pane_id)
				&& v.editing_path
			{
				v.editing_path = false;
				app.render();
			}
		},
		PaneAct::TogglePin => {
			app.session.update_explorer(pane_id, |b| {
				let dir = b.dir.clone();
				b.toggle_pin(dir);
			});
			app.render();
		},
		PaneAct::SetFilter(q) => super::set_filter(app, pane_id, q.clone()),
		PaneAct::ToggleRecursive => super::toggle_recursive(app, pane_id),
		PaneAct::ClearFilter => super::clear_filter(app, pane_id),
		PaneAct::SetMode(mode) => super::set_mode(app, pane_id, *mode),
		PaneAct::ShowSortMenu(btn) => super::menu::show_sort_menu(app, pane_id, *btn),
		PaneAct::ToggleHidden => {
			app.session
				.update_explorer(pane_id, |b| b.show_hidden = !b.show_hidden);
			app.render();
		},
		PaneAct::NewFolder => ops::create_new(app, pane_id, true),
		PaneAct::TogglePreview => {
			app.session
				.update_explorer(pane_id, |b| b.preview_open = !b.preview_open);
			app.render();
		},
		PaneAct::Navigate(path) => ops::navigate(app, pane_id, path.clone()),
		PaneAct::PlaceMenu { host, path, pinned, x, y } => {
			super::menu::show_place_menu(app, pane_id, *host, path.clone(), *pinned, *x, *y);
		},
		PaneAct::OpenRemote(host_id) => {
			app.session
				.new_explorer(*host_id, PathBuf::from("~"), Where::Beside);
			app.render();
		},
		PaneAct::GripStart { left, x } => {
			let start_w = app.session.pane(pane_id).and_then(|p| p.explorer()).map_or(
				if *left { 188 } else { 340 },
				|b| {
					if *left {
						b.sidebar_width
					} else {
						b.preview_width
					}
				},
			);
			if let Some(view) = app.stage.registered_mut::<ExplorerView>(pane_id) {
				view.dragging_grip =
					Some(GripDrag { left_side: *left, start_x: *x, start_width: start_w });
			}
		},
		PaneAct::GripMove { x } => {
			let Some(drag) = app
				.stage
				.registered::<ExplorerView>(pane_id)
				.and_then(|v| v.dragging_grip)
			else {
				return;
			};
			let zoom = crate::view::zoom::factor(app).max(0.5);
			let dx = (*x - drag.start_x) / zoom;
			let raw = if drag.left_side {
				f32::from(drag.start_width) + dx
			} else {
				f32::from(drag.start_width) - dx
			};
			let clamped = if drag.left_side {
				raw.clamp(140.0, 320.0).round() as u16
			} else {
				raw.clamp(220.0, 560.0).round() as u16
			};
			app.session.update_explorer(pane_id, |b| {
				if drag.left_side {
					b.sidebar_width = clamped;
				} else {
					b.preview_width = clamped;
				}
			});
			app.render();
		},
		PaneAct::GripEnd => {
			if let Some(view) = app.stage.registered_mut::<ExplorerView>(pane_id) {
				view.dragging_grip = None;
			}
		},
		PaneAct::Undo => ops::undo(app, pane_id),
		PaneAct::Redo => ops::redo(app, pane_id),
		PaneAct::SetGridSize(size) => {
			let size = *size;
			app.session.update_explorer(pane_id, |b| b.grid_size = size);
			app.render();
		},
		PaneAct::FitWidth(width) => fit_width(app, pane_id, *width),
	}
}

fn stage_action(app: &mut Tern, pane_id: u64, act: &StageAct) {
	match act {
		StageAct::ItemDown { idx, entry, button, clicks, primary, shift, alt, x, y } => {
			if *button == PointerButton::Secondary {
				items::select_on_context(app, pane_id, *idx, &entry.path);
				super::menu::show_entry_menu(app, pane_id, entry.clone(), *x, *y);
				return;
			}
			if *button != PointerButton::Primary {
				return;
			}
			if *clicks >= 2 {
				ops::activate_entry(app, pane_id, entry, *alt);
			} else {
				items::select_index(app, pane_id, *idx, *primary, *shift);
			}
		},
		StageAct::ColumnDown { last, entry, button, clicks, primary, shift, alt, x, y } => {
			let opens = *button == PointerButton::Primary && entry.is_dir();
			if let Some(idx) = last
				&& !opens
			{
				if *button == PointerButton::Secondary {
					items::select_on_context(app, pane_id, *idx, &entry.path);
					super::menu::show_entry_menu(app, pane_id, entry.clone(), *x, *y);
					return;
				}
				if *button != PointerButton::Primary {
					return;
				}
				if *clicks >= 2 {
					ops::activate_entry(app, pane_id, entry, *alt);
				} else {
					items::select_index(app, pane_id, *idx, *primary, *shift);
				}
				return;
			}
			if *button == PointerButton::Secondary {
				super::menu::show_entry_menu(app, pane_id, entry.clone(), *x, *y);
				return;
			}
			if *button != PointerButton::Primary {
				return;
			}
			if opens {
				ops::navigate(app, pane_id, entry.path.clone());
			} else if let Some(parent) = entry.path.parent().map(Path::to_path_buf) {
				if let Some(v) = app.stage.registered_mut::<ExplorerView>(pane_id) {
					v.pending_select = Some(entry.path.clone());
				}
				ops::navigate(app, pane_id, parent);
			}
		},
		StageAct::BackgroundMenu { x, y } => {
			super::menu::show_background_menu(app, pane_id, *x, *y);
		},
		StageAct::ToggleSort(key) => {
			let key = *key;
			app.session.update_explorer(pane_id, |b| b.toggle_sort(key));
			app.render();
		},
	}
}

fn rename_action(app: &mut Tern, pane_id: u64, act: &RenameAct) {
	match act {
		RenameAct::Commit(path, val) => {
			ops::commit_rename(app, pane_id, path.clone(), val);
			super::focus_content(app, pane_id);
		},
		RenameAct::Cancel => {
			ops::cancel_rename(app, pane_id);
			super::focus_content(app, pane_id);
		},
		RenameAct::ClearFocusNeed => {
			if let Some(v) = app.stage.registered_mut::<ExplorerView>(pane_id) {
				v.rename_needs_focus = false;
			}
		},
		RenameAct::Blur(path, val) => {
			let still = app
				.stage
				.registered::<ExplorerView>(pane_id)
				.is_some_and(|v| v.renaming.as_deref() == Some(path.as_path()));
			if still {
				ops::commit_rename(app, pane_id, path.clone(), val);
			}
		},
	}
}

fn detail_action(app: &mut Tern, pane_id: u64, act: DetailAct) {
	let primary = app
		.stage
		.registered::<ExplorerView>(pane_id)
		.and_then(|v| v.primary_selected().cloned());
	let dir = app
		.session
		.pane(pane_id)
		.and_then(|p| p.explorer())
		.map(|b| b.dir.clone());
	match act {
		DetailAct::Open { beside, alt } => {
			if let Some(entry) = primary {
				ops::activate_entry(app, pane_id, &entry, beside || alt);
			}
		},
		DetailAct::ToggleQuickLook => super::toggle_quicklook(app, pane_id),
		DetailAct::Step(delta) => step_quicklook(app, pane_id, delta),
		DetailAct::OpenQuickLook { beside } => {
			super::toggle_quicklook(app, pane_id);
			if let Some(entry) = primary {
				ops::activate_entry(app, pane_id, &entry, beside);
			}
		},
		DetailAct::Copy => ops::copy_selected(app, pane_id),
		DetailAct::Cut => ops::cut_selected(app, pane_id),
		DetailAct::Duplicate => ops::duplicate_selected(app, pane_id),
		DetailAct::Trash => ops::trash_selected(app, pane_id),
		DetailAct::TogglePin => {
			if let Some(entry) = primary {
				let pin = entry.path;
				app.session.update_explorer(pane_id, |b| b.toggle_pin(pin));
				app.render();
			}
		},
		DetailAct::Terminal => match primary {
			Some(entry) if entry.is_dir() => ops::open_terminal_here(app, pane_id, entry.path),
			_ => {
				if let Some(dir) = dir {
					ops::open_terminal_here(app, pane_id, dir);
				}
			},
		},
		DetailAct::TerminalHere => {
			if let Some(dir) = dir {
				ops::open_terminal_here(app, pane_id, dir);
			}
		},
		DetailAct::CopyPath => {
			if let Some(entry) = primary {
				ops::copy_paths_to_clipboard(app, pane_id, vec![entry.path]);
			}
		},
		DetailAct::Reveal => {
			let host = hosts::host_of(pane_id);
			if hosts::on_this_machine(host)
				&& let Some(entry) = primary
			{
				ops::reveal_in_os(app, host, &entry.path);
			}
		},
		DetailAct::NewFolder => ops::create_new(app, pane_id, true),
		DetailAct::OpenGit => {
			let repo = app
				.stage
				.registered::<ExplorerView>(pane_id)
				.and_then(|v| v.backend.repo.clone());
			if let Some(repo) = repo {
				ops::open_git_block(app, pane_id, repo);
			}
		},
	}
}

fn step_quicklook(app: &mut Tern, pane_id: u64, delta: isize) {
	if let Some(view) = app.stage.registered_mut::<ExplorerView>(pane_id) {
		let len = view.visible.len();
		if len == 0 {
			return;
		}
		let next = view
			.cursor
			.unwrap_or(0)
			.saturating_add_signed(delta)
			.min(len - 1);
		view.cursor = Some(next);
		view.anchor = Some(next);
		view.selected.clear();
		view.selected.insert(view.visible[next].path.clone());
		view.scroll_cursor_into_view = true;
	}
	app.render();
}

/// Synchronizes the entire Files block pane (`ExplorerPane` + `StagePane` +
/// live `EmbeddedPreview` host placement).
pub fn sync_pane(app: &mut Tern, pane_id: u64, block: &ExplorerBlock) {
	let host = hosts::host_of(pane_id);
	let today = jiff::Zoned::now().date();
	let now_secs = jiff::Timestamp::now().as_second();
	let zoom = crate::view::zoom::factor(app).max(0.5);

	let cut: Vec<PathBuf> = app
		.explorer
		.clipboard
		.as_ref()
		.filter(|c| c.cut && c.host == host)
		.map(|c| c.paths.clone())
		.unwrap_or_default();

	let remote_name = (!hosts::on_this_machine(host)).then(|| {
		app.session
			.host(host)
			.map_or("remote", |h| h.name.as_str())
			.to_owned()
	});

	let home = remote_name.is_none().then(crate::session::home_dir);
	let crumbs: Vec<CrumbData> = breadcrumbs(&block.dir, home.as_deref())
		.into_iter()
		.map(|seg| {
			let tip = seg.path.display().to_string();
			CrumbData { label: seg.label, path: seg.path, tip }
		})
		.collect();

	// Workspace: the repository, then the folders of this host's other panes.
	let repo = app
		.stage
		.registered::<ExplorerView>(pane_id)
		.and_then(|v| v.backend.repo.as_deref().map(Path::to_path_buf));
	let mut workspace: Vec<PathBuf> = repo.iter().cloned().collect();
	for p in &app.session.panes {
		if workspace.len() >= 6 {
			break;
		}
		let d = p.dir.path.as_path();
		if hosts::host_of(p.id) == host
			&& p.id != pane_id
			&& !d.is_empty()
			&& !workspace.contains(&d.to_path_buf())
		{
			workspace.push(d.to_path_buf());
		}
	}
	let remote_hosts: Vec<(HostId, String)> = app
		.session
		.hosts()
		.iter()
		.filter(|h| !h.is_local() && h.id != host)
		.map(|h| (h.id, h.name.clone()))
		.collect();

	let (show, cleared) = {
		let Tern { ui, stage, .. } = app;
		let Some(view) = stage.registered_mut::<ExplorerView>(pane_id) else {
			return;
		};
		let cx = Cx { host, block, cut: &cut, now_secs };

		refresh_visible(ui, view, &cx, today);

		let rec = view.recursive_search && !view.filter.is_empty();
		let ql = view.quicklook_open;
		let insp = block.preview_open && matches!(block.mode, ViewMode::List | ViewMode::Grid);

		let branch = view
			.backend
			.git
			.as_ref()
			.and_then(|g| g.branch.as_deref())
			.filter(|b| !b.is_empty())
			.map(str::to_owned);

		let filter_count = (!view.filter.is_empty()).then(|| {
			if view.recursive_search {
				view.backend.search.total as usize
			} else {
				view.visible.len()
			}
		});

		let mut sections = Vec::new();
		if block.sidebar_open {
			let favorites = standard_favorites(host, &block.pinned);
			if !favorites.is_empty() {
				sections.push(SidebarSection { title: "Favorites", rows: favorites });
			}
			let ws: Vec<PlaceItem> = workspace
				.iter()
				.map(|p| PlaceItem {
					label: p
						.file_name()
						.and_then(|n| n.to_str())
						.filter(|s| !s.is_empty())
						.map_or_else(|| p.display().to_string(), str::to_owned),
					path: p.clone(),
					host,
					icon: if repo.as_deref() == Some(p.as_path()) {
						Icon::Branch
					} else {
						Icon::Folder
					},
					pinned: false,
				})
				.collect();
			if !ws.is_empty() {
				sections.push(SidebarSection { title: "Workspace", rows: ws });
			}
			let volumes = view
				.volumes
				.get_or_insert_with(|| local_volumes(host))
				.clone();
			if !volumes.is_empty() || !remote_hosts.is_empty() {
				sections.push(SidebarSection { title: "Locations", rows: volumes });
			}
		}

		let primary = view.primary_selected().cloned();
		let (n_sel, sel_bytes) = view
			.visible
			.iter()
			.filter(|e| view.selected.contains(&e.path))
			.fold((0usize, 0u64), |(n, b), e| (n + 1, b + if e.is_dir() { 0 } else { e.size }));
		let selected: Vec<&EntryItem> = view
			.visible
			.iter()
			.filter(|e| view.selected.contains(&e.path))
			.collect();

		let (insp_head, insp_meta) = if insp {
			build_inspector(&cx, primary.as_ref(), &selected, &view.visible, repo.as_deref())
		} else {
			(InspHeadData::Empty, InspMetaData::Empty)
		};

		let ql_head = if ql {
			build_quicklook(primary.as_ref(), view.cursor, view.visible.len())
		} else {
			QlHeadData::default()
		};

		let foot_text = match (n_sel, sel_bytes) {
			(0, _) => format!(
				"{} {}",
				view.visible.len(),
				if view.visible.len() == 1 {
					"item"
				} else {
					"items"
				}
			),
			(n, 0) => format!("{n} of {} selected", view.visible.len()),
			(n, b) => format!("{n} of {} selected · {}", view.visible.len(), format_size(b)),
		};

		let stage_card = items::card(view, block, rec);
		let show_col_preview = block.mode == ViewMode::Columns
			&& !rec
			&& primary.as_ref().is_some_and(|e| !e.is_dir() && n_sel <= 1);
		let col_meta = (block.mode == ViewMode::Columns && !rec).then(|| ColMetaProps {
			title: primary
				.as_ref()
				.map(|e| (e.name.clone(), summary(&cx, e), e.is_dir())),
		});
		let gal_head = (block.mode == ViewMode::Gallery && !rec).then(|| GalHeadProps {
			item: primary.as_ref().map(|e| GalHeadItem {
				icon:    e.icon,
				name:    e.name.clone(),
				summary: summary(&cx, e),
				is_dir:  e.is_dir(),
			}),
		});
		let gal_folder = (block.mode == ViewMode::Gallery && !rec)
			.then(|| {
				primary.as_ref().filter(|e| e.is_dir()).map(|e| {
					let mtime = format_mtime(e.mtime, e.has_meta, cx.now_secs);
					GalFolderProps {
						icon: e.icon,
						name: e.name.clone(),
						sub:  format!("Folder · {mtime}"),
					}
				})
			})
			.flatten();

		let stage_props = items::build_stage_props(
			view,
			&cx,
			zoom,
			stage_card,
			col_meta,
			(show_col_preview, gal_head, gal_folder),
		);

		let file = primary
			.as_ref()
			.filter(|e| !e.is_dir() && n_sel <= 1)
			.map(|e| FileRef { host, path: e.path.clone() });

		// A patch can remove the entire stage branch (including a direct
		// Gallery ↔ Columns switch). Save the live editor before that happens.
		let root = view.root;
		let stage_preview = stage_props.preview_mode();
		if ui.component_state::<ExplorerPane>(root).is_some_and(|old| {
			!old.ql_open
				&& old.stage.preview_mode().is_some()
				&& old.stage.preview_mode() != stage_preview
		}) {
			view.preview.attach_to(ui, root);
		}
		let props = ExplorerProps {
			sidebar_open: block.sidebar_open,
			can_back: block.can_back(),
			can_forward: block.can_forward(),
			can_up: block.can_up(),
			pinned: block.pinned.contains(&block.dir),
			mode: block.mode,
			show_hidden: block.show_hidden,
			preview_open: block.preview_open,
			recursive_search: view.recursive_search,
			filter_empty: view.filter.is_empty(),
			filter_count,
			editing_path: view.editing_path,
			remote_name,
			crumbs,
			branch,
			sidebar_width: block.sidebar_width,
			current_dir: block.dir.clone(),
			sections,
			remote_hosts: if block.sidebar_open {
				remote_hosts
			} else {
				Vec::new()
			},
			insp_open: insp,
			preview_width: block.preview_width,
			ql_open: ql,
			insp_head,
			insp_meta,
			ql_head,
			foot_text,
			live: view.backend.live,
			can_undo: view.backend.can_undo(),
			can_redo: view.backend.can_redo(),
			grid_size: block.grid_size,
			stage: stage_props,
		};
		ui.patch_component::<ExplorerPane>(root, props);
		let slot = ui.component_slot::<ExplorerPane>(root);
		view.preview.attach_to(ui, slot);
		let mut cleared = false;
		let show = match file {
			Some(file) if ql || stage_preview.is_some() || insp => {
				ui.remove_class(view.preview.host, "off");
				Some(file)
			},
			_ => {
				ui.add_class(view.preview.host, "off");
				if view.preview.target.is_some() {
					view.preview.clear(ui);
					cleared = true;
				}
				None
			},
		};
		(show, cleared)
	};

	if let Some(file) = show {
		super::preview::show_file(app, pane_id, &file);
	}
	if cleared {
		crate::view::file::cancel_fetches(app, pane_id);
	}
}

fn build_inspector(
	cx: &Cx,
	primary: Option<&EntryItem>,
	selected: &[&EntryItem],
	entries: &[EntryItem],
	repo: Option<&Path>,
) -> (InspHeadData, InspMetaData) {
	let multi = selected.len() > 1;
	if multi {
		let files = selected.iter().filter(|e| !e.is_dir()).count();
		let folders = selected.len() - files;
		let sel_bytes: u64 = selected
			.iter()
			.filter(|e| !e.is_dir())
			.map(|e| e.size)
			.sum();
		let breakdown = match (folders, files) {
			(0, f) => format!("{f} files"),
			(d, 0) => format!("{d} folders"),
			(d, f) => format!("{d} folders, {f} files"),
		};
		return (InspHeadData::Multi(selected.len()), InspMetaData::Multi {
			breakdown,
			size: format_size(sel_bytes),
		});
	}
	if let Some(entry) = primary {
		let size = if entry.is_dir() || !entry.has_meta {
			String::from("—")
		} else {
			format_size(entry.size)
		};
		let git_tone = git_badge(entry.status).map(|(letter, tone)| {
			let label = match letter {
				"M" => "Modified",
				"A" => "Staged",
				"U" => "Untracked",
				"!" => "Conflicted",
				_ => "Clean",
			};
			(label, tone)
		});
		return (
			InspHeadData::Item {
				icon:   entry.icon,
				name:   entry.name.clone(),
				is_dir: entry.is_dir(),
			},
			InspMetaData::Item {
				kind: entry.kind_label,
				size,
				modified: format_mtime(entry.mtime, entry.has_meta, cx.now_secs),
				perms: format_mode(entry.mode, entry.is_dir(), entry.is_link()),
				git_tone,
				path: entry.path.display().to_string(),
				is_dir: entry.is_dir(),
				pinned: entry.is_dir() && cx.block.pinned.contains(&entry.path),
				local: hosts::on_this_machine(cx.host),
			},
		);
	}
	let folder_dirs = entries.iter().filter(|e| e.is_dir()).count();
	let folder_files = entries.len() - folder_dirs;
	let folder_bytes: u64 = entries.iter().filter(|e| !e.is_dir()).map(|e| e.size).sum();
	(InspHeadData::Folder(cx.block.name().to_owned()), InspMetaData::Folder {
		items_summary: format!("{} ({folder_dirs} folders, {folder_files} files)", entries.len()),
		files_size:    format_size(folder_bytes),
		location:      cx.block.dir.display().to_string(),
		has_repo:      repo.is_some(),
	})
}

fn build_quicklook(entry: Option<&EntryItem>, cursor: Option<usize>, total: usize) -> QlHeadData {
	let Some(entry) = entry else {
		return QlHeadData::default();
	};
	let pos = cursor.map_or(String::new(), |c| format!("{} / {total}", c + 1));
	let size = if entry.has_meta {
		format_size(entry.size)
	} else {
		String::from("—")
	};
	let meta = format!("{} · {size}", entry.kind_label);
	QlHeadData { icon: Some((entry.icon, entry.name.clone(), meta, pos)) }
}

/// `Kind · Size · Modified` of `entry`.
fn summary(cx: &Cx, entry: &EntryItem) -> String {
	let size = if entry.is_dir() || !entry.has_meta {
		String::from("—")
	} else {
		format_size(entry.size)
	};
	let mtime = format_mtime(entry.mtime, entry.has_meta, cx.now_secs);
	format!("{} · {size} · {mtime}", entry.kind_label)
}

/// Recomputes [`ExplorerView::visible`] when the listing, filter or order
/// changed, then lands pending selections and keeps the cursor in range.
fn refresh_visible(ui: &mut Document, view: &mut ExplorerView, cx: &Cx, today: jiff::civil::Date) {
	let block = cx.block;
	let rec = view.recursive_search && !view.filter.is_empty();
	let grouped =
		!rec && block.group != GroupBy::None && matches!(block.mode, ViewMode::List | ViewMode::Grid);
	let listing = stencil_hash::hash((
		cx.host,
		view.backend.rev,
		&block.dir,
		&view.filter,
		rec,
		(block.sort, block.descending, block.folders_first),
		(block.show_hidden, block.show_ignored),
		grouped.then_some((block.group, today)),
	));
	ui.memo::<ExplorerView, _>(view.root, listing, |_, _| {
		let (load, error, items) = if rec {
			let load = if view.backend.search.answered {
				Load::Loaded
			} else {
				Load::Loading
			};
			(load, None, search_entries(&view.backend))
		} else {
			let (load, error, mut items) = view
				.backend
				.current_entries(block.show_hidden, block.show_ignored);
			if !view.filter.is_empty() {
				let needle = view.filter.to_ascii_lowercase();
				items.retain(|e| {
					e.name.to_ascii_lowercase().contains(&needle)
						|| e.kind_label.to_ascii_lowercase().contains(&needle)
				});
			}
			sort_entries(&mut items, block.sort, block.descending, block.folders_first);
			if grouped {
				let order: Vec<usize> = group_entries(&items, block.group, cx.now_secs)
					.into_iter()
					.flat_map(|g| g.indices)
					.collect();
				let mut sorted: Vec<Option<EntryItem>> = items.into_iter().map(Some).collect();
				items = order.into_iter().filter_map(|i| sorted[i].take()).collect();
			}
			(load, error, items)
		};
		view.visible = items;
		view.load = load;
		view.error = error;
		if load == Load::Loaded
			&& view
				.renaming
				.as_ref()
				.is_some_and(|p| !view.visible.iter().any(|e| e.path == *p))
		{
			view.renaming = None;
			view.rename_needs_focus = false;
		}
	});

	if !rec {
		let landed = view
			.pending_select
			.as_ref()
			.and_then(|t| view.visible.iter().position(|e| e.path == *t));
		if let Some(pos) = landed {
			view.selected.clear();
			view.selected.extend(view.pending_select.take());
			view.cursor = Some(pos);
			view.anchor = Some(pos);
			view.scroll_cursor_into_view = true;
		}
		if view
			.pending_rename
			.as_ref()
			.is_some_and(|t| view.visible.iter().any(|e| e.path == *t))
		{
			view.renaming = view.pending_rename.take();
			view.rename_needs_focus = true;
		}
	}
	match view.cursor {
		Some(_) if view.visible.is_empty() => view.cursor = None,
		Some(cur) if cur >= view.visible.len() => view.cursor = Some(view.visible.len() - 1),
		None if block.mode == ViewMode::Gallery && !view.visible.is_empty() => {
			view.cursor = Some(0);
			view.selected.insert(view.visible[0].path.clone());
		},
		_ => {},
	}
}

/// Entries of the recursive search's matches, in match order.
fn search_entries(backend: &ExplorerBackend) -> Vec<EntryItem> {
	backend
		.search
		.matches
		.iter()
		.map(|m| {
			let raw_name = m
				.path
				.rsplit(|&b| b == b'/')
				.next()
				.unwrap_or(&m.path)
				.to_vec();
			let name = String::from_utf8_lossy(&raw_name).into_owned();
			let kind = if m.dir {
				stencil_files::listing::Kind::Dir
			} else {
				stencil_files::listing::Kind::File
			};
			let (kind_label, kind_group, file_type) =
				super::model::classify_kind(&raw_name, kind, false);
			let icon = super::model::entry_icon(&name, m.dir, false);
			EntryItem {
				host: backend.host,
				path: stencil_files::proto::join(&backend.root, &m.path),
				rel: m.path.clone(),
				name,
				raw: raw_name,
				kind,
				flags: stencil_files::listing::Flags::default(),
				size: 0,
				mtime: 0,
				mode: 0,
				status: stencil_files::status::Status::Clean,
				has_meta: false,
				kind_label,
				kind_group,
				file_type,
				icon,
			}
		})
		.collect()
}
