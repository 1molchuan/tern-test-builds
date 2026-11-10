//! [`Integration`]: the extension that pushes a document's
//! [`System`](crate::System) requests to its window's host (or records
//! them headless), hands the
//! system's events to the document and runs the `system` words.

#[cfg(not(target_arch = "wasm32"))]
use serde_json::{Value as Json, json};
#[cfg(not(target_arch = "wasm32"))]
use stencil_platform::DialogId;
use stencil_platform::{Event, Host};
use stencil_window::{Doc, Extension, Lent, Synced};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{
	Driver,
	grammar::{CommandSet, Token},
};

use crate::{HasSystem, SystemEvent, SystemService, system::system_event};
#[cfg(not(target_arch = "wasm32"))]
use crate::{
	commands::{COMMANDS, DialogAnswer, Word},
	system::no_system_json,
};

/// The system integration of documents that implement [`HasSystem`].
///
/// Documents must also list [`service`](crate::service) in `Doc::SERVICES`.
/// The app registers this extension with
/// `#[app(extensions = [..., stencil_system::Integration])]`.
///
/// See the [crate docs](crate). Documents without one are left alone.
#[derive(Debug, Default)]
pub struct Integration {
	/// The live `dialog` answer whose reply waits for the result to reach
	/// the document, and that reply.
	#[cfg(not(target_arch = "wasm32"))]
	awaiting: Option<DialogId>,
}

/// `doc`'s [`HasSystem`], when it lists one.
fn has_system<'a>(doc: &'a mut Lent<'_>) -> Option<&'a mut dyn HasSystem> {
	let cast = doc.service::<SystemService>()?.0;
	cast(doc.any())
}

/// Pushes `cx`'s document's requests (secure input following window focus
/// and a focused password field) to its host, or settles them headless
/// (clipboard writes fill the headless clipboard), keeps the driver's
/// title on the window title, and hands the document the failures and
/// results that came back, again until none come: whether any came
/// headless (another frame shows what the document did with them).
fn sync(cx: &mut Synced<'_>) -> bool {
	let mut delivered = false;
	loop {
		let ui = cx.doc.ui();
		let (focused, password) = (ui.window_focused(), ui.password_focused());
		let Some(doc) = has_system(&mut cx.doc) else {
			return false;
		};
		let system = doc.system();
		system.sync_secure_input(focused, password);
		match cx.host.as_deref_mut() {
			Some(host) => system.push(host),
			#[cfg(not(target_arch = "wasm32"))]
			None => {
				if let Some(data) = system.settle()
					&& let Some(clipboard) = cx.clipboard.as_deref_mut()
				{
					*clipboard = data;
				}
			},
			#[cfg(target_arch = "wasm32")]
			None => {},
		}
		if let Some(title) = system.title()
			&& *cx.title != title
		{
			title.clone_into(&mut *cx.title);
		}
		let events = system.take_events();
		if events.is_empty() {
			return delivered && cx.host.is_none();
		}
		// Results of registration calls, as a window's worker threads
		// deliver them; what the document asks in answer goes out next.
		for event in &events {
			if cx.host.is_none() {
				doc.system().observe(event);
			}
			doc.system_event(event);
		}
		delivered = true;
	}
}

/// Hands `event` to `doc`'s [`HasSystem::system_event`] through its
/// [`System`](crate::System) (in a window it refreshes the snapshots first;
/// headless they follow it): whether `doc` has one.
fn deliver(host: Option<&mut Host>, doc: &mut Lent<'_>, event: SystemEvent) -> bool {
	let Some(system) = has_system(doc) else {
		return false;
	};
	let event = if let Some(host) = host {
		system.system().received(host, event)
	} else {
		system.system().observe(&event);
		event
	};
	system.system_event(&event);
	true
}

impl<D: Doc> Extension<D> for Integration {
	fn attached(&mut self, host: &mut Host, mut doc: Lent<'_>) {
		if let Some(doc) = has_system(&mut doc) {
			doc.system().attach(host);
		}
	}

	fn synced(&mut self, cx: &mut Synced<'_>) -> bool {
		sync(cx)
	}

