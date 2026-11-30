//! The Network widget's card: the meters' host's traffic and the link it runs
//! over, where the bar only fits the two speeds.
//!
//! - Download and upload now, as two figures, over a mirrored graph of the
//!   meters' window (received above the axis, sent below, on one scale so their
//!   sizes compare), its scale named in its corner.
//! - The window's peak and average speeds and what it moved, beside what the
//!   link moved since boot (its interface's counters).
//! - The link: its kind and name in the header (`Wi-Fi · en0`), then its IP
//!   address (a button copies it), router and any other interface with an
//!   address of its own (a VPN, a second link); "Not connected" offline.
//! - The foot says how often it measures, and (macOS) opens the network
//!   settings.
//!
//! The speeds come from the meters' samples ([`super::super::feeds`]); the
//! link is looked up off the UI thread ([`look`]: the system's primary
//! interface, its addresses and counters) when the card opens and every
//! [`LOOK`] while it shows. Under `widgets fixture` a fixed link stands in.
//!
//! For a remote host the speeds are the host's; the header names the host,
//! and the link (this machine's) and the settings button hide.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use stencil_i18n::tr;
use stencil_math::{DSize, DVec2};
use stencil_procs::Vitals;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, Ui, ui};

use super::{
	super::{
		draw::{Glyph, SPAN},
		feeds::EVERY,
	},
	Card, Tern, glyph_into,
};
use crate::view::{procs::units, widgets::face::Cx};

/// The graph's box (px): the card's inner width, and its height.
const GRAPH: DSize = DSize::new(272.0, 60.0);
/// The least the graph's scale reads (bytes/s), so an idle line stays low.
const FLOOR: u64 = 64 << 10;
/// How often the link is looked up again while the card shows.
#[cfg(desktop)]
const LOOK: std::time::Duration = std::time::Duration::from_secs(5);

/// The Network widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(Network::default())
}

/// Received and sent figures (bytes, or bytes per second).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pair {
	/// Received.
	rx: u64,
	/// Sent.
	tx: u64,
}

/// What kind of link carries the traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(desktop), expect(dead_code, reason = "only the native lookup finds these links"))]
enum Kind {
	/// Wi-Fi.
	WiFi,
	/// A cable.
	Ethernet,
	/// A cellular modem.
	Cellular,
	/// A tunnel.
	Vpn,
	/// Anything else.
	Other,
}

impl Kind {
	/// Its name, where the system gives the link none.
	fn word(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::WiFi => tr!("widgets.cards_network.kind_wifi"),
			Self::Ethernet => tr!("widgets.cards_network.kind_ethernet"),
			Self::Cellular => tr!("widgets.cards_network.kind_cellular"),
			Self::Vpn => tr!("widgets.cards_network.kind_vpn"),
			Self::Other => tr!("widgets.cards_network.kind_other"),
		}
	}

	/// Its icon.
	const fn icon(self) -> Icon {
		match self {
			Self::WiFi => Icon::Wifi,
			Self::Ethernet => Icon::Ethernet,
			Self::Vpn => Icon::Shield,
			Self::Cellular | Self::Other => Icon::Globe,
		}
	}
}

/// The link the traffic runs over: the system's primary interface.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Link {
	/// Its interface (`en0`).
	interface: String,
	/// Its kind.
	kind:      Kind,
	/// What the network settings call it (`Wi-Fi`), if they do.
	label:     Option<String>,
	/// Its router.
	router:    Option<IpAddr>,
	/// Its IPv4 address.
	ipv4:      Option<Ipv4Addr>,
	/// Its global IPv6 address.
	ipv6:      Option<Ipv6Addr>,
	/// What it moved since boot (its counters), where they read.
	boot:      Option<Pair>,
	/// Other interfaces up with a routable IPv4 address of their own.
	others:    Vec<(String, IpAddr)>,
}

impl Link {
	/// Its name: the settings' label, else its kind's.
	fn name(&self) -> std::borrow::Cow<'_, str> {
		self
			.label
			.as_deref()
			.map_or_else(|| self.kind.word(), std::borrow::Cow::Borrowed)
	}

	/// The address worth copying: IPv4, else IPv6.
	fn address(&self) -> Option<IpAddr> {
		self
			.ipv4
			.map(IpAddr::V4)
			.or_else(|| self.ipv6.map(IpAddr::V6))
	}
}

