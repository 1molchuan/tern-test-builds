//! Updating a remote host's Tern from this machine over its link: the
//! Update button in Settings › Hosts, Update remote host… in the palette
//! ([`HostUpdate`]) and `tern remote update HOST` ([`main`]).
//!
//! The host's service says what it is at every login
//! ([`Service`](super::Service)): its version, its build target, and
//! whether it takes an update over the link (a user's own packaged
//! service does; the system service installs only as root). For one that
//! does, this machine asks the build service for the newest build of the
//! host's target with its own sign-in (the token never leaves it) and sends
//! the build, its checksum and its short-lived link over a login that
//! starts no session; the service downloads, checks and installs it
//! (`update::over_link`), reporting the download, and starts again as the
//! new build. Its windows reconnect at once, and its session daemon becomes
//! the new build in place, every program running on.

use std::{io, process::ExitCode, sync::Arc, thread};

use crossbeam_channel::Receiver;

use super::{
	HostSpec, SavedHost,
	client::{self, Options},
	hosts,
	proto::Build,
};
use crate::{
	account::{self, Access},
	update,
};

/// What a [`HostUpdate`] reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateEvent {
	/// The host is downloading `build` (`0.5.2 (abcdef0)`): bytes so far
	/// and its size.
	Downloading {
		/// The build.
		build:      String,
		/// Bytes downloaded.
		downloaded: u64,
		/// Its size.
		size:       u64,
	},
	/// The host installed the build and its service starts again as it.
	Installed(String),
	/// The host runs that build, the newest, already.
	Current(String),
	/// Why it failed.
	Failed(String),
}

/// An update of a host's service under way on a thread of its own,
/// reporting [`UpdateEvent`]s and waking whoever polls.
#[derive(Debug)]
pub struct HostUpdate {
	/// What the thread reports.
	events: Receiver<UpdateEvent>,
}

impl HostUpdate {
	/// Updates the service at `spec`, whose build target is `target`, to the
	/// newest build there, downloaded with a token from `access`. `wake` is
	/// called at every event.
	///
	/// # Errors
	/// The thread could not start.
	pub fn start(
		spec: HostSpec,
		target: String,
		access: Access,
		wake: Box<dyn Fn() + Send + Sync>,
	) -> io::Result<Self> {
		let (tx, events) = crossbeam_channel::unbounded();
		stencil_thread::Builder::new("tern-remote-update", stencil_thread::Qos::User).spawn(
			move || {
				let _span = tracing::debug_span!("remote_host_update", host = %spec.name()).entered();
				let mut emit = |event| {
					let _ = tx.send(event);
					wake();
				};
				let ended = run(&spec, &target, &access, &mut emit);
				emit(ended);
			},
		)?;
		Ok(Self { events })
	}

	/// The events reported since the last poll, in order.
	pub fn poll(&self) -> Vec<UpdateEvent> {
		let mut events = Vec::new();
		while let Ok(event) = self.events.try_recv() {
			events.push(event);
		}
		events
	}
}

/// Resolves the newest build of `target` and has the service at `spec`
/// install it, `emit`ting the download; how it ended.
fn run(
	spec: &HostSpec,
	target: &str,
	access: &Access,
	emit: &mut dyn FnMut(UpdateEvent),
) -> UpdateEvent {
	let offer = match update::newest(access, target) {
		Ok(offer) => offer,
		Err(why) => return UpdateEvent::Failed(why),
	};
	let label = offer.release.label();
	emit(UpdateEvent::Downloading {
		build:      label.clone(),
		downloaded: 0,
		size:       offer.size,
	});
	let build = Build::from(&offer);
	let mut progress = |downloaded, size| {
		emit(UpdateEvent::Downloading { build: label.clone(), downloaded, size });
	};
	let outcome = client::update_service(spec, &Options::default(), &build, &mut progress);
	match outcome {
		Ok(true) => {
			tracing::info!(build = %label, "remote host updated");
			UpdateEvent::Installed(label)
		},
		Ok(false) => UpdateEvent::Current(label),
		Err(why) => {
			tracing::warn!(error = %why, "remote host update failed");
			UpdateEvent::Failed(why)
		},
	}
}

/// The host `name` names: a saved host's name or address, else an address.
fn resolve(name: &str) -> Result<HostSpec, String> {
	hosts()
		.into_iter()
		.find(|SavedHost { spec, name: saved }| {
			saved.as_deref() == Some(name) || spec.to_string() == name
		})
		.map(|saved| saved.spec)
		.map_or_else(|| name.parse::<HostSpec>().map_err(|e| e.to_string()), Ok)
}

/// `tern remote update HOST`: brings remote host `HOST`'s service to the
/// newest build of its target over its link, with this machine's Stencil
/// sign-in; a service that takes no update over the link is told what to
/// run there.
pub(super) fn main(args: &[String]) -> ExitCode {
	let fail = |message: &str| {
		eprintln!("tern remote update: {message}");
		ExitCode::FAILURE
	};
	let [host] = args else {
		eprintln!("usage: tern remote update [HOST]");
		return ExitCode::from(2);
	};
	let spec = match resolve(host) {
		Ok(spec) => spec,
		Err(why) => {
			eprintln!("tern remote update: {why}");
			return ExitCode::from(2);
		},
	};
	let options = Options::default();
	let service = match client::service_of(&spec, &options) {
		Ok(service) => service,
		Err(why) => return fail(&why),
	};
	if !service.updates {
		let run = if service.system {
			"sudo tern remote update"
		} else {
			"tern remote update"
		};
		return fail(&format!(
			"{host} runs {}, which takes no update over the link: run {run} there",
			service.describe()
		));
	}
	let worker = match account::Worker::start(stencil_window::secrets(), Arc::new(|| {})) {
		Ok(worker) => worker,
		Err(error) => return fail(&format!("cannot reach your Stencil sign-in: {error}")),
	};
	let offer = match update::newest(&worker.access(), &service.target) {
		Ok(offer) => offer,
		Err(why) => return fail(&why),
	};
	let label = offer.release.label();
	if offer.release.commit == service.commit {
		println!("{host} runs Tern {label}, the newest build.");
		return ExitCode::SUCCESS;
	}
	#[expect(clippy::cast_precision_loss, reason = "a size in MB for people")]
	let mb = offer.size as f64 / 1e6;
	println!("{host} downloads Tern {label}, {mb:.1} MB, over {}…", service.describe());
	match client::update_service(&spec, &options, &Build::from(&offer), &mut |_, _| {}) {
		Ok(true) => {
			println!(
				"{host} installed Tern {label}; its service starts again as it, its windows reconnect \
				 and its sessions carry on."
			);
			ExitCode::SUCCESS
		},
		Ok(false) => {
			println!("{host} runs Tern {label}, the newest build.");
			ExitCode::SUCCESS
		},
		Err(why) => fail(&why),
	}
}
