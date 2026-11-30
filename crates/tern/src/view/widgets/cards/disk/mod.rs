//! The Disk widget's card: the volume holding home in full, then the rest.
//!
//! - The head names the volume (`Macintosh HD`) with its file system and medium
//!   under it, and a button that opens it in the file manager.
//! - The space left is the headline, the share used beside it, over a gauge of
//!   the space used (tinted as the bar's meter tints) and the used and total
//!   sizes.
//! - Activity: the disk's read and write rates now and over the last [`SPAN`]
//!   seconds, on one graph scaled to their peak.
//! - Other volumes: every volume a person mounted (external drives, disk
//!   images; never the system's own), each with a small gauge and its free
//!   space; a click opens it.
//! - The foot names the volumes that share home's space (an APFS container's
//!   other volumes, which report the same free space) or where home is mounted,
//!   and on macOS opens the system's storage settings.
//!
//! The bar's sample carries only home's used and total bytes, so the card
//! lists volumes and measures rates itself on a thread of its own
//! ([`sampler`]) that lives while the card shows. Until its first turn
//! lands the card shows the bar's figures, or the volumes the last card
//! listed. `widgets fixture` shows [`fixture`] and starts nothing.
//!
//! For a remote host it runs no sampler: it shows the host's home figures
//! from the bar's sample, names the host under them, and hides the activity,
//! this machine's volumes and the buttons opening them or its settings.
//!
//! Styles: `styles/cards/disk.css` (`.wgc-disk-*`).

#[cfg(desktop)]
mod sampler;

use std::{collections::VecDeque, path::PathBuf};

use parking_lot::Mutex;
use stencil_i18n::tr;
use stencil_math::{DSize, DVec2};
use stencil_tern_icons::Icon;
use stencil_ui::{AttrValue, Event, EventKind, NodeId, Ui, ui};

use super::{Card, Cx, Tern};
use crate::view::procs::units;

/// Rate samples the activity graph spans, one a second.
const SPAN: usize = 60;
/// The activity graph's box (px): the card's inner width, and its height.
const SPARK: DSize = DSize::new(288.0, 32.0);
/// The activity graph's least scale (bytes/s): an idle disk draws flat
/// along the floor rather than its noise blown up.
const FLOOR: u64 = 1 << 20;
/// Other volumes listed at most.
const MOST: usize = 6;
/// Shares of a volume used past which its gauge warns, then alarms (the
/// bar's meter's).
const LEVELS: (f64, f64) = (0.85, 0.95);
/// The system's storage settings (macOS).
const STORAGE_SETTINGS: &str = "x-apple.systempreferences:com.apple.settings.Storage";

/// The volumes the last sampler listed, so a card showing again names them
/// at once.
static LAST: Mutex<Option<Turn>> = Mutex::new(None);

/// The Disk widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(DiskCard::default())
}

/// What a volume is stored on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Medium {
	/// Flash.
	Ssd,
	/// Spinning platters.
	Hdd,
	/// Not told.
	#[default]
	Unknown,
}

/// A mounted volume.
#[derive(Clone, Debug, Default, PartialEq)]
struct Volume {
	/// Its name (`Macintosh HD`; on Linux its mount point's last part).
	name:      String,
	/// Where it is mounted.
	mount:     PathBuf,
	/// Its file system as the OS names it (`apfs`, `exfat`).
	fs:        String,
	/// What it is stored on.
	medium:    Medium,
	/// Its size in bytes.
	total:     u64,
	/// Bytes free for files (on macOS counting purgeable space, as Finder
	/// does).
	free:      u64,
	/// Ejectable (an external drive, a card).
	removable: bool,
	/// Mounted read-only.
	read_only: bool,
}

/// One turn of the sampler.
#[derive(Clone, Debug, Default, PartialEq)]
struct Turn {
	/// The volume holding home.
	home:   Option<Volume>,
	/// The other volumes a person mounted, by name.
	others: Vec<Volume>,
	/// The names of the volumes sharing home's space.
	shared: Vec<String>,
	/// Home's disk's read and write bytes per second since the previous
	/// turn (none on the first).
	rates:  Option<[u64; 2]>,
}