/// The traffic the meters' window holds.
#[derive(Clone, Debug, Default, PartialEq)]
struct Traffic {
	/// The newest sample's `seq` (0: no sample yet).
	seq:    u64,
	/// The newest speeds.
	now:    Pair,
	/// The window's fastest speeds.
	peak:   Pair,
	/// The window's average speeds.
	avg:    Pair,
	/// What the window moved (bytes).
	moved:  Pair,
	/// How long the window spans (s).
	span:   u64,
	/// Its speeds, oldest first.
	series: Vec<Pair>,
}

impl Traffic {
	/// The traffic in `history` (oldest first).
	fn of(history: &std::collections::VecDeque<Vitals>) -> Self {
		let Some(last) = history.back() else {
			return Self::default();
		};
		let series: Vec<Pair> = history
			.iter()
			.map(|v| Pair { rx: v.net_rx, tx: v.net_tx })
			.collect();
		let n = series.len() as u64;
		let every = EVERY.as_secs();
		let sum = series.iter().fold(Pair::default(), |s, p| Pair {
			rx: s.rx.saturating_add(p.rx),
			tx: s.tx.saturating_add(p.tx),
		});
		Self {
			seq: last.seq,
			now: Pair { rx: last.net_rx, tx: last.net_tx },
			peak: series
				.iter()
				.fold(Pair::default(), |m, p| Pair { rx: m.rx.max(p.rx), tx: m.tx.max(p.tx) }),
			avg: Pair { rx: sum.rx / n, tx: sum.tx / n },
			moved: Pair { rx: sum.rx.saturating_mul(every), tx: sum.tx.saturating_mul(every) },
			span: n * every,
			series,
		}
	}
}

/// Where the link lookup stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Linked {
	/// Not looked up yet.
	#[default]
	Unknown,
	/// No route out.
	#[cfg_attr(
		not(desktop),
		expect(dead_code, reason = "only the desktop link lookups find no route")
	)]
	Offline,
	/// Over this link.
	Up(Link),
}

/// The link lookups running for the card.
#[cfg(desktop)]
struct Looks {
	/// Where lookups send what they found.
	tx:    flume::Sender<Option<Link>>,
	/// What they found.
	rx:    flume::Receiver<Option<Link>>,
	/// One runs.
	busy:  bool,
	/// When the last one started.
	asked: Option<web_time::Instant>,
}

/// The card's content, and the parts it drew.
#[derive(Default)]
struct Network {
	/// The traffic it shows.
	traffic:  Traffic,
	/// The link it shows.
	linked:   Linked,
	/// [`Self::traffic`] changed since the last paint.
	new_rate: bool,
	/// [`Self::linked`] changed since the last paint.
	new_link: bool,
	/// Its link lookups.
	#[cfg(desktop)]
	looks:    Option<Looks>,
	/// The remote host the meters show, by name (`None`: this machine).
	remote:   Option<String>,
	/// The parts it drew (after the first paint).
	parts:    Option<Parts>,
}

/// The card's parts updated in place.
struct Parts {
	/// The header's icon.
	ico:    NodeId,
	/// The header's link name.
	kind:   NodeId,
	/// The header's interface.
	iface:  NodeId,
	/// The download figure and its unit.
	rx:     (NodeId, NodeId),
	/// The upload figure and its unit.
	tx:     (NodeId, NodeId),
	/// The graph's received area, line and newest point.
	g_rx:   (NodeId, NodeId, NodeId),
	/// The graph's sent area, line and newest point.
	g_tx:   (NodeId, NodeId, NodeId),
	/// The graph's scale.
	scale:  NodeId,
	/// The table's rows' value cells: peak, average, window, since boot.
	cells:  [(NodeId, NodeId); 4],
	/// The window row's label.
	window: NodeId,
	/// The link's section.
	conn:   NodeId,
	/// The foot's note.
	note:   NodeId,
	/// The foot's network settings button, where there is one.
	manage: Option<NodeId>,
}

