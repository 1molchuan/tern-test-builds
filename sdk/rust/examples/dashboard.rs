//! A `screen` dashboard in the UI face (`font: sans`) with no CSS of its own:
//! a panel head with segmented tabs and a Refresh button, a stats well, a
//! selectable table of deploys (status dots, badges, sparklines, meters and
//! an Approve button on rows awaiting one, `primary` only on the selected
//! row), a detail card for the selected row, an action bar whose `danger`
//! Cancel opens a confirm strip. It updates on a timer. Keys: ↑/↓ or j/k
//! move, Enter opens, a approves, r refreshes; in the confirm strip Enter
//! confirms and Esc backs out; otherwise Esc or q quits.
//! Outside Tern it prints the dashboard as plain text.

use std::time::{Duration, Instant};

use tern_sdk::{
	Font, Input, Options, Session, SurfaceOptions, nodes,
	ui::{
		self, BadgeSpec, ButtonCell, Column, MeterCell, SparkCell, StatItem, TableRow, TextAlign,
		TextCell, Tone, View,
	},
};

/// How often the numbers move.
const TICK: Duration = Duration::from_secs(1);

/// A deploy's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
	/// Rolling out.
	Running,
	/// Built, waiting for someone to approve it.
	Waiting,
	/// Failed its checks.
	Failed,
	/// Live everywhere.
	Done,
}

impl State {
	/// The label and the tone of its dot and badge.
	const fn look(self) -> (&'static str, Tone) {
		match self {
			Self::Running => ("Rolling out", Tone::Accent),
			Self::Waiting => ("Needs approval", Tone::Pending),
			Self::Failed => ("Failed", Tone::Error),
			Self::Done => ("Live", Tone::Success),
		}
	}
}

/// One deploy.
#[derive(Clone, Debug)]
struct Deploy {
	/// Row id.
	id:      &'static str,
	/// The service.
	service: &'static str,
	/// The commit.
	commit:  &'static str,
	/// The region.
	region:  &'static str,
	/// Where it is.
	state:   State,
	/// Rollout progress, 0–1.
	done:    f64,
	/// Requests per second, oldest first.
	rps:     Vec<f64>,
}

/// What the view's handlers report.
#[derive(Clone, Debug)]
enum Msg {
	/// A tab was picked.
	Tab(String),
	/// Refresh was clicked.
	Refresh,
	/// A row was selected.
	Select(String),
	/// A row was opened (double click).
	Open(String),
	/// A row's Approve button, or the action bar's.
	Approve(String),
	/// Retry from a row menu or the action bar.
	Retry(String),
	/// Asks to cancel a deploy (shows the confirm strip).
	AskCancel(String),
	/// The confirm strip's destructive button.
	Cancel,
	/// The confirm strip's Keep button.
	Keep,
}

/// The dashboard's state.
struct Dash {
	/// All deploys.
	deploys:    Vec<Deploy>,
	/// The tab: `all` or `attention`.
	tab:        String,
	/// The selected row.
	selected:   Option<&'static str>,
	/// The deploy the confirm strip asks about.
	confirming: Option<&'static str>,
	/// A note about the last thing that happened.
	note:       String,
	/// Ticks so far (drives the fake traffic).
	ticks:      u32,
}