/// What the card shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Model {
	/// The home volume's name.
	name:     String,
	/// Its file system and medium (`APFS · SSD`).
	sub:      String,
	/// Where it is mounted, once listed.
	mount:    Option<PathBuf>,
	/// Its used bytes.
	used:     u64,
	/// Its size in bytes (0: nothing known yet).
	total:    u64,
	/// Whether the activity section shows (something measures it).
	activity: bool,
	/// The read and write rates now, once measured.
	rates:    Option<[u64; 2]>,
	/// The graph's scale: the highest rate it spans.
	peak:     u64,
	/// The graph's read area, read line and write line.
	spark:    [String; 3],
	/// The other volumes.
	others:   Vec<Volume>,
	/// The volumes sharing home's space.
	shared:   Vec<String>,
	/// The remote host it shows, by name (`None`: this machine).
	host:     Option<String>,
}

/// The Disk card: its data, its sampler and its drawn parts.
#[derive(Default)]
struct DiskCard {
	/// The latest volumes.
	turn:    Option<Turn>,
	/// Home's disk's recent read and write rates, oldest first.
	history: VecDeque<[u64; 2]>,
	/// The graph's paths and scale for [`Self::history`].
	spark:   ([String; 3], u64),
	/// Something new arrived since the last read.
	dirty:   bool,
	/// The bar's home figures (used, total) the last read saw.
	bar:     Option<(u64, u64)>,
	/// Fixed data stands in.
	fixed:   bool,
	/// The remote host the meters show, by name (`None`: this machine).
	remote:  Option<String>,
	/// The sampler, while the card shows live data.
	#[cfg(desktop)]
	sampler: Option<sampler::Sampler>,
	/// What it shows.
	model:   Model,
	/// What it drew, and its parts.
	drawn:   Option<(Model, Parts)>,
}

impl DiskCard {
	/// Takes a turn: its volumes, its rates onto the graph.
	fn take(&mut self, turn: Turn) {
		if let Some(rates) = turn.rates {
			if self.history.len() == SPAN {
				self.history.pop_front();
			}
			self.history.push_back(rates);
			self.spark = spark(&self.history);
		}
		self.turn = Some(turn);
		self.dirty = true;
	}

	/// Starts the sampler on the first read and takes the turns it brought.
	#[cfg(desktop)]
	fn sample(&mut self, wake: &stencil_thread::Wake) {
		if self.sampler.is_none() {
			self.sampler = sampler::Sampler::start(wake.clone());
			if self.turn.is_none()
				&& let Some(last) = LAST.lock().clone()
			{
				self.turn = Some(Turn { rates: None, ..last });
				self.dirty = true;
			}
		}
		let turns: Vec<Turn> = self
			.sampler
			.as_ref()
			.map_or_default(|s| s.turns.try_iter().collect());
		if let Some(last) = turns.last() {
			*LAST.lock() = Some(last.clone());
		}
		for turn in turns {
			self.take(turn);
		}
	}

	/// This platform lists no volumes.
	#[cfg(not(desktop))]
	#[expect(
		clippy::unused_self,
		clippy::needless_pass_by_ref_mut,
		reason = "the desktop sampler's signature"
	)]
	fn sample(&mut self, _: &stencil_thread::Wake) {
		let _ = &LAST;
	}

	/// Whether anything measures the disk's activity.
	const fn measured(&self) -> bool {
		#[cfg(desktop)]
		if self.sampler.is_some() {
			return true;
		}
		self.fixed
	}

	/// What the card shows now.
	fn model(&self) -> Model {
		if let Some(host) = &self.remote {
			let (used, total) = self.bar.unwrap_or_default();
			return Model {
				name: tr!("widgets.disk.home_volume").into_owned(),
				sub: host.clone(),
				used,
				total,
				host: Some(host.clone()),
				..Model::default()
			};
		}
		let home = self.turn.as_ref().and_then(|t| t.home.as_ref());
		let (used, total) = match home {
			Some(h) => (h.total.saturating_sub(h.free), h.total),
			None => self.bar.unwrap_or_default(),
		};
		let (spark, peak) = self.spark.clone();
		Model {
			name: home
				.map_or_else(|| tr!("widgets.disk.home_volume").into_owned(), |h| h.name.clone()),
			sub: home.map_or_default(describe),
			mount: home.map(|h| h.mount.clone()),
			used,
			total,
			activity: self.measured(),
			rates: self.history.back().copied(),
			peak,
			spark,
			others: self
				.turn
				.as_ref()
				.map_or_default(|t| t.others.iter().take(MOST).cloned().collect()),
			shared: self.turn.as_ref().map_or_default(|t| t.shared.clone()),
			host: None,
		}
	}
}

