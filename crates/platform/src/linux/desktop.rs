//! Desktop services beyond the compositor, through the freedesktop command
//! line tools every desktop ships: `xdg-open`, the file manager's D-Bus
//! interface and the settings portal (`gdbus`) and `notify-send`. Missing
//! tools report [`HostError::Failed`] with what is
//! missing; nothing here blocks the event loop on a tool that waits for the
//! user.

#[cfg(feature = "notifications")]
use std::{collections::HashMap, sync::LazyLock};
use std::{
	io::{BufRead, BufReader},
	path::Path,
	process::{Command, Stdio},
	rc::Rc,
	sync::Arc,
};

#[cfg(feature = "notifications")]
use parking_lot::Mutex;
use stencil_thread::{Builder, Qos};

#[cfg(feature = "notifications")]
use super::shared::Waker;
use super::shared::{DesktopSettings, Message, Shared};
#[cfg(feature = "notifications")]
use crate::{Event, Notification};
use crate::{HostError, app_identity};

/// The portal's object and interface for settings.
const PORTAL: [&str; 4] =
	["--dest", "org.freedesktop.portal.Desktop", "--object-path", "/org/freedesktop/portal/desktop"];

/// Server ids of this process's notifications by app id, for replacing
/// and removing them.
#[cfg(feature = "notifications")]
static NOTIFICATIONS: LazyLock<Mutex<HashMap<String, u32>>> = LazyLock::new(Mutex::default);

/// Starts `program` with `args` detached (reaped by a thread), without the
/// CPU renderer's software GL ([`crate::software_gl::scrub`]): what it opens
/// (a browser, a file manager) draws on the GPU.
fn spawn(program: &str, args: &[&str]) -> Result<(), HostError> {
	let mut child = crate::software_gl::scrub(&mut Command::new(program))
		.args(args)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.spawn()
		.map_err(|err| {
			tracing::warn!(program, error = %err, "cannot start a program");
			HostError::Failed(format!("{program}: {err}"))
		})?;
	let reaped = Builder::new("stencil-reap", Qos::Background).spawn(move || {
		let started = std::time::Instant::now();
		match child.wait() {
			Ok(status) => {
				tracing::debug!(
					status = %status,
					elapsed = ?started.elapsed(),
					"detached program finished"
				);
			},
			Err(err) => tracing::warn!(error = %err, "cannot wait for a detached program"),
		}
	});
	match reaped {
		Ok(_) => tracing::debug!(program, "detached program started"),
		Err(err) => tracing::warn!(program, error = %err, "cannot start the reaper thread"),
	}
	Ok(())
}

/// Runs `program` with `args` to completion; its standard output.
fn run(program: &str, args: &[&str]) -> Result<String, HostError> {
	let started = std::time::Instant::now();
	let output = Command::new(program)
		.args(args)
		.stdin(Stdio::null())
		.output()
		.map_err(|err| {
			tracing::warn!(program, error = %err, "cannot run a program");
			HostError::Failed(format!("{program}: {err}"))
		})?;
	tracing::debug!(
		program,
		status = %output.status,
		elapsed = ?started.elapsed(),
		"program finished"
	);
	if output.status.success() {
		Ok(String::from_utf8_lossy_owned(output.stdout))
	} else {
		let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
		Err(HostError::Failed(if message.is_empty() {
			format!("{program} failed ({})", output.status)
		} else {
			message
		}))
	}
}

/// Opens `url` with its scheme's handler (`xdg-open`); text without a
/// scheme is refused rather than run.
pub fn open_url(url: &str) -> Result<(), HostError> {
	let scheme = url.split_once(':').map(|(scheme, _)| scheme);
	if !scheme.is_some_and(|s| {
		!s.is_empty()
			&& s
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
	}) {
		return Err(HostError::Failed(format!("not a URL: {url}")));
	}
	spawn("xdg-open", &[url])
}

/// Opens `path` with its default app (`xdg-open`).
pub fn open_path(path: &Path) -> Result<(), HostError> {
	if !path.exists() {
		return Err(HostError::Failed(format!("{} does not exist", path.display())));
	}
	spawn("xdg-open", &[&path.to_string_lossy()])
}

/// Shows `path` selected in the file manager (`FileManager1.ShowItems`),
/// else opens its folder.
pub fn reveal_path(path: &Path) -> Result<(), HostError> {
	if !path.exists() {
		return Err(HostError::Failed(format!("{} does not exist", path.display())));
	}
	let items = format!("['file://{}']", path.to_string_lossy().replace('\'', "\\'"));
	let shown = run("gdbus", &[
		"call",
		"--session",
		"--dest",
		"org.freedesktop.FileManager1",
		"--object-path",
		"/org/freedesktop/FileManager1",
		"--method",
		"org.freedesktop.FileManager1.ShowItems",
		&items,
		"",
	]);
	match shown {
		Ok(_) => Ok(()),
		Err(err) => {
			tracing::debug!(error = %err, "cannot show the item, opening its folder");
			spawn("xdg-open", &[&path.parent().unwrap_or(path).to_string_lossy()])
		},
	}
}

