//! The permission guide (port of `PermissionGuides` and
//! `GlobalInputMonitor`'s permission handling).
//!
//! When the pet comes out it asks for Accessibility, then Input Monitoring,
//! when the global input monitor lacks either (the system prompt plus
//! Swift's guide alert, once); the runtime keeps retrying the monitor until
//! both are granted. The permissions are Tern's: the pet runs in its
//! process.

use stencil_window::{DialogResult, Permission, SystemEvent};

use super::Pet;

/// The Accessibility guide alert (Swift's text and buttons).
#[cfg(target_os = "macos")]
fn accessibility_guide() -> stencil_window::MessageBox {
	let buttons = ["Open Accessibility", "Open Input Monitoring", "Later"];
	stencil_window::MessageBox {
		message: "Clawdi needs Accessibility permission".to_owned(),
		detail: Some(
			"Grant Tern Accessibility permission so Clawdi can react to typing and scrolling \
			 anywhere. If typing still does not register after Accessibility is enabled, also allow \
			 Tern under Input Monitoring."
				.to_owned(),
		),
		buttons: buttons.map(str::to_owned).into(),
		default: 0,
		cancel: Some(buttons.len() - 1),
		..stencil_window::MessageBox::default()
	}
}

/// The settings pane the guide's button `index` opens, if any.
const fn guide_pane(index: usize) -> Option<Permission> {
	match index {
		0 => Some(Permission::Accessibility),
		1 => Some(Permission::InputMonitoring),
		_ => None,
	}
}

impl Pet {
	/// Asks for the input monitor's permissions when the pet comes out
	/// (macOS gates them; other hosts have no such gate).
	#[cfg(target_os = "macos")]
	pub(super) fn check_permissions(&mut self) {
		// Swift prompts for Accessibility first and Input Monitoring only
		// once that is granted; the guide shows once either way.
		let missing = [Permission::Accessibility, Permission::InputMonitoring]
			.into_iter()
			.find(|p| self.system.permission(*p) == Some(false));
		if let Some(permission) = missing {
			self.system.request_permission(permission);
			self.guide = Some(self.system.message_box(accessibility_guide()));
		}
	}

	/// The guide's answer opens the settings pane its button names.
	pub(super) fn handle_system_event(&mut self, event: &SystemEvent) {
		if let SystemEvent::Dialog { id, result: DialogResult::Message { button, .. } } = event
			&& self.guide == Some(*id)
		{
			self.guide = None;
			if let Some(permission) = guide_pane(*button) {
				self.system.open_permission_settings(permission);
			}
		}
	}
}