impl Card for DiskCard {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let feeds = &cx.app.widgets.feeds;
		if feeds.fixed() {
			if !self.fixed {
				#[cfg(desktop)]
				{
					self.sampler = None;
				}
				self.fixed = true;
				self.history.clear();
				let (turn, history) = fixture();
				for rates in history {
					self.take(Turn { rates: Some(rates), ..Turn::default() });
				}
				self.take(Turn { rates: None, ..turn });
			}
		} else {
			let remote = super::super::feeds::remote(cx.app);
			if self.fixed || remote != self.remote.as_deref() {
				self.fixed = false;
				self.remote = remote.map(str::to_owned);
				#[cfg(desktop)]
				{
					self.sampler = None;
				}
				self.turn = None;
				self.history.clear();
				self.spark = Default::default();
				self.dirty = true;
			}
			if self.remote.is_none() {
				self.sample(feeds.wake());
			}
		}
		let bar = feeds.latest().map(|v| (v.disk_used, v.disk_total));
		if !self.dirty && bar == self.bar && self.drawn.is_some() {
			return false;
		}
		self.dirty = false;
		self.bar = bar;
		let model = self.model();
		let changed = self.drawn.is_none() || model != self.model;
		self.model = model;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let (was, parts) = match self.drawn.take() {
			Some((was, parts)) => (Some(was), parts),
			None => (None, Parts::mount(ui, body)),
		};
		parts.fill(ui, was.as_ref(), &self.model);
		self.drawn = Some((self.model.clone(), parts));
	}
}

/// The card's elements.
#[derive(Clone, Copy)]
struct Parts {
	/// `.wgc-title`: the volume's name.
	title:  NodeId,
	/// `.wgc-sub`: its file system and medium.
	sub:    NodeId,
	/// The head's open button (`data-mount`).
	open:   NodeId,
	/// `.wgc-hero`.
	hero:   NodeId,
	/// The free space's figure.
	num:    NodeId,
	/// Its unit.
	unit:   NodeId,
	/// The share used.
	cap:    NodeId,
	/// The gauge and its legend.
	gauge:  NodeId,
	/// `.wgc-meter` (`data-level`).
	meter:  NodeId,
	/// `.wgc-fill`.
	fill:   NodeId,
	/// The used size.
	used:   NodeId,
	/// The total size.
	total:  NodeId,
	/// What the card says before it knows anything.
	empty:  NodeId,
	/// The activity section.
	io:     NodeId,
	/// The graph's scale.
	peak:   NodeId,
	/// The read rate.
	read:   NodeId,
	/// The write rate.
	write:  NodeId,
	/// The graph's read area.
	area:   NodeId,
	/// Its read line.
	rline:  NodeId,
	/// Its write line.
	wline:  NodeId,
	/// The other volumes' section.
	vols:   NodeId,
	/// Their list.
	list:   NodeId,
	/// `.wgc-foot`.
	foot:   NodeId,
	/// What the foot says.
	note:   NodeId,
	/// The foot's storage settings button.
	manage: NodeId,
}