/// Posts `notification` from window `window` through `notify-send`,
/// replacing this process's notification with the same id. A thread waits
/// for it to close; a click (on it or an action) comes back as
/// [`Event::NotificationClicked`].
#[cfg(feature = "notifications")]
pub fn notify(
	waker: &Arc<Waker>,
	window: u64,
	notification: &Notification,
) -> Result<(), HostError> {
	let app = app_identity();
	let mut args = vec![
		format!("--app-name={}", app.name),
		String::from("--print-id"),
		String::from("--wait"),
		String::from("--action=default=Open"),
	];
	if let Some(&id) = NOTIFICATIONS.lock().get(&notification.id) {
		args.push(format!("--replace-id={id}"));
	}
	if notification.silent {
		args.push(String::from("--hint=boolean:suppress-sound:true"));
	}
	for action in &notification.actions {
		args.push(format!("--action={}={}", action.id, action.label));
	}
	let title = match &notification.subtitle {
		Some(subtitle) => format!("{} — {subtitle}", notification.title),
		None => notification.title.clone(),
	};
	args.push(String::from("--"));
	args.push(title);
	args.push(notification.body.clone());
	let mut child = Command::new("notify-send")
		.args(&args)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.spawn()
		.map_err(|err| {
			tracing::warn!(program = "notify-send", error = %err, "cannot start a program");
			HostError::Failed(format!("notify-send: {err}"))
		})?;
	let Some(stdout) = child.stdout.take() else {
		return Err(HostError::Failed(String::from("notify-send: no output")));
	};
	let (waker, id) = (Arc::clone(waker), notification.id.clone());
	let spawned = Builder::new("stencil-notification", Qos::User).spawn(move || {
		let started = std::time::Instant::now();
		let mut lines = BufReader::new(stdout).lines().map_while(Result::ok);
		if let Some(server) = lines
			.next()
			.and_then(|line| line.trim().parse::<u32>().ok())
		{
			NOTIFICATIONS.lock().insert(id.clone(), server);
		}
		let action = lines.next().map(|line| line.trim().to_owned());
		match child.wait() {
			Ok(status) => tracing::debug!(
				program = "notify-send",
				status = %status,
				elapsed = ?started.elapsed(),
				"program finished"
			),
			Err(err) => {
				tracing::warn!(error = %err, "cannot wait for notify-send");
			},
		}
		if let Some(action) = action.filter(|a| !a.is_empty()) {
			let action = (action != "default").then_some(action);
			waker.send(Message::Event(window, Event::NotificationClicked { id, action }));
		}
	});
	if let Err(err) = spawned {
		tracing::warn!(error = %err, "cannot start the notification thread");
	}
	Ok(())
}

/// Closes this process's notification `id`, if it is showing.
#[cfg(feature = "notifications")]
pub fn remove_notification(id: &str) {
	let Some(server) = NOTIFICATIONS.lock().remove(id) else {
		return;
	};
	if let Err(err) = spawn("gdbus", &[
		"call",
		"--session",
		"--dest",
		"org.freedesktop.Notifications",
		"--object-path",
		"/org/freedesktop/Notifications",
		"--method",
		"org.freedesktop.Notifications.CloseNotification",
		&server.to_string(),
	]) {
		tracing::debug!(error = %err, "cannot close a notification");
	}
}

/// Reads the desktop's settings from the settings portal (color scheme,
/// accent color, contrast, GNOME's animation switch as reduced motion and
/// its middle-click paste switch) on a thread, then follows their changes;
/// each change reaches the windows as [`Message::Settings`].
pub fn watch_settings(shared: &Rc<Shared>) {
	let waker = Arc::clone(&shared.waker);
	let spawned = Builder::new("stencil-settings", Qos::User).spawn(move || {
		let mut settings = DesktopSettings::default();
		for (namespace, key) in [
			("org.freedesktop.appearance", "color-scheme"),
			("org.freedesktop.appearance", "accent-color"),
			("org.freedesktop.appearance", "contrast"),
			("org.gnome.desktop.interface", "enable-animations"),
			("org.gnome.desktop.interface", "gtk-enable-primary-paste"),
		] {
			let mut args = vec!["call", "--session"];
			args.extend(PORTAL);
			args.extend(["--method", "org.freedesktop.portal.Settings.Read", namespace, key]);
			match run("gdbus", &args) {
				Ok(value) => apply_setting(&mut settings, namespace, key, &value),
				Err(err) => tracing::debug!(key, error = %err, "cannot read a portal setting"),
			}
		}
		if settings != DesktopSettings::default() {
			tracing::debug!("desktop settings read from the settings portal");
			waker.send(Message::Settings(settings));
		}
		let mut args = vec!["monitor", "--session"];
		args.extend(PORTAL);
		let mut monitor = match Command::new("gdbus")
			.args(&args)
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.stderr(Stdio::null())
			.spawn()
		{
			Ok(monitor) => monitor,
			Err(err) => {
				tracing::warn!(error = %err, "cannot watch the settings portal");
				return;
			},
		};
		let Some(stdout) = monitor.stdout.take() else {
			return;
		};
		for line in BufReader::new(stdout).lines().map_while(Result::ok) {
			let Some((_, change)) = line.split_once("SettingChanged (") else {
				continue;
			};
			let mut parts = change.splitn(3, ", ");
			let (Some(namespace), Some(key), Some(value)) = (parts.next(), parts.next(), parts.next())
			else {
				continue;
			};
			let before = settings;
			apply_setting(&mut settings, namespace.trim_matches('\''), key.trim_matches('\''), value);
			if settings != before {
				tracing::debug!(key, "desktop setting changed");
				waker.send(Message::Settings(settings));
			}
		}
		tracing::debug!("the settings portal monitor ended");
	});
	if let Err(err) = spawned {
		tracing::warn!(error = %err, "cannot start the desktop settings thread");
	}
}