impl Card for Network {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let feeds = &cx.app.widgets.feeds;
		let seq = feeds.vitals.back().map_or(0, |v| v.seq);
		if seq != self.traffic.seq || feeds.vitals.is_empty() != self.traffic.series.is_empty() {
			let traffic = Traffic::of(&feeds.vitals);
			if traffic != self.traffic {
				self.traffic = traffic;
				self.new_rate = true;
			}
		}
		let remote = super::super::feeds::remote(cx.app);
		if remote != self.remote.as_deref() {
			self.remote = remote.map(str::to_owned);
			self.linked = Linked::Unknown;
			#[cfg(desktop)]
			{
				self.looks = None;
			}
			self.new_link = true;
		}
		let linked = if feeds.fixed() {
			Some(Linked::Up(fixture()))
		} else if self.remote.is_some() {
			None
		} else {
			self.poll(cx)
		};
		if let Some(linked) = linked
			&& linked != self.linked
		{
			self.linked = linked;
			self.new_link = true;
		}
		self.parts.is_none() || self.new_rate || self.new_link
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let parts = if let Some(parts) = self.parts.take() {
			parts
		} else {
			self.new_rate = true;
			self.new_link = true;
			mount(ui, body)
		};
		if self.new_rate {
			self.paint_traffic(ui, &parts);
		}
		if self.new_link {
			self.paint_link(ui, &parts);
		}
		self.new_rate = false;
		self.new_link = false;
		self.parts = Some(parts);
	}
}

impl Network {
	/// Starts a link lookup when none ran for [`LOOK`], and takes what
	/// the last one found.
	#[cfg(desktop)]
	fn poll(&mut self, cx: &Cx<'_>) -> Option<Linked> {
		let looks = self.looks.get_or_insert_with(|| {
			let (tx, rx) = flume::unbounded();
			Looks { tx, rx, busy: false, asked: None }
		});
		let mut found = None;
		while let Ok(link) = looks.rx.try_recv() {
			looks.busy = false;
			found = Some(link.map_or(Linked::Offline, Linked::Up));
		}
		let now = web_time::Instant::now();
		if !looks.busy && looks.asked.is_none_or(|at| now.duration_since(at) >= LOOK) {
			looks.busy = true;
			looks.asked = Some(now);
			let tx = looks.tx.clone();
			let wake = cx.app.widgets.feeds.wake().clone();
			stencil_thread::pool(stencil_thread::Qos::Utility).spawn(move || {
				if tx.send(look()).is_ok() {
					wake.wake();
				}
			});
		}
		found
	}

	/// No link lookups here: nothing to show.
	#[cfg(not(desktop))]
	#[expect(clippy::missing_const_for_fn, reason = "the desktop lookup's signature")]
	fn poll(&mut self, cx: &Cx<'_>) -> Option<Linked> {
		let _ = (self, cx);
		None
	}

	/// Shows the speeds, graph and table.
	fn paint_traffic(&self, ui: &mut Ui<Tern>, p: &Parts) {
		let t = &self.traffic;
		let none = t.series.is_empty();
		for ((num, unit), speed) in [(p.rx, t.now.rx), (p.tx, t.now.tx)] {
			let (n, u) = if none {
				(String::from("—"), "")
			} else {
				figure(speed)
			};
			ui.set_text(num, &n);
			ui.set_text(unit, u);
		}
		let top = scale(t.peak.rx.max(t.peak.tx));
		ui.set_text(p.scale, if none { "" } else { &top.1 });
		let DSize { w, h } = GRAPH;
		let mid = h / 2.0;
		for (half, sign, of) in
			[(p.g_rx, -1.0_f64, (|p: &Pair| p.rx) as fn(&Pair) -> u64), (p.g_tx, 1.0, |p: &Pair| p.tx)]
		{
			let n = t.series.len().min(SPAN);
			let pts: Vec<Option<DVec2>> = t.series[t.series.len() - n..]
				.iter()
				.enumerate()
				.map(|(i, s)| {
					let x = stencil_kit::meter::at(SPAN - n + i, SPAN);
					#[expect(clippy::cast_precision_loss, reason = "a graph's share")]
					let share = (of(s) as f64 / top.0 as f64).min(1.0);
					let y = sign.mul_add(share * (mid - 3.0), mid);
					Some(DVec2::new(x, 1.0 - y / h))
				})
				.collect();
			let (line, area) = stencil_kit::meter::paths(&pts, w, h, mid);
			ui.set_attr(half.0, "d", area);
			ui.set_attr(half.1, "d", line);
			match pts.last().copied().flatten() {
				Some(p) => {
					ui.set_attr(half.2, "cx", format!("{:.1}", p.x * w));
					ui.set_attr(half.2, "cy", format!("{:.1}", (1.0 - p.y) * h));
					ui.remove_attr(half.2, "hidden");
				},
				None => ui.set_attr(half.2, "hidden", ""),
			}
		}
		let speed = |n: u64| if none { String::from("—") } else { rate(n) };
		let size = |n: u64| {
			if none {
				String::from("—")
			} else {
				units::size(n)
			}
		};
		let rows = [
			(speed(t.peak.rx), speed(t.peak.tx)),
			(speed(t.avg.rx), speed(t.avg.tx)),
			(size(t.moved.rx), size(t.moved.tx)),
		];
		for ((a, b), (x, y)) in p.cells.iter().zip(rows) {
			ui.set_text(*a, &x);
			ui.set_text(*b, &y);
		}
		ui.set_text(
			p.window,
			&tr!("widgets.cards_network.last", value = stencil_i18n::Arg::display(&(span(t.span))),),
		);
		let every = EVERY.as_secs();
		ui.set_text(
			p.note,
			&if none {
				tr!("widgets.cards_network.waiting_for_the_first_reading").into_owned()
			} else {
				tr!(
					"widgets.cards_network.measured_every_s",
					every = stencil_i18n::Arg::display(&every)
				)
			},
		);
	}