impl Parts {
	/// Mounts the card's skeleton into `body`.
	fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Self {
		let open_label = stencil_platform::in_file_manager_label(&tr!("widgets.disk.show"));
		let viewbox = format!("0 0 {} {}", SPARK.w, SPARK.h);
		let head = ui!(ui, body =>
			<div class="wgc-head">
				<span class="wgc-ico" aria-hidden="true"><i:cylinder/></span>
				<div class="wgc-name">
					<span ref=title class="wgc-title"/>
					<span ref=sub class="wgc-sub"/>
				</div>
				<div class="wgc-tools">
					<button ref=open class="wgc-act" aria-label={open_label.clone()} title={open_label}><i:folder-open/></button>
				</div>
			</div>
		);
		let hero = ui!(ui, body =>
			<div class="wgc-hero">
				<span ref=num class="wgc-num"/>
				<span ref=unit class="wgc-unit"/>
				<span ref=cap class="wgc-cap"/>
			</div>
		);
		let gauge = ui!(ui, body =>
			<div class="wgc-disk-gauge">
				<div ref=meter class="wgc-meter"><span ref=fill class="wgc-fill"/></div>
				<div class="wgc-disk-legend">
					<span><span ref=used class="wgc-disk-n"/>{tr!("widgets.disk.used")}</span>
					<span><span ref=total class="wgc-disk-n"/>{tr!("widgets.disk.total")}</span>
				</div>
			</div>
		);
		let empty = ui!(ui, body => <div class="wgc-empty" hidden/>).root;
		let io = ui!(ui, body =>
			<div class="wgc-sec wgc-disk-io">
				<div class="wgc-sh"><span>{tr!("widgets.disk.activity")}</span><span ref=peak class="wgc-disk-peak"/></div>
				<div class="wgc-disk-rates">
					<span class="wgc-disk-rate" data-io="read"><span class="wgc-disk-key"/>{tr!("widgets.disk.read")}<span ref=read class="wgc-v"/></span>
					<span class="wgc-disk-rate" data-io="write"><span class="wgc-disk-key"/>{tr!("widgets.disk.write")}<span ref=write class="wgc-v"/></span>
				</div>
				<svg class="wgc-spark wgc-disk-spark" viewBox={viewbox} aria-hidden="true">
					<path ref=area class="wgc-disk-area" fill="currentColor" fill-opacity="0.14" stroke="none"/>
					<path ref=rline class="wgc-disk-rline" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>
					<path ref=wline class="wgc-disk-wline" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>
				</svg>
			</div>
		);
		let vols = ui!(ui, body =>
			<div class="wgc-sec wgc-disk-vols" hidden>
				<div class="wgc-sh"><span>{tr!("widgets.disk.other_volumes")}</span><span>{tr!("widgets.disk.free")}</span></div>
				<div ref=list class="wgc-disk-list"/>
			</div>
		);
		let foot = ui!(ui, body =>
			<div class="wgc-foot">
				<span ref=note class="wgc-hint"/>
				<button ref=manage class="wgc-btn" title={tr!("widgets.disk.open_storage_in_system_settings")}><i:gear/>{tr!("widgets.disk.storage_settings")}</button>
			</div>
		);
		let open = head.open;
		ui.on(open, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			let mount = app
				.ui
				.attr(open, "data-mount")
				.and_then(AttrValue::text)
				.map(|t| PathBuf::from(&*t));
			if let Some(mount) = mount {
				app.system.open_path(mount);
			}
		});
		ui.on(foot.manage, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			app.system.open_url(STORAGE_SETTINGS);
		});
		Self {
			title: head.title,
			sub: head.sub,
			open,
			hero: hero.root,
			num: hero.num,
			unit: hero.unit,
			cap: hero.cap,
			gauge: gauge.root,
			meter: gauge.meter,
			fill: gauge.fill,
			used: gauge.used,
			total: gauge.total,
			empty,
			io: io.root,
			peak: io.peak,
			read: io.read,
			write: io.write,
			area: io.area,
			rline: io.rline,
			wline: io.wline,
			vols: vols.root,
			list: vols.list,
			foot: foot.root,
			note: foot.note,
			manage: foot.manage,
		}
	}

	/// Shows `m`, touching only what changed since `was`.
	fn fill(self, ui: &mut Ui<Tern>, was: Option<&Model>, m: &Model) {
		let new = |f: &dyn Fn(&Model) -> bool| was.is_none_or(f);
		if new(&|w| w.name != m.name || w.sub != m.sub || w.mount != m.mount) {
			ui.set_text(self.title, &m.name);
			ui.set_text(self.sub, &m.sub);
			ui.set_attr(self.sub, "hidden", m.sub.is_empty());
			ui.set_attr(self.open, "hidden", m.mount.is_none());
			if let Some(mount) = &m.mount {
				ui.set_attr(self.open, "data-mount", mount.display().to_string());
			}
		}
		if new(&|w| w.used != m.used || w.total != m.total || w.activity != m.activity) {
			let known = m.total > 0;
			ui.set_attr(self.hero, "hidden", !known);
			ui.set_attr(self.gauge, "hidden", !known);
			ui.set_attr(self.empty, "hidden", known);
			if known {
				let free = units::size(m.total.saturating_sub(m.used));
				let (num, unit) = free.split_once(' ').unwrap_or((free.as_str(), ""));
				ui.set_text(self.num, num);
				ui.set_text(
					self.unit,
					&tr!("widgets.disk.free_2", unit = stencil_i18n::Arg::display(&unit)),
				);
				let share = share(m.used, m.total);
				ui.set_text(
					self.cap,
					&tr!("widgets.disk.used_2", value = format!("{:.0}", share * 100.0)),
				);
				ui.style(self.fill).var("--v", fill_share(share));
				level(ui, self.meter, share);
				ui.set_text(self.used, &units::size(m.used));
				ui.set_text(self.total, &units::size(m.total));
			} else {
				let say = if m.activity || m.host.is_some() {
					tr!("widgets.disk.reading_volumes")
				} else {
					tr!("widgets.disk.no_volumes")
				};
				ui.set_text(self.empty, &say);
			}
		}
		if new(&|w| w.activity != m.activity || w.rates != m.rates || w.spark != m.spark) {
			ui.set_attr(self.io, "hidden", !m.activity);
			let rate = |r: Option<u64>| {
				r.map_or_else(
					|| String::from("–"),
					|r| tr!("widgets.disk.s", value = stencil_i18n::Arg::display(&(units::size(r))),),
				)
			};
			ui.set_text(self.read, &rate(m.rates.map(|r| r[0])));
			ui.set_text(self.write, &rate(m.rates.map(|r| r[1])));
			let peak = if m.spark[1].is_empty() {
				tr!("widgets.disk.measuring").into_owned()
			} else {
				tr!("widgets.disk.peak_s", value = stencil_i18n::Arg::display(&(units::size(m.peak))))
			};
			ui.set_text(self.peak, &peak);
			ui.set_attr(self.area, "d", m.spark[0].clone());
			ui.set_attr(self.rline, "d", m.spark[1].clone());
			ui.set_attr(self.wline, "d", m.spark[2].clone());
		}
		if new(&|w| w.others != m.others) {
			ui.set_attr(self.vols, "hidden", m.others.is_empty());
			ui.clear_children(self.list);
			for v in &m.others {
				row(ui, self.list, v);
			}
		}
		if new(&|w| w.shared != m.shared || w.mount != m.mount || w.host != m.host) {
			ui.clear_children(self.note);
			ui.remove_attr(self.note, "title");
			if !m.shared.is_empty() {
				ui.append_text(self.note, "Shares space with ");
				let names = ui!(ui, self.note => <span class="wgc-disk-names"/>).root;
				ui.append_text(names, &list(&m.shared));
				ui.set_attr(
					self.note,
					"title",
					tr!(
						"widgets.disk.shares_space_with",
						value = stencil_i18n::Arg::display(&(list(&m.shared))),
					),
				);
			} else if let Some(mount) = &m.mount {
				ui.append_text(self.note, "Mounted at ");
				let path = ui!(ui, self.note => <span class="wgc-disk-path"/>).root;
				ui.append_text(path, &mount.display().to_string());
				ui.set_attr(
					self.note,
					"title",
					tr!(
						"widgets.disk.mounted_at",
						value = stencil_i18n::Arg::display(&(mount.display())),
					),
				);
			}
			let settings = cfg!(target_os = "macos") && m.host.is_none();
			ui.set_attr(self.manage, "hidden", !settings);
			let empty = m.shared.is_empty() && m.mount.is_none() && !settings;
			ui.set_attr(self.foot, "hidden", empty);
		}
	}
}