	fn host_event(
		&mut self,
		host: Option<&mut Host>,
		mut doc: Lent<'_>,
		event: Event,
	) -> Result<bool, Event> {
		let Some(system) = has_system(&mut doc) else {
			return Err(event);
		};
		// The user may have just granted a permission in System Settings.
		if event == Event::WindowFocus(true) {
			system.system().refresh();
			return Err(event);
		}
		// A dialog's answer runs its continuation; one the document did not
		// open goes back as the host sent it.
		if let Event::Dialog { id, result } = event {
			let Some(then) = system.system().received_dialog(id) else {
				return Err(Event::Dialog { id, result });
			};
			then.run(doc.any(), result);
			return Ok(true);
		}
		let event = system_event(event)?;
		Ok(deliver(host, &mut doc, event))
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn commands(&self) -> Option<CommandSet> {
		Some(COMMANDS)
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn command(
		&mut self,
		driver: &mut dyn Driver,
		_line: &str,
		words: &[Token],
	) -> Result<Option<Json>, String> {
		self.awaiting = None;
		let word = Word::parse(words)?;
		let live = driver.synced().host.is_some();
		if live {
			self.live(driver, word)
		} else {
			headless(driver, word)
		}
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn awaits(&self) -> bool {
		self.awaiting.is_some()
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn reply(&mut self, driver: &mut dyn Driver) -> Option<Result<Option<Json>, String>> {
		let id = self.awaiting?;
		let mut cx = driver.synced();
		let pending = has_system(&mut cx.doc).is_some_and(|doc| doc.system().dialog_pending(id));
		if pending {
			return None;
		}
		self.awaiting = None;
		Some(Ok(Some(json!({ "id": id.0 }))))
	}
}

/// The targeted document's [`System`](crate::System), or `missing` as the
/// error.
#[cfg(not(target_arch = "wasm32"))]
fn target<'a>(cx: &'a mut Synced<'_>, missing: &str) -> Result<&'a mut dyn HasSystem, String> {
	has_system(&mut cx.doc).ok_or_else(|| missing.to_owned())
}

/// Hands `event` to the targeted document, telling `driver` it changed.
#[cfg(not(target_arch = "wasm32"))]
fn deliver_target(driver: &mut dyn Driver, event: SystemEvent) {
	let mut cx = driver.synced();
	deliver(cx.host.as_deref_mut(), &mut cx.doc, event);
	driver.changed();
}

/// Runs `word` in a headless session, which answers what the system would.
#[cfg(not(target_arch = "wasm32"))]
fn headless(driver: &mut dyn Driver, word: Word) -> Result<Option<Json>, String> {
	match word {
		Word::Inspect => {
			// What the documents asked since their last frame first.
			let mut changed = false;
			driver.synced_all(&mut |mut cx| changed |= sync(&mut cx));
			if changed {
				driver.changed();
			}
			let mut cx = driver.synced();
			let json = has_system(&mut cx.doc).map_or_else(no_system_json, |doc| doc.system().json());
			return Ok(Some(json));
		},
		Word::HapticReply { id, result } => {
			let event = {
				let mut cx = driver.synced();
				target(&mut cx, "haptic-reply: no pending haptic")?
					.system()
					.answer_haptic(id, result)?
			};
			deliver_target(driver, event);
		},
		Word::Dialog { id, answer } => {
			let id = {
				let mut cx = driver.synced();
				let system = target(&mut cx, "dialog: no pending dialog")?.system();
				let (id, result) = system.answer(id, &answer)?;
				if let Some(then) = system.take_then(id) {
					then.run(cx.doc.any(), result);
				}
				id
			};
			driver.changed();
			return Ok(Some(json!({ "id": id.0 })));
		},
		Word::NotificationClick { id, action } => {
			let event = {
				let mut cx = driver.synced();
				let missing = format!("notification-click: no notification `{id}`");
				target(&mut cx, &missing)?
					.system()
					.clicked(&id, action.as_deref())?
			};
			deliver_target(driver, event);
		},
		Word::GlobalShortcut(accelerator) => {
			let registered = {
				let mut cx = driver.synced();
				has_system(&mut cx.doc).is_some_and(|doc| doc.system().registered(accelerator))
			};
			if !registered {
				return Err(format!("global-shortcut: `{accelerator}` is not registered"));
			}
			deliver_target(driver, SystemEvent::GlobalShortcut(accelerator));
		},
		Word::GlobalInput(input) => {
			let mut monitoring = false;
			driver.synced_all(&mut |mut cx| {
				if has_system(&mut cx.doc).is_some_and(|doc| doc.system().input_monitor()) {
					monitoring = true;
					deliver(None, &mut cx.doc, SystemEvent::GlobalInput(input));
				}
			});
			if !monitoring {
				return Err("global-input: no document has the input monitor on".to_owned());
			}
			driver.changed();
		},
		// Permissions are the process's: every document's answer changes.
		Word::Permission { permission, granted } => {
			driver.synced_all(&mut |mut cx| {
				if let Some(doc) = has_system(&mut cx.doc) {
					doc.system().answer_permission(permission, granted);
				}
			});
			driver.changed();
		},
		Word::OpenFiles(paths) => deliver_target(driver, SystemEvent::OpenFiles(paths)),
		Word::OpenUrl(url) => deliver_target(driver, SystemEvent::OpenUrl(url)),
		Word::SecondInstance(args) => {
			let cwd = std::env::current_dir().unwrap_or_default();
			for event in stencil_window::second_instance(args, cwd) {
				if let Ok(event) = system_event(event) {
					deliver_target(driver, event);
				}
			}
		},
		Word::ShareFinish(service) => {
			let sharing = {
				let mut cx = driver.synced();
				has_system(&mut cx.doc).is_some_and(|doc| doc.system().sharing())
			};
			if !sharing {
				return Err("share-finish: no share UI is shown".to_owned());
			}
			deliver_target(driver, SystemEvent::ShareFinished(service));
		},
		Word::Power(power) => {
			driver.synced_all(&mut |mut cx| {
				deliver(None, &mut cx.doc, SystemEvent::Power(power));
			});
			driver.changed();
		},
		Word::AppPhase(phase) => {
			driver.synced_all(&mut |mut cx| {
				deliver(None, &mut cx.doc, SystemEvent::AppPhase(phase));
			});
			driver.changed();
		},
		Word::PushToken(token) => {
			let asked = {
				let mut cx = driver.synced();
				has_system(&mut cx.doc).is_some_and(|doc| doc.system().push_asked())
			};
			if !asked {
				return Err("push-token: the document did not register for push".to_owned());
			}
			deliver_target(driver, SystemEvent::PushToken(token));
		},
		Word::LiveActivityToken { id, token } => {
			deliver_target(driver, SystemEvent::LiveActivityToken { id, token });
		},
		Word::LiveActivityAnswer { id, ask, answer } => {
			deliver_target(driver, SystemEvent::LiveActivityAnswer { id, ask, answer });
		},
	}
	Ok(None)
}

#[cfg(not(target_arch = "wasm32"))]
impl Integration {
	/// Runs `word` on a window, whose system answers itself: the words
	/// deliver the host events the system would send, and `dialog` answers
	/// a native dialog, replying once its result reached the document.
	fn live(&mut self, driver: &mut dyn Driver, word: Word) -> Result<Option<Json>, String> {
		match word {
			Word::Inspect => {
				let mut cx = driver.synced();
				let json =
					has_system(&mut cx.doc).map_or_else(no_system_json, |doc| doc.system().json());
				return Ok(Some(json));
			},
			Word::HapticReply { .. } => {
				return Err(
					"haptic-reply: simulated responses are headless only; live requests use the native \
					 backend"
						.to_owned(),
				);
			},
			Word::Dialog { id, answer } => {
				self.awaiting = Some(live_dialog(driver, id, &answer)?);
				return Ok(None);
			},
			Word::NotificationClick { id, action } => {
				{
					let mut cx = driver.synced();
					let missing = format!("notification-click: no notification `{id}`");
					target(&mut cx, &missing)?
						.system()
						.clicked(&id, action.as_deref())?;
				}
				deliver_target(driver, SystemEvent::NotificationClicked { id, action });
			},
			Word::GlobalShortcut(accelerator) => {
				let registered = {
					let mut cx = driver.synced();
					has_system(&mut cx.doc).is_some_and(|doc| doc.system().registered(accelerator))
				};
				if !registered {
					return Err(format!("global-shortcut: `{accelerator}` is not registered"));
				}
				deliver_target(driver, SystemEvent::GlobalShortcut(accelerator));
			},
			Word::GlobalInput(input) => {
				let monitoring = {
					let mut cx = driver.synced();
					has_system(&mut cx.doc).is_some_and(|doc| doc.system().input_monitor())
				};
				if !monitoring {
					return Err("global-input: the input monitor is off".to_owned());
				}
				deliver_target(driver, SystemEvent::GlobalInput(input));
			},
			Word::Permission { .. } => {
				return Err(
					"permission: a window reads the system's permissions: grant them in System \
					 Settings (headless `serve` and `shot` set them)"
						.to_owned(),
				);
			},
			Word::OpenFiles(paths) => deliver_target(driver, SystemEvent::OpenFiles(paths)),
			Word::OpenUrl(url) => deliver_target(driver, SystemEvent::OpenUrl(url)),
			Word::SecondInstance(args) => {
				let cwd = std::env::current_dir().unwrap_or_default();
				for event in stencil_window::second_instance(args, cwd) {
					if let Ok(event) = system_event(event) {
						deliver_target(driver, event);
					}
				}
			},
			Word::Power(power) => deliver_target(driver, SystemEvent::Power(power)),
			Word::AppPhase(phase) => deliver_target(driver, SystemEvent::AppPhase(phase)),
			Word::PushToken(token) => deliver_target(driver, SystemEvent::PushToken(token)),
			Word::LiveActivityToken { id, token } => {
				deliver_target(driver, SystemEvent::LiveActivityToken { id, token });
			},
			Word::LiveActivityAnswer { id, ask, answer } => {
				deliver_target(driver, SystemEvent::LiveActivityAnswer { id, ask, answer });
			},
			Word::ShareFinish(_) => {
				return Err(
					"share-finish: a window's share UI is native: finish it on screen (headless \
					 `serve` and `shot` answer it)"
						.to_owned(),
				);
			},
		}
		Ok(None)
	}
}

/// Answers the native dialog `id` (the newest showing one when `None`) of
/// the window's document with `answer`: its runtime id, whose result then
/// reaches the document.
#[cfg(not(target_arch = "wasm32"))]
fn live_dialog(
	driver: &mut dyn Driver,
	id: Option<u64>,
	answer: &DialogAnswer,
) -> Result<DialogId, String> {
	use stencil_platform::DialogResponse;

	let mut cx = driver.synced();
	let Some(host) = cx.host.as_deref_mut() else {
		return Err("dialog: no dialog is showing".to_owned());
	};
	let doc = has_system(&mut cx.doc).ok_or_else(|| "dialog: no dialog is showing".to_owned())?;
	let (id, shown) = doc.system().live_dialog(id, answer, |shown| {
		#[cfg(any(target_os = "macos", windows))]
		{
			host.dialog_showing(shown)
		}
		#[cfg(not(any(target_os = "macos", windows)))]
		{
			let _ = shown;
			true
		}
	})?;
	let response = match answer {
		DialogAnswer::Open(paths) => DialogResponse::Open(paths),
		DialogAnswer::Save(path) => DialogResponse::Save(path),
		DialogAnswer::Cancel => DialogResponse::Cancel,
		DialogAnswer::Button { index, checked } => {
			DialogResponse::Button { index: *index, checked: *checked }
		},
	};
	#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
	let answered = host.answer_dialog(shown, response);
	#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
	let answered = {
		let _ = (shown, response, &host);
		Err(stencil_platform::HostError::Unsupported)
	};
	match answered {
		Ok(()) => Ok(id),
		Err(stencil_platform::HostError::Unsupported) => {
			Err("dialog: answering native dialogs isn't supported on this platform yet".to_owned())
		},
		Err(error) => Err(format!("dialog: {error}")),
	}
}