	/// Shows the link: the header's name, the since-boot row and the
	/// link's section (rebuilt: a few rows).
	fn paint_link(&self, ui: &mut Ui<Tern>, p: &Parts) {
		if let Some(manage) = p.manage {
			ui.set_attr(manage, "hidden", self.remote.is_some());
		}
		let (kind, word, iface) = match &self.linked {
			_ if self.remote.is_some() => {
				(Kind::Other, self.remote.clone().unwrap_or_default(), String::new())
			},
			Linked::Unknown => (Kind::Other, String::new(), String::new()),
			Linked::Offline => {
				(Kind::Other, String::from(tr!("widgets.cards_network.offline")), String::new())
			},
			Linked::Up(link) => (link.kind, link.name().into_owned(), link.interface.clone()),
		};
		ui.clear_children(p.ico);
		glyph_into(ui, p.ico, &Glyph::Icon(kind.icon()));
		ui.set_text(p.kind, &word);
		ui.set_text(p.iface, &iface);
		ui.toggle_class(p.iface, "none", iface.is_empty());
		let boot = match &self.linked {
			Linked::Up(Link { boot: Some(b), .. }) => (units::size(b.rx), units::size(b.tx)),
			_ => (String::from("—"), String::from("—")),
		};
		let (a, b) = p.cells[3];
		ui.set_text(a, &boot.0);
		ui.set_text(b, &boot.1);

		ui.clear_children(p.conn);
		let link = match &self.linked {
			Linked::Unknown => {
				ui.set_attr(p.conn, "hidden", "");
				return;
			},
			Linked::Offline => {
				ui.remove_attr(p.conn, "hidden");
				ui!(ui, p.conn =>
					<div class="wgc-row wgc-network-off">
						<span class="wgc-k">{tr!("widgets.cards_network.not_connected")}</span>
						<span class="wgc-network-hint">{tr!("widgets.cards_network.no_route_to_the_internet")}</span>
					</div>
				);
				return;
			},
			Linked::Up(link) => link,
		};
		ui.remove_attr(p.conn, "hidden");
		ui!(ui, p.conn => <div class="wgc-sh"><span>{tr!("widgets.cards_network.connection")}</span></div>);
		if let Some(ip) = link.address() {
			let k = if link.ipv4.is_some() {
				tr!("widgets.cards_network.ip_address")
			} else {
				tr!("widgets.cards_network.ipv6_address")
			};
			let r = ui!(ui, p.conn =>
				<div class="wgc-row">
					<span class="wgc-k">{k}</span>
					<span class="wgc-v wgc-network-ip">{ip.to_string()}</span>
					<button ref=copy class="wgc-act wgc-network-copy" aria-label={tr!("widgets.cards_network.copy_ip_address")} title={tr!("widgets.cards_network.copy_ip_address")}>
						<i:copy class="wgc-ic-copy"/><i:check class="wgc-ic-done"/>
					</button>
				</div>
			);
			let copy = r.copy;
			let text = ip.to_string();
			ui.on(copy, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				app.ui.copy(text.clone());
				app.ui.add_class(copy, "done");
				app.ui
					.set_attr(copy, "title", tr!("widgets.cards_network.copied"));
			});
			ui.on(copy, EventKind::PointerLeave, move |app: &mut Tern, _: &mut Event| {
				app.ui.remove_class(copy, "done");
				app.ui
					.set_attr(copy, "title", tr!("widgets.cards_network.copy_ip_address"));
			});
		}
		if let Some(router) = link.router {
			ui!(ui, p.conn =>
				<div class="wgc-row">
					<span class="wgc-k">{tr!("widgets.cards_network.router")}</span>
					<span class="wgc-v">{router.to_string()}</span>
				</div>
			);
		}
		for (iface, ip) in &link.others {
			ui!(ui, p.conn =>
				<div class="wgc-row">
					<span class="wgc-k">{tr!("widgets.cards_network.also_on")}<span class="wgc-network-also">{iface.clone()}</span></span>
					<span class="wgc-v">{ip.to_string()}</span>
				</div>
			);
		}
	}
}