/// Mounts volume `v`'s row into `list`: a click opens it.
fn row(ui: &mut Ui<Tern>, list: NodeId, v: &Volume) {
	let share = share(v.total.saturating_sub(v.free), v.total);
	let title = tr!(
		"widgets.disk.free_of",
		value1 = stencil_i18n::Arg::display(&v.name),
		value2 = stencil_i18n::Arg::display(&(units::size(v.free))),
		value3 = stencil_i18n::Arg::display(&(units::size(v.total))),
		value4 = stencil_i18n::Arg::display(&(v.mount.display())),
	);
	let r = ui!(ui, list =>
		<div class="wgc-disk-vol" role="button" aria-label={tr!(
			"widgets.disk.open_2",
			value = stencil_i18n::Arg::display(&v.name),
		)} title={title}>
			<span ref=ico class="wgc-disk-vico" aria-hidden="true"/>
			<span class="wgc-disk-vname">{v.name.clone()}</span>
			<span ref=tag class="wgc-disk-tag" hidden/>
			<span ref=meter class="wgc-meter wgc-disk-vbar"><span ref=fill class="wgc-fill"/></span>
			<span class="wgc-v">{units::size(v.free)}</span>
		</div>
	);
	// A read-only volume is most often a mounted image (an installer).
	let icon = if v.read_only {
		Icon::Box
	} else {
		Icon::Cylinder
	};
	stencil_ui::Component::<Tern>::mount(icon, ui, r.ico);
	let tag = if v.read_only {
		Some(tr!("widgets.disk.read_only"))
	} else if v.removable {
		Some(tr!("widgets.disk.external"))
	} else {
		None
	};
	if let Some(tag) = tag {
		ui.set_text(r.tag, &tag);
		ui.set_attr(r.tag, "hidden", false);
	}
	ui.style(r.fill).var("--v", fill_share(share));
	// A read-only volume (an image) is full by design, never a worry.
	if !v.read_only {
		level(ui, r.meter, share);
	}
	let mount = v.mount.clone();
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		app.system.open_path(mount.clone());
	});
}

