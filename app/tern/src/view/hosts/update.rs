//! Updating a remote host from the window.
//!
//! Settings › Hosts shows Update on a connected host whose Tern is older than
//! this one, or on every host a development build could update
//! ([`Host::upgrade`](crate::session::hosts::Host::upgrade)), and so does the
//! palette's Update remote host… ([`super::Pick::Update`]).
//!
//! A service updates over its link ([`HostUpdate`]), signed in to Stencil or
//! not: the host downloads and installs the newest build of its target (a
//! user's own service the one this machine resolved, the system service the
//! one it fetches itself) and its service starts again as it.
//! The host's row says how the download goes, a toast how it ended, and
//! once the link reconnects to the new build the button goes. In a
//! distribution of one's own ([`crate::dist`]) a host running another's Tern
//! has Replace… instead, which asks first ([`start`]). A service
//! from before it updated over the link gets a tab on the host running
//! `tern remote update` (with `sudo`, which asks for the password, for the
//! system service).

use std::collections::HashMap;

use stencil_i18n::tr;
use stencil_kit::ToastLevel;
use stencil_window::system::{DialogResult, MessageBox, MessageKind};

use super::Tern;
use crate::{
	daemon::remote::{HostUpdate, UpdateEvent, Upgrade},
	session::hosts::{HostId, HostState},
};

/// What a host's update shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
	/// Under way: what the host is doing.
	Running(String),
	/// The host installed Tern `version`; its service is starting again as
	/// it (until its link says so, the host offers no update).
	Installed(String),
	/// Why it failed (Update tries again).
	Failed(String),
}

/// An update the window follows.
struct Run {
	/// The engine (`None`: staged by a scenario, or ended).
	engine: Option<HostUpdate>,
	/// What it shows.
	status: Status,
}

/// The updates the window follows, by host.
#[derive(Default)]
pub struct Updates(HashMap<HostId, Run>);

/// What host `id`'s update shows, if one is under way or ended in a way
/// still worth saying (an install, until the host's link says it runs it).
pub fn status(app: &Tern, id: HostId) -> Option<Status> {
	let status = &app.hosts.updates.0.get(&id)?.status;
	if let Status::Installed(version) = status {
		let host = app.session.host(id)?;
		host.service()?.awaits(version).then(|| status.clone())
	} else {
		Some(status.clone())
	}
}

/// How host `id` is updated now: it is connected, runs an older Tern (any
/// Tern, to a development build), and no update of it is under way or
/// waiting on its service to start again.
pub fn offered(app: &Tern, id: HostId) -> Option<Upgrade> {
	let host = app
		.session
		.host(id)
		.filter(|h| h.link.state == HostState::Connected)?;
	let upgrade = host.upgrade()?;
	match status(app, id) {
		Some(Status::Running(_) | Status::Installed(_)) => None,
		Some(Status::Failed(_)) | None => Some(upgrade),
	}
}

/// Whether some host is offered an update (the palette lists Update remote
/// host… then).
pub fn any(app: &Tern) -> bool {
	app.session
		.hosts()
		.iter()
		.any(|h| offered(app, h.id).is_some())
}

/// Updates host `id` unasked, as its own Update automatically setting says.
///
/// `auto_update` is each machine's own: a host without a window of its own
/// updates when a window reaches it, when it runs an older Tern whose
/// service updates over the link. Otherwise its Update button stays the
/// way (a service from before it updated over the link takes a tab there).
/// A development build, which can't tell an older Tern from a newer one,
/// updates no host unasked, and a distribution of one's own only the hosts
/// that run it already.
pub fn auto(app: &mut Tern, id: HostId) {
	let unasked = app
		.session
		.host(id)
		.and_then(crate::session::hosts::Host::service)
		.is_some_and(|service| service.updates_unasked(crate::release()));
	if crate::release().is_some() && unasked && offered(app, id).is_some() {
		tracing::info!(host = id, "remote host updates itself: updating it");
		begin(app, id);
	}
}

/// Updates host `id`, asking first when that replaces another's Tern there
/// with this distribution's.
pub fn start(app: &mut Tern, id: HostId) {
	let replaced = app
		.session
		.host(id)
		.filter(|_| offered(app, id).is_some())
		.and_then(|host| Some((host.name.clone(), host.service()?)))
		.filter(|(_, service)| service.replaced());
	let Some((name, service)) = replaced else {
		return begin(app, id);
	};
	let question = MessageBox {
		kind:     MessageKind::Question,
		title:    None,
		message:  tr!(
			"blocks.hosts.replace_tern_on",
			theirs = service.version.as_str(),
			name = name.as_str()
		),
		detail:   Some(tr!("blocks.hosts.replace_tern_on_detail").into_owned()),
		buttons:  vec![
			tr!("blocks.hosts.use_my_version").into_owned(),
			tr!("blocks.hosts.cancel").into_owned(),
		],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	};
	super::super::ask::message_box_then(app, question, move |app, result| {
		if matches!(result, DialogResult::Message { button: 0, .. }) {
			begin(app, id);
		}
	});
}