/// Mounts the card's skeleton into `body`.
fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Parts {
	let DSize { w, h } = GRAPH;
	let mid = format!("{:.1}", h / 2.0);
	let viewbox = format!("0 0 {w} {h}");
	let head = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<span class="wgc-title">{tr!("widgets.cards_network.network")}</span>
			<span class="wgc-network-link">
				<span ref=kind class="wgc-network-kind"/>
				<span ref=iface class="wgc-network-if none"/>
			</span>
		</div>
	);
	let hero = ui!(ui, body =>
		<div class="wgc-network-heroes">
			<div class="wgc-network-hero" data-dir="rx">
				<span class="wgc-network-cap"><i:arrow-down/>{tr!("widgets.cards_network.download")}</span>
				<span class="wgc-network-fig"><span ref=rxn class="wgc-num"/><span ref=rxu class="wgc-unit"/></span>
			</div>
			<div class="wgc-network-hero" data-dir="tx">
				<span class="wgc-network-cap"><i:arrow-up/>{tr!("widgets.cards_network.upload")}</span>
				<span class="wgc-network-fig"><span ref=txn class="wgc-num"/><span ref=txu class="wgc-unit"/></span>
			</div>
		</div>
	);
	let graph = ui!(ui, body =>
		<div class="wgc-network-graph">
			<svg class="wgc-network-svg" viewBox={viewbox} aria-hidden="true">
				<line class="wgc-network-axis" x1="0" y1={mid.clone()} x2={format!("{w}")} y2={mid} stroke="currentColor" stroke-width="1"/>
				<g class="wgc-network-rx">
					<path ref=rxa fill="currentColor" fill-opacity="0.18" stroke="none"/>
					<path ref=rxl fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>
					<circle ref=rxd r="2" fill="currentColor" hidden=""/>
				</g>
				<g class="wgc-network-tx">
					<path ref=txa fill="currentColor" fill-opacity="0.14" stroke="none"/>
					<path ref=txl fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>
					<circle ref=txd r="2" fill="currentColor" hidden=""/>
				</g>
			</svg>
			<span ref=scale class="wgc-network-scale"/>
		</div>
	);
	let table = ui!(ui, body =>
		<div class="wgc-sec wgc-network-table">
			<div class="wgc-sh">
				<span>{tr!("widgets.cards_network.traffic")}</span>
				<span class="wgc-network-cols"><span>{tr!("widgets.cards_network.down")}</span><span>{tr!("widgets.cards_network.up")}</span></span>
			</div>
			<div class="wgc-row">
				<span class="wgc-k">{tr!("widgets.cards_network.peak")}</span>
				<span ref=pa class="wgc-v wgc-network-c"/><span ref=pb class="wgc-v wgc-network-c"/>
			</div>
			<div class="wgc-row">
				<span class="wgc-k">{tr!("widgets.cards_network.average")}</span>
				<span ref=aa class="wgc-v wgc-network-c"/><span ref=ab class="wgc-v wgc-network-c"/>
			</div>
			<div class="wgc-row">
				<span ref=window class="wgc-k"/>
				<span ref=ma class="wgc-v wgc-network-c"/><span ref=mb class="wgc-v wgc-network-c"/>
			</div>
			<div class="wgc-row">
				<span class="wgc-k">{tr!("widgets.cards_network.since_boot")}</span>
				<span ref=ba class="wgc-v wgc-network-c"/><span ref=bb class="wgc-v wgc-network-c"/>
			</div>
		</div>
	);
	let conn = ui!(ui, body => <div class="wgc-sec wgc-network-conn" hidden=""/>).root;
	let foot = ui!(ui, body =>
		<div class="wgc-foot">
			<span ref=note class="wgc-hint"/>
		</div>
	);
	let manage = settings(ui, foot.root);
	Parts {
		ico: head.ico,
		kind: head.kind,
		iface: head.iface,
		rx: (hero.rxn, hero.rxu),
		tx: (hero.txn, hero.txu),
		g_rx: (graph.rxa, graph.rxl, graph.rxd),
		g_tx: (graph.txa, graph.txl, graph.txd),
		scale: graph.scale,
		cells: [
			(table.pa, table.pb),
			(table.aa, table.ab),
			(table.ma, table.mb),
			(table.ba, table.bb),
		],
		window: table.window,
		conn,
		note: foot.note,
		manage,
	}
}