impl Dash {
	/// Sample deploys.
	fn new() -> Self {
		let deploy = |id: &'static str, service, commit, region, state, done, seed: u32| Deploy {
			id,
			service,
			commit,
			region,
			state,
			done,
			rps: (0..12u32)
				.map(|i| 40.0 + f64::from((i * 7 + seed) % 23))
				.collect(),
		};
		Self {
			deploys:    vec![
				deploy("api", "api-gateway", "4f2c9e1", "us-east-1", State::Running, 0.42, 3),
				deploy("auth", "auth", "b71d03a", "eu-west-1", State::Waiting, 0.0, 8),
				deploy("search", "search-indexer", "09ae5f7", "us-west-2", State::Failed, 0.63, 13),
				deploy("web", "web", "e3c1a44", "us-east-1", State::Done, 1.0, 5),
				deploy("billing", "billing", "5d8e2b0", "ap-south-1", State::Waiting, 0.0, 11),
			],
			tab:        "all".into(),
			selected:   Some("api"),
			confirming: None,
			note:       String::new(),
			ticks:      0,
		}
	}

	/// The rows the tab shows.
	fn visible(&self) -> Vec<&Deploy> {
		self
			.deploys
			.iter()
			.filter(|d| self.tab == "all" || matches!(d.state, State::Waiting | State::Failed))
			.collect()
	}

	/// The deploy with id `id`.
	fn find(&mut self, id: &str) -> Option<&mut Deploy> {
		self.deploys.iter_mut().find(|d| d.id == id)
	}

	/// Moves the selection by `by` rows among the visible ones.
	fn step(&mut self, by: isize) {
		let ids: Vec<&'static str> = self.visible().iter().map(|d| d.id).collect();
		let Some(last) = ids.len().checked_sub(1) else {
			return;
		};
		let at = self
			.selected
			.and_then(|s| ids.iter().position(|id| *id == s))
			.map_or(0, |i| i.saturating_add_signed(by).min(last));
		self.selected = Some(ids[at]);
	}

	/// Advances the rollouts and the traffic one tick.
	fn tick(&mut self) {
		self.ticks += 1;
		let ticks = self.ticks;
		for (d, i) in self.deploys.iter_mut().zip(0u32..) {
			let swing = f64::from((ticks * 5 + i * 11) % 17);
			d.rps.remove(0);
			d.rps.push(38.0 + swing);
			if d.state == State::Running {
				d.done = (d.done + 0.04).min(1.0);
				if d.done >= 1.0 {
					d.state = State::Done;
				}
			}
		}
	}

	/// Applies a message from the view.
	fn update(&mut self, msg: Msg) {
		match msg {
			Msg::Tab(tab) => {
				self.tab = tab;
				if !self.visible().iter().any(|d| Some(d.id) == self.selected) {
					self.selected = None;
					self.step(0);
				}
			},
			Msg::Refresh => {
				self.tick();
				self.note = "Refreshed".into();
			},
			Msg::Select(id) => {
				self.selected = self.deploys.iter().find(|d| d.id == id).map(|d| d.id);
			},
			Msg::Open(id) => {
				self.selected = self.deploys.iter().find(|d| d.id == id).map(|d| d.id);
				self.note = format!("Opened {id}");
			},
			Msg::Approve(id) => {
				if let Some(d) = self.find(&id).filter(|d| d.state == State::Waiting) {
					d.state = State::Running;
					d.done = 0.02;
					self.note = format!("Approved {id}");
				}
			},
			Msg::Retry(id) => {
				if let Some(d) = self.find(&id).filter(|d| d.state == State::Failed) {
					d.state = State::Running;
					d.done = 0.0;
					self.note = format!("Retrying {id}");
				}
			},
			Msg::AskCancel(id) => {
				self.confirming = self.deploys.iter().find(|d| d.id == id).map(|d| d.id);
			},
			Msg::Cancel => {
				if let Some(id) = self.confirming.take() {
					self.deploys.retain(|d| d.id != id);
					self.note = format!("Cancelled {id}");
					if self.selected == Some(id) {
						self.selected = None;
						self.step(0);
					}
				}
			},
			Msg::Keep => self.confirming = None,
		}
	}

	/// The whole screen.
	fn view(&self) -> View<Msg> {
		let attention = self
			.deploys
			.iter()
			.filter(|d| matches!(d.state, State::Waiting | State::Failed))
			.count();
		let tabs = ui::tabs()
			.variant("segmented")
			.active(self.tab.clone())
			.tab("all", "All")
			.tab("attention", format!("Needs you · {attention}"))
			.on_select(|id| Msg::Tab(id.to_owned()));
		let refresh = ui::button("Refresh")
			.icon("repeat")
			.keys(["r"])
			.on_click(Msg::Refresh);
		let head = ui::card()
			.key("head")
			.icon("rocket")
			.head("Deploys")
			.meta(format!("{} services · production", self.deploys.len()))
			.end(
				ui::row()
					.gap("sm")
					.align("center")
					.children(nodes![tabs, refresh]),
			)
			.child(self.stats().key("stats"));
		let mut main = nodes![head, self.table().key("deploys")];
		if let Some(id) = self.confirming {
			main.push(confirm(id).into());
		}
		if let Some(d) = self
			.selected
			.and_then(|s| self.deploys.iter().find(|d| d.id == s))
		{
			main.push(detail(d).into());
		}
		let note = if self.note.is_empty() {
			"Up to date".to_owned()
		} else {
			self.note.clone()
		};
		main.push(ui::text(ui::span(note).style("muted")).key("note").into());
		View::new().main(ui::col().gap("md").children(main))
	}

	/// The stats well.
	fn stats(&self) -> ui::Stats<Msg> {
		let count = |state| {
			self
				.deploys
				.iter()
				.filter(|d| d.state == state)
				.count()
				.to_string()
		};
		let rps: f64 = self.deploys.iter().filter_map(|d| d.rps.last()).sum();
		ui::stats([
			StatItem::new("Rolling out", count(State::Running)),
			StatItem::new("Needs approval", count(State::Waiting)).tone(Tone::Pending),
			StatItem::new("Failed", count(State::Failed)).tone(Tone::Error),
			StatItem::new("Traffic", format!("{rps:.0}")).sub("req/s"),
		])
	}

	/// The deploys table.
	fn table(&self) -> ui::Table<Msg> {
		let mut table = ui::table()
			.selectable(true)
			.empty("Nothing needs you right now")
			.col(Column::new("service", "Service").grow(2.0))
			.col(Column::new("state", "State"))
			.col(Column::new("commit", "Commit").mono(true).priority(1.0))
			.col(Column::new("traffic", "Traffic").grow(1.0).priority(2.0))
			.col(Column::new("rollout", "Rollout").grow(1.0))
			.col(Column::new("action", "").align(TextAlign::End))
			.on_select(|id| Msg::Select(id.to_owned()))
			.on_activate(|id| Msg::Open(id.to_owned()))
			.on_action_with("approve", |a| Msg::Approve(a.item.clone().unwrap_or_default()))
			.on_action_with("retry", |a| Msg::Retry(a.item.clone().unwrap_or_default()))
			.on_action_with("cancel", |a| Msg::AskCancel(a.item.clone().unwrap_or_default()));
		if let Some(id) = self.selected {
			table = table.selected(id);
		}
		for d in self.visible() {
			let (label, tone) = d.state.look();
			let mut row = TableRow::new(d.id)
				.cell("service", TextCell::new(d.service).dot(tone.clone()))
				.cell("state", BadgeSpec::new(label).tone(tone))
				.cell("commit", d.commit)
				.cell("traffic", SparkCell::new(d.rps.clone()))
				.cell("rollout", MeterCell {
					value: Some(d.done),
					title: Some(format!("{:.0}%", d.done * 100.0)),
					..MeterCell::default()
				})
				.menu("cancel");
			match d.state {
				State::Waiting => {
					// One primary per view: only the selected row's button.
					let mut approve = ButtonCell::new("Approve", "approve");
					if self.selected == Some(d.id) {
						approve = approve.variant("primary").keys(["a"]);
					}
					row = row.cell("action", approve);
				},
				State::Failed => row = row.menu("retry"),
				State::Running | State::Done => {},
			}
			table = table.row(row);
		}
		table
	}
}