/// Applies one portal setting's printed `value` (`GVariant` text) to
/// `settings`.
fn apply_setting(settings: &mut DesktopSettings, namespace: &str, key: &str, value: &str) {
	match (namespace, key) {
		("org.freedesktop.appearance", "color-scheme" | "contrast") => {
			if let Some(scheme) = value
				.split("uint32 ")
				.nth(1)
				.and_then(|rest| {
					rest
						.trim_start()
						.split(|c: char| !c.is_ascii_digit())
						.next()
				})
				.and_then(|digits| digits.parse::<u32>().ok())
			{
				if key == "contrast" {
					settings.increase_contrast = scheme == 1;
				} else {
					settings.dark = scheme == 1;
				}
			}
		},
		("org.freedesktop.appearance", "accent-color") => {
			let numbers: Vec<f32> = value
				.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e'))
				.filter_map(|n| n.parse().ok())
				.collect();
			if let [r, g, b] = numbers[..]
				&& [r, g, b].iter().all(|c| (0.0..=1.0).contains(c))
			{
				settings.accent = Some(stencil_color::Rgba::new(r, g, b, 1.0));
			}
		},
		("org.gnome.desktop.interface", "enable-animations") => {
			if let Some(on) = boolean(value) {
				settings.reduce_motion = !on;
			}
		},
		("org.gnome.desktop.interface", "gtk-enable-primary-paste") => {
			if let Some(on) = boolean(value) {
				settings.middle_paste_off = !on;
			}
		},
		_ => {},
	}
}

/// A printed boolean setting's value: `None` when it is neither.
fn boolean(value: &str) -> Option<bool> {
	if value.contains("false") {
		Some(false)
	} else if value.contains("true") {
		Some(true)
	} else {
		None
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn portal_values_set_the_settings() {
		let mut settings = DesktopSettings::default();
		apply_setting(
			&mut settings,
			"org.freedesktop.appearance",
			"color-scheme",
			"(<<uint32 1>>,)\n",
		);
		assert!(settings.dark);
		apply_setting(&mut settings, "org.freedesktop.appearance", "color-scheme", "<uint32 2>)");
		assert!(!settings.dark, "2 prefers light");
		apply_setting(
			&mut settings,
			"org.freedesktop.appearance",
			"accent-color",
			"(<<(0.25, 0.5, 1.0)>>,)",
		);
		assert_eq!(settings.accent, Some(stencil_color::Rgba::new(0.25, 0.5, 1.0, 1.0)));
		apply_setting(&mut settings, "org.gnome.desktop.interface", "enable-animations", "<false>)");
		assert!(settings.reduce_motion);
		apply_setting(
			&mut settings,
			"org.gnome.desktop.interface",
			"gtk-enable-primary-paste",
			"(<<false>>,)",
		);
		assert!(settings.middle_paste_off);
		apply_setting(
			&mut settings,
			"org.gnome.desktop.interface",
			"gtk-enable-primary-paste",
			"<true>)",
		);
		assert!(!settings.middle_paste_off);
	}

	#[test]
	fn portal_contrast_changes_do_not_change_color_scheme() {
		let mut settings = DesktopSettings { dark: true, ..DesktopSettings::default() };
		apply_setting(&mut settings, "org.freedesktop.appearance", "contrast", "<uint32 1>)");
		assert!(settings.increase_contrast);
		assert!(settings.dark);
		apply_setting(&mut settings, "org.freedesktop.appearance", "contrast", "<uint32 0>)");
		assert!(!settings.increase_contrast);
		assert!(settings.dark);
		apply_setting(&mut settings, "org.freedesktop.appearance", "contrast", "<invalid>)");
		assert!(!settings.increase_contrast);
	}

	#[test]
	fn only_urls_with_a_scheme_open() {
		assert!(matches!(open_url("/etc/passwd"), Err(HostError::Failed(_))));
		assert!(matches!(open_url(":nothing"), Err(HostError::Failed(_))));
	}
}