/// The foot's button opening System Settings › Network.
#[cfg(target_os = "macos")]
#[expect(clippy::unnecessary_wraps, reason = "other platforms have no settings pane")]
fn settings(ui: &mut Ui<Tern>, foot: NodeId) -> Option<NodeId> {
	let b = ui!(ui, foot =>
		<button class="wgc-btn" title={tr!("widgets.cards_network.open_system_settings_network")}><i:gear/>{tr!("widgets.cards_network.network_settings")}</button>
	)
	.root;
	ui.on(b, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		app.system
			.open_url("x-apple.systempreferences:com.apple.Network-Settings.extension");
	});
	Some(b)
}

/// No settings pane to open here.
#[cfg(not(target_os = "macos"))]
const fn settings(_: &mut Ui<Tern>, _: NodeId) -> Option<NodeId> {
	None
}

/// A speed as a figure and its unit: `1.2` `MB/s` (idle: `0` `B/s`).
fn figure(speed: u64) -> (String, &'static str) {
	let text = units::size(speed);
	let (n, unit) = text.split_once(' ').unwrap_or((&text, "B"));
	let unit = match unit {
		"KB" => "KB/s",
		"MB" => "MB/s",
		"GB" => "GB/s",
		"TB" => "TB/s",
		_ => "B/s",
	};
	(n.to_owned(), unit)
}

/// A speed as text: `1.2 MB/s` (idle: `0 B/s`).
fn rate(speed: u64) -> String {
	let (n, unit) = figure(speed);
	format!("{n} {unit}")
}

/// The graph's scale for a window peaking at `peak` bytes/s: a round
/// binary amount at or above it (and [`FLOOR`]), and its name (`1.5 MB/s`).
fn scale(peak: u64) -> (u64, String) {
	let peak = peak.max(FLOOR);
	let mut unit = 1u64;
	while peak / unit >= 1024 {
		unit <<= 10;
	}
	#[expect(clippy::cast_precision_loss, reason = "a graph's scale")]
	let nice = stencil_kit::meter::nice(peak as f64 / unit as f64);
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a positive scale")]
	let top = (nice * unit as f64).ceil() as u64;
	(top, rate(top))
}

/// A window's length: `80 s`, `2 min`, `1 min 20 s`.
fn span(secs: u64) -> String {
	match (secs / 60, secs % 60) {
		(0, s) => tr!("widgets.cards_network.s", s = stencil_i18n::Arg::display(&s)),
		(m, 0) => tr!("widgets.cards_network.min", m = stencil_i18n::Arg::display(&m)),
		(m, s) => tr!(
			"widgets.cards_network.min_s",
			m = stencil_i18n::Arg::display(&m),
			s = stencil_i18n::Arg::display(&s),
		),
	}
}

