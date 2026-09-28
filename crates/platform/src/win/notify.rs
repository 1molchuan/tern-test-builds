//! Toast notifications through `WinRT` (`Windows.UI.Notifications`) for an
//! unpackaged app.
//!
//! Toasts need an `AppUserModelID`. [`set_app_id`] gives the process one
//! derived from the executable's name at startup; the first notification
//! registers it for the user (`HKCU\Software\Classes\AppUserModelId\<id>`
//! with the app's display name), which lets an app without a package or
//! Start-menu shortcut post toasts. Windows asks for no permission: the
//! user turns an app's notifications off in Settings, where posts are then
//! silently dropped.
//!
//! Each toast is tagged with its notification id (hashed when longer than
//! the 64 characters a tag holds) in a group per window, so posting an id
//! again replaces its toast and the window's toasts go away with it.
//! Clicks arrive through the toast's `Activated` event on a `WinRT` thread,
//! which posts them to the window ([`WM_TOAST`]); they are only reported
//! while the app runs (no COM activator relaunches it).

use std::{cell::RefCell, fmt::Write, sync::LazyLock};

use windows::{
	Data::Xml::Dom::XmlDocument,
	Foundation::TypedEventHandler,
	UI::Notifications::{
		ToastActivatedEventArgs, ToastNotification, ToastNotificationManager, ToastNotifier,
	},
};
use windows_core::{HSTRING, IInspectable, Interface};
use windows_sys::Win32::{
	Foundation::{HWND, LPARAM},
	System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW},
	UI::{Shell::SetCurrentProcessExplicitAppUserModelID, WindowsAndMessaging::PostMessageW},
};

use super::{menu::wide, window::WM_TOAST};
use crate::{Event, HostError, Notification};

/// Most characters a toast's tag or group holds.
const MAX_TAG: usize = 64;
/// The `launch` argument of a click on the toast itself.
const LAUNCH: &str = "n";
/// The prefix of an action button's `arguments` (followed by its id).
const ACTION: &str = "a:";

/// The process's `AppUserModelID`: `Stencil.` and the executable's name
/// (characters other than letters, digits, `.`, `-` and `_` as `_`).
static APP_ID: LazyLock<String> = LazyLock::new(|| {
	let stem = std::env::current_exe()
		.ok()
		.and_then(|exe| exe.file_stem().map(|stem| stem.to_string_lossy().into_owned()))
		.unwrap_or_else(|| "app".to_owned());
	let stem: String = stem
		.chars()
		.map(|c| {
			if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
				c
			} else {
				'_'
			}
		})
		.collect();
	format!("Stencil.{stem}")
});

/// Sets the process's `AppUserModelID` ([`APP_ID`]), which groups its
/// taskbar button and names the sender of its toasts. Call before the
/// window is created.
pub fn set_app_id() {
	let id = wide(&APP_ID);
	// SAFETY: `id` is NUL-terminated and outlives the call. Failure leaves
	// the system's default id; notifications then fail to post.
	unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
}

/// Registers [`APP_ID`] for the current user with `name` as its display
/// name (the toasts' header and the Settings entry).
fn register(name: &str) -> Result<(), HostError> {
	let key = wide(&format!(r"Software\Classes\AppUserModelId\{}", *APP_ID));
	let value = wide(name);
	// SAFETY: every string is NUL-terminated; the data is `value` with its
	// NUL, as `REG_SZ` expects.
	let status = unsafe {
		RegSetKeyValueW(
			HKEY_CURRENT_USER,
			key.as_ptr(),
			wide("DisplayName").as_ptr(),
			REG_SZ,
			value.as_ptr().cast(),
			(value.len() * 2) as u32,
		)
	};
	if status == 0 {
		Ok(())
	} else {
		Err(HostError::Failed(std::io::Error::from_raw_os_error(status as i32).to_string()))
	}
}

/// A toast click on its way to the window's thread.
struct Clicked {
	/// The notification's id.
	id:     String,
	/// The action button's id; `None` for the toast itself.
	action: Option<String>,
}

/// One window's toasts.
pub struct Toasts {
	/// The notifier, created (and the app id registered) on the first post.
	notifier: RefCell<Option<ToastNotifier>>,
	/// Posted toasts by notification id, kept alive so their `Activated`
	/// handlers stay attached.
	posted:   RefCell<Vec<(String, ToastNotification)>>,
}

impl Toasts {
	/// No toasts yet.
	pub const fn new() -> Self {
		Self { notifier: RefCell::new(None), posted: RefCell::new(Vec::new()) }
	}

	/// Posts `notification` from `hwnd` (whose clicks it reports), replacing
	/// the toast with the same id; `name` is the app's display name.
	pub fn post(&self, hwnd: HWND, name: &str, notification: &Notification) -> Result<(), HostError> {
		let notifier = self.notifier(name)?;
		let toast = toast(hwnd, notification).map_err(|error| HostError::Failed(error.message()))?;
		notifier
			.Show(&toast)
			.map_err(|error| HostError::Failed(error.message()))?;
		let mut posted = self.posted.borrow_mut();
		posted.retain(|(id, _)| *id != notification.id);
		posted.push((notification.id.clone(), toast));
		Ok(())
	}