/// Updates host `id` the way its service takes it: over the link, else in
/// a tab there running `tern remote update`.
fn begin(app: &mut Tern, id: HostId) {
	let Some(host) = app.session.host(id) else {
		return;
	};
	let (Some(upgrade), Some(service), Some(spec)) =
		(offered(app, id), host.service(), app.session.host_spec(id))
	else {
		return;
	};
	if let Some(command) = upgrade.command() {
		tracing::info!(host = id, command, "remote host update opened in a tab there");
		super::super::prefs::close(app);
		app.session.open_on(id, command.to_owned());
		app.render();
		super::super::stage::focus_grid(app);
		return;
	}
	let wake = app.service_wake(crate::view::services::Capability::Hosts);
	let status = Status::Running(tr!("blocks.hosts.finding_the_newest_build").into_owned());
	let run = match HostUpdate::start(spec, service.target, wake) {
		Ok(engine) => Run { engine: Some(engine), status },
		Err(error) => {
			tracing::warn!(error = %error, "cannot start remote host update");
			Run { engine: None, status: Status::Failed(error.to_string()) }
		},
	};
	app.hosts.updates.0.insert(id, run);
	app.render();
}

/// Takes the running updates' news (called on wakes).
pub fn poll(app: &mut Tern) {
	let news: Vec<(HostId, Vec<UpdateEvent>)> = app
		.hosts
		.updates
		.0
		.iter()
		.filter_map(|(&id, run)| Some((id, run.engine.as_ref()?.poll())))
		.filter(|(_, events)| !events.is_empty())
		.collect();
	for (id, events) in news {
		apply(app, id, events);
	}
}

/// Applies host `id`'s update `events` in order: the download moves its
/// row on, the end says so in a toast too.
pub fn apply(app: &mut Tern, id: HostId, events: Vec<UpdateEvent>) {
	let name = app.session.host(id).map_or_default(|h| h.name.clone());
	for event in events {
		let status = match event {
			UpdateEvent::Downloading { build, downloaded, size } => {
				Some(Status::Running(downloading(&build, downloaded, size)))
			},
			UpdateEvent::Installed(build) => {
				stencil_kit::toast(
					&mut app.ui,
					&tr!(
						"blocks.hosts.updated_name_to_tern_build",
						name = stencil_i18n::Arg::display(&name),
						build = stencil_i18n::Arg::display(&build)
					),
					&tr!("blocks.hosts.its_service_starts_again_as_the_new_build_your"),
				);
				let version = build.split(' ').next().unwrap_or_default().to_owned();
				Some(Status::Installed(version))
			},
			UpdateEvent::Current(build) => {
				stencil_kit::toast(
					&mut app.ui,
					&tr!("blocks.hosts.name_is_up_to_date", name = stencil_i18n::Arg::display(&name)),
					&tr!(
						"blocks.hosts.it_runs_tern_build_the_newest_build",
						build = stencil_i18n::Arg::display(&build)
					),
				);
				None
			},
			UpdateEvent::Failed(why) => {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					&tr!("blocks.hosts.could_not_update_name", name = stencil_i18n::Arg::display(&name)),
					&why,
				);
				Some(Status::Failed(why))
			},
		};
		let ended = !matches!(status, Some(Status::Running(_)));
		match status {
			Some(status) => {
				let run = app
					.hosts
					.updates
					.0
					.entry(id)
					.or_insert(Run { engine: None, status: status.clone() });
				run.status = status;
				if ended {
					run.engine = None;
				}
			},
			None => {
				app.hosts.updates.0.remove(&id);
			},
		}
	}
	app.render();
}

/// The row's line while the host downloads `build`.
fn downloading(build: &str, downloaded: u64, size: u64) -> String {
	if downloaded == 0 || size == 0 {
		return tr!(
			"blocks.hosts.downloading_tern_build_there",
			build = stencil_i18n::Arg::display(&build)
		);
	}
	#[expect(clippy::cast_precision_loss, reason = "sizes in MB for people")]
	let (done, total) = (downloaded as f64 / 1e6, size as f64 / 1e6);
	tr!(
		"blocks.hosts.downloading_tern_build_there_done_of_total_mb",
		build = stencil_i18n::Arg::display(&build),
		done = format!("{done:.1}"),
		total = format!("{total:.1}")
	)
}

/// What the row says under the host's name for `status`.
pub fn describe(status: &Status) -> String {
	match status {
		Status::Running(note) => note.clone(),
		Status::Installed(version) => {
			tr!(
				"blocks.hosts.installed_tern_version_its_service_is_starting_again",
				version = stencil_i18n::Arg::display(&version)
			)
		},
		Status::Failed(why) => {
			tr!("blocks.hosts.update_failed_why", why = stencil_i18n::Arg::display(&why))
		},
	}
}