/// The link scenarios show (`widgets fixture`).
fn fixture() -> Link {
	const GB: u64 = 1 << 30;
	Link {
		interface: String::from("en0"),
		kind:      Kind::WiFi,
		label:     Some(String::from("Wi-Fi")),
		router:    Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))),
		ipv4:      Some(Ipv4Addr::new(192, 168, 1, 42)),
		ipv6:      None,
		boot:      Some(Pair { rx: 18 * GB + 420 * (GB >> 10), tx: 2 * GB + 130 * (GB >> 10) }),
		others:    vec![(String::from("utun4"), IpAddr::V4(Ipv4Addr::new(100, 101, 7, 12)))],
	}
}

/// Prefixes of interfaces that only carry this machine's own guests
/// (containers, virtual machines) or Apple's peer links: never "also on".
#[cfg(desktop)]
const LOCAL: [&str; 11] =
	["bridge", "docker", "br-", "veth", "virbr", "vmnet", "lxc", "cni", "awdl", "llw", "anpi"];

/// Looks the link up: the system's primary interface (else, where the
/// system names none, the busiest one with a routable IPv4 address), its
/// addresses and counters, and the other interfaces with an address of
/// their own; `None` offline. Off the UI thread: it lists every interface.
#[cfg(desktop)]
fn look() -> Option<Link> {
	use stencil_os::net::{self, LinkKind};
	let addresses = net::addresses().unwrap_or_default();
	let networks = sysinfo::Networks::new_with_refreshed_list().ok();
	let routable = |ip: &IpAddr| match ip {
		IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified(),
		IpAddr::V6(_) => false,
	};
	let counters = |name: &str| {
		networks
			.as_ref()?
			.iter()
			.find(|(n, _)| n.to_str() == Some(name))
			.map(|(_, d)| Pair { rx: d.total_received(), tx: d.total_transmitted() })
	};
	let (interface, kind, label, router) = if let Some(p) = net::primary() {
		let kind = match p.kind {
			LinkKind::WiFi => Kind::WiFi,
			LinkKind::Ethernet => Kind::Ethernet,
			LinkKind::Cellular => Kind::Cellular,
			LinkKind::Vpn => Kind::Vpn,
			LinkKind::Other => Kind::Other,
		};
		(p.interface, kind, p.label, p.router)
	} else {
		let busiest = addresses
			.iter()
			.filter(|a| a.up && routable(&a.ip))
			.max_by_key(|a| counters(&a.interface).map_or(0, |c| c.rx.saturating_add(c.tx)))?;
		(busiest.interface.clone(), Kind::Other, None, None)
	};
	let mine = || {
		addresses
			.iter()
			.filter(|a| a.interface == interface)
			.map(|a| a.ip)
	};
	let ipv4 = mine().find_map(|ip| match ip {
		IpAddr::V4(v4) if routable(&ip) => Some(v4),
		_ => None,
	});
	let ipv6 = mine().find_map(|ip| match ip {
		IpAddr::V6(v6) if v6.segments()[0] & 0xe000 == 0x2000 => Some(v6),
		_ => None,
	});
	let mut others: Vec<(String, IpAddr)> = Vec::new();
	for a in &addresses {
		if a.up
			&& routable(&a.ip)
			&& a.interface != interface
			&& !LOCAL.iter().any(|p| a.interface.starts_with(p))
			&& !others.iter().any(|(n, _)| *n == a.interface)
			&& others.len() < 3
		{
			others.push((a.interface.clone(), a.ip));
		}
	}
	Some(Link { boot: counters(&interface), interface, kind, label, router, ipv4, ipv6, others })
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn scale_rounds_up_in_binary_units() {
		assert_eq!(scale(0).1, "80 KB/s", "idle reads the floor, rounded");
		assert_eq!(scale(1_300 << 10).1, "1.5 MB/s");
		assert_eq!(scale(700 << 10).1, "800 KB/s");
		assert!(scale(5 << 20).0 >= 5 << 20, "the scale holds the peak");
	}

	#[test]
	fn figures_split_number_and_unit() {
		assert_eq!(figure(0), (String::from("0"), "B/s"));
		assert_eq!(figure(1_258_291), (String::from("1.2"), "MB/s"));
		assert_eq!(span(80), "1 min 20 s");
		assert_eq!(span(40), "40 s");
	}
}