	/// The notifier, registering the app id on first use.
	fn notifier(&self, name: &str) -> Result<ToastNotifier, HostError> {
		if let Some(notifier) = self.notifier.borrow().as_ref() {
			return Ok(notifier.clone());
		}
		register(name)?;
		let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(&*APP_ID))
			.map_err(|error| HostError::Failed(error.message()))?;
		self.notifier.replace(Some(notifier.clone()));
		Ok(notifier)
	}

	/// Removes the toast `id` posted from `hwnd` (shown or in the
	/// notification center); no-op when there is none.
	pub fn remove(&self, hwnd: HWND, id: &str) {
		let before = self.posted.borrow().len();
		self.posted.borrow_mut().retain(|(posted, _)| posted != id);
		if self.posted.borrow().len() == before {
			return;
		}
		if let Ok(history) = ToastNotificationManager::History() {
			let _ = history.RemoveGroupedTagWithId(
				&HSTRING::from(tag(id)),
				&HSTRING::from(group(hwnd)),
				&HSTRING::from(&*APP_ID),
			);
		}
	}

	/// Removes every toast `hwnd` posted (the window is closing).
	pub fn clear(&self, hwnd: HWND) {
		if self.posted.take().is_empty() {
			return;
		}
		if let Ok(history) = ToastNotificationManager::History() {
			let _ = history.RemoveGroupWithId(&HSTRING::from(group(hwnd)), &HSTRING::from(&*APP_ID));
		}
	}
}

/// The toast for `notification`, tagged and grouped for `hwnd`, whose
/// clicks post [`WM_TOAST`] to it.
fn toast(hwnd: HWND, notification: &Notification) -> windows_core::Result<ToastNotification> {
	let content = XmlDocument::new()?;
	content.LoadXml(&HSTRING::from(toast_xml(notification)))?;
	let toast = ToastNotification::CreateToastNotification(&content)?;
	toast.SetTag(&HSTRING::from(tag(&notification.id)))?;
	toast.SetGroup(&HSTRING::from(group(hwnd)))?;
	let id = notification.id.clone();
	let window = hwnd as isize;
	toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
		move |_, args| {
			let arguments = args
				.as_ref()
				.and_then(|args| args.cast::<ToastActivatedEventArgs>().ok())
				.and_then(|args| args.Arguments().ok())
				.map(|arguments| arguments.to_string_lossy())
				.unwrap_or_default();
			let clicked = Box::into_raw(Box::new(Clicked { id: id.clone(), action: action(&arguments) }));
			// SAFETY: posting is thread-safe; the window's thread takes the box
			// back in `clicked`, or it is freed here when posting fails.
			unsafe {
				if PostMessageW(window as HWND, WM_TOAST, 0, clicked as LPARAM) == 0 {
					drop(Box::from_raw(clicked));
				}
			}
			Ok(())
		},
	))?;
	Ok(toast)
}

/// The event for a [`WM_TOAST`] message's `lParam`.
///
/// # Safety
///
/// `lparam` is the `Clicked` box a toast's `Activated` handler posted, taken
/// exactly once.
pub unsafe fn clicked(lparam: LPARAM) -> Event {
	// SAFETY: per the contract, a leaked `Box<Clicked>`.
	let clicked = unsafe { Box::from_raw(lparam as *mut Clicked) };
	Event::NotificationClicked { id: clicked.id, action: clicked.action }
}

/// The toast XML of `notification`: title and body in the generic template,
/// a button per action (its `arguments` [`ACTION`] and the action id), no
/// sound when silent. The subtitle is not shown.
fn toast_xml(notification: &Notification) -> String {
	let mut xml = format!(
		r#"<toast launch="{LAUNCH}"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual>"#,
		escape(&notification.title),
		escape(&notification.body),
	);
	if !notification.actions.is_empty() {
		xml.push_str("<actions>");
		for (id, label) in &notification.actions {
			let _ = write!(
				xml,
				r#"<action content="{}" arguments="{}" activationType="foreground"/>"#,
				escape(label),
				escape(&format!("{ACTION}{id}")),
			);
		}
		xml.push_str("</actions>");
	}
	if notification.silent {
		xml.push_str(r#"<audio silent="true"/>"#);
	}
	xml.push_str("</toast>");
	xml
}

/// `text` with the XML special characters escaped.
fn escape(text: &str) -> String {
	let mut escaped = String::with_capacity(text.len());
	for c in text.chars() {
		match c {
			'&' => escaped.push_str("&amp;"),
			'<' => escaped.push_str("&lt;"),
			'>' => escaped.push_str("&gt;"),
			'"' => escaped.push_str("&quot;"),
			'\'' => escaped.push_str("&apos;"),
			_ => escaped.push(c),
		}
	}
	escaped
}

/// The action id in a toast's activation `arguments`; `None` for a click on
/// the toast itself.
fn action(arguments: &str) -> Option<String> {
	arguments.strip_prefix(ACTION).map(str::to_owned)
}

/// The toast tag of notification `id`: the id itself when it fits, else
/// `#` and its 64-bit FNV-1a hash.
fn tag(id: &str) -> String {
	if id.encode_utf16().count() <= MAX_TAG {
		return id.to_owned();
	}
	let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
		(hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
	});
	format!("#{hash:016x}")
}

/// The toast group of `hwnd`'s notifications.
fn group(hwnd: HWND) -> String {
	format!("w{:x}", hwnd as usize)
}