/// The selected deploy's detail card and its action bar.
fn detail(d: &Deploy) -> ui::Card<Msg> {
	let (label, _) = d.state.look();
	let mut bar = ui::row().key("bar").gap("sm");
	match d.state {
		State::Waiting => {
			bar = bar.child(
				ui::button("Approve")
					.key("approve")
					.icon("check")
					.on_click(Msg::Approve(d.id.into())),
			);
		},
		State::Failed => {
			bar = bar.child(
				ui::button("Retry")
					.key("retry")
					.icon("redo")
					.on_click(Msg::Retry(d.id.into())),
			);
		},
		State::Running | State::Done => {},
	}
	let mut cancel = ui::button("Cancel deploy")
		.key("cancel")
		.variant("danger")
		.on_click(Msg::AskCancel(d.id.into()));
	if d.state == State::Done {
		cancel = cancel.disabled("Already live");
	}
	bar = bar.child(cancel);
	ui::card()
		.key("detail")
		.icon("server")
		.head(d.service)
		.meta(d.region)
		.child(
			ui::kv()
				.key("kv")
				.item("State", ui::span(label).style("strong"))
				.item("Commit", ui::span(d.commit).style("mono"))
				.item("Region", d.region)
				.item("Rollout", format!("{:.0}%", d.done * 100.0)),
		)
		.child(bar)
}

/// The confirm strip before cancelling `id`: destructive, so `error` with a
/// `danger` confirm; its buttons sit in the head's end.
fn confirm(id: &str) -> ui::Card<Msg> {
	let buttons = ui::row()
		.gap("sm")
		.child(
			ui::button("Keep")
				.key("keep")
				.variant("quiet")
				.keys(["esc"])
				.on_click(Msg::Keep),
		)
		.child(
			ui::button("Cancel deploy")
				.key("go")
				.variant("danger")
				.keys(["enter"])
				.on_click(Msg::Cancel),
		);
	ui::card()
		.key("confirm")
		.tone(Tone::Error)
		.head(format!("Cancel the {id} deploy?"))
		.end(buttons)
		.child(ui::text("Its rollout stops where it is.").key("t"))
}

fn main() -> Result<(), tern_sdk::Error> {
	let mut dash = Dash::new();
	let Some(mut session) = Session::connect(Options::new().app("dashboard"))? else {
		print!("{}", dash.view().plain(100));
		return Ok(());
	};
	let sf = session.open(SurfaceOptions::screen().title("Deploys").font(Font::Sans))?;
	session.render(sf, dash.view())?;
	let mut next = Instant::now() + TICK;
	loop {
		let left = next.saturating_duration_since(Instant::now());
		match session.next(Some(left))? {
			None => {
				dash.tick();
				next = Instant::now() + TICK;
			},
			Some(Input::Msg(msg, _)) => dash.update(msg),
			Some(Input::Key(key)) => {
				if key.is("escape") && dash.confirming.is_some() {
					dash.update(Msg::Keep);
				} else if key.is("enter") && dash.confirming.is_some() {
					dash.update(Msg::Cancel);
				} else if key.is("escape") || key.is("q") || key.is("ctrl+c") {
					break;
				} else if key.is("up") || key.is("k") {
					dash.step(-1);
				} else if key.is("down") || key.is("j") {
					dash.step(1);
				} else if key.is("r") {
					dash.update(Msg::Refresh);
				} else if key.is("a") {
					if let Some(id) = dash.selected {
						dash.update(Msg::Approve(id.into()));
					}
				} else if key.is("enter") {
					if let Some(id) = dash.selected {
						dash.update(Msg::Open(id.into()));
					}
				} else {
					continue;
				}
			},
			Some(Input::Event(_) | Input::Clipboard(_)) => continue,
		}
		session.render(sf, dash.view())?;
	}
	session.close()?;
	Ok(())
}