/// Tints gauge `meter` by how full it is.
fn level(ui: &mut Ui<Tern>, meter: NodeId, share: f64) {
	if share >= LEVELS.1 {
		ui.set_attr(meter, "data-level", "bad");
	} else if share >= LEVELS.0 {
		ui.set_attr(meter, "data-level", "warn");
	} else {
		ui.remove_attr(meter, "data-level");
	}
}

/// A gauge's fill share (`--v`, 0–1) for `share`.
const fn fill_share(share: f64) -> f32 {
	#[expect(clippy::cast_possible_truncation, reason = "a share to draw")]
	let v = share as f32;
	v
}

/// `part` of `whole`, 0–1.
fn share(part: u64, whole: u64) -> f64 {
	if whole == 0 {
		return 0.0;
	}
	#[expect(clippy::cast_precision_loss, reason = "a share to show")]
	let share = (part as f64 / whole as f64).clamp(0.0, 1.0);
	share
}

/// A volume's file system and medium, as people call them (`APFS · SSD`).
fn describe(v: &Volume) -> String {
	let fs = match v.fs.to_ascii_lowercase().as_str() {
		"apfs" => "APFS",
		"hfs" => "Mac OS Extended",
		"exfat" => "ExFAT",
		"msdos" | "vfat" | "fat32" => "MS-DOS (FAT)",
		"ntfs" => "NTFS",
		"btrfs" => "Btrfs",
		"zfs" => "ZFS",
		"xfs" => "XFS",
		"smbfs" => "SMB",
		"nfs" => "NFS",
		_ => v.fs.as_str(),
	};
	let medium = match v.medium {
		Medium::Ssd => Some(tr!("widgets.disk.ssd")),
		Medium::Hdd => Some(tr!("widgets.disk.hard_disk")),
		Medium::Unknown => None,
	};
	[Some(fs).filter(|f| !f.is_empty()), medium.as_deref()]
		.into_iter()
		.flatten()
		.collect::<Vec<_>>()
		.join(" · ")
}

/// `names` as a sentence lists them (`a`, `a and b`, `a, b and c`).
fn list(names: &[String]) -> String {
	match names {
		[] => String::new(),
		[one] => one.clone(),
		[rest @ .., last] => tr!(
			"widgets.disk.and",
			value = stencil_i18n::Arg::display(&(rest.join(", "))),
			last = stencil_i18n::Arg::display(&last),
		),
	}
}

/// The activity graph's paths (read area, read line, write line) and scale
/// for `history`, the newest sample on the right edge, [`SPAN`] across.
fn spark(history: &VecDeque<[u64; 2]>) -> ([String; 3], u64) {
	let peak = history.iter().flatten().copied().max().unwrap_or(0);
	if history.len() < 2 {
		return (Default::default(), peak);
	}
	let DSize { w, h } = SPARK;
	let n = history.len().min(SPAN);
	let scale = peak.max(FLOOR);
	let points = |k: usize| -> Vec<Option<DVec2>> {
		history
			.iter()
			.skip(history.len() - n)
			.enumerate()
			.map(|(i, r)| {
				let x = stencil_kit::meter::at(SPAN - n + i, SPAN);
				Some(DVec2::new(x, (1.0 + share(r[k], scale) * (h - 3.0)) / h))
			})
			.collect()
	};
	let (rline, area) = stencil_kit::meter::paths(&points(0), w, h, h);
	let (wline, _) = stencil_kit::meter::paths(&points(1), w, h, h);
	([area, rline, wline], peak)
}

/// The fixed volumes and rate history `widgets fixture` shows: home as the
/// bar's fixture has it (612 GB of 994 GB used), a work volume in its
/// space, an external drive, a nearly full archive disk and a mounted
/// installer image.
fn fixture() -> (Turn, Vec<[u64; 2]>) {
	const GB: u64 = 1 << 30;
	const MB: u64 = 1 << 20;
	let volume = |name: &str, mount: &str, fs: &str, medium, total, free| Volume {
		name: name.to_owned(),
		mount: PathBuf::from(mount),
		fs: fs.to_owned(),
		medium,
		total,
		free,
		removable: false,
		read_only: false,
	};
	let home = volume("Macintosh HD", "/", "apfs", Medium::Ssd, 994 * GB, 382 * GB);
	let others = vec![
		Volume {
			removable: true,
			..volume("Backup", "/Volumes/Backup", "exfat", Medium::Ssd, 1862 * GB, 1214 * GB)
		},
		Volume {
			removable: true,
			..volume(
				"Photo Archive",
				"/Volumes/Photo Archive",
				"hfs",
				Medium::Hdd,
				3726 * GB,
				141 * GB,
			)
		},
		Volume {
			read_only: true,
			..volume("Xcode 26.1", "/Volumes/Xcode 26.1", "hfs", Medium::Unknown, 11 * GB, 0)
		},
	];
	// A quiet disk with a build's burst: reads ramp up, then its writes.
	let peak = |i: u64, at: u64, width: u64, height: u64| {
		let d = i.abs_diff(at);
		if d < width {
			height * (width - d) / width
		} else {
			0
		}
	};
	let history = (0..SPAN as u64)
		.map(|i| {
			let read =
				3 * MB + (i * 7 % 11) * MB / 2 + peak(i, 22, 5, 46 * MB) + peak(i, 44, 3, 28 * MB);
			let write = MB + (i * 5 % 9) * MB / 3 + peak(i, 47, 6, 64 * MB);
			[read, write]
		})
		.collect();
	let turn = Turn { home: Some(home), others, shared: vec![String::from("Work")], rates: None };
	(turn, history)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn disk_card_lists_names_as_a_sentence() {
		let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		assert_eq!(list(&names(&["Work"])), "Work");
		assert_eq!(list(&names(&["Work", "Srv"])), "Work and Srv");
		assert_eq!(list(&names(&["A", "B", "C"])), "A, B and C");
	}
}
