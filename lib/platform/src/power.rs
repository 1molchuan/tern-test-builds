//! Whether the machine saves power: it runs on battery, or the user turned
//! on a power-saving mode (macOS and iOS Low Power Mode, Windows battery
//! saver, a `low-power` firmware platform profile on Linux). macOS asks
//! `IOKit` which power source provides (`IOPSGetProvidingPowerSourceType`)
//! and `NSProcessInfo` for Low Power Mode; iOS asks `NSProcessInfo` and,
//! on the main thread, `UIDevice` whether it is unplugged; Windows
//! `GetSystemPowerStatus`; Linux reads `/sys/class/power_supply`. Android
//! and the web report never saving.
//!
//! The window runtime asks on every frame of an animating window (to pace
//! endless repaint-only animations), so the answer is kept process-wide for
//! [`TTL`] and asked again lazily after that: a change shows within a
//! couple of seconds, without a thread or OS notifications.

#[cfg(native)]
use std::{
	sync::{
		LazyLock,
		atomic::{AtomicU64, Ordering},
	},
	time::Instant,
};

/// How long (ms) an answer stands before the system is asked again.
#[cfg(native)]
const TTL: u64 = 2_000;

/// The last answer: the app time (ms since [`EPOCH`]) it expires at,
/// shifted left one bit, with whether the machine saved power in the low
/// bit. Zero (expired at once) until the first ask.
#[cfg(native)]
static ANSWER: AtomicU64 = AtomicU64::new(0);

/// The first ask: [`ANSWER`]'s clock starts there.
#[cfg(native)]
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Whether the machine saves power: it runs on battery, or in a
/// power-saving mode (Low Power Mode, battery saver).
///
/// The window runtime calls it every frame to halve the rates endless
/// animations sample at (`stencil_ui::anim::Pace::Saving`). Cheap: the system
/// is asked at most once every two seconds, from whichever thread asks first
/// after that.
#[cfg_attr(wasm, expect(clippy::missing_const_for_fn, reason = "native asks the system"))]
pub fn saving_power() -> bool {
	#[cfg(wasm)]
	{
		false
	}
	#[cfg(native)]
	{
		let now = u64::try_from(EPOCH.elapsed().as_millis()).unwrap_or(u64::MAX >> 2);
		let answer = ANSWER.load(Ordering::Relaxed);
		if now < answer >> 1 {
			return answer & 1 == 1;
		}
		let saving = imp::saving_power();
		if answer == 0 || (answer & 1 == 1) != saving {
			tracing::debug!(saving, "power saving");
		}
		ANSWER.store(((now + TTL) << 1) | u64::from(saving), Ordering::Relaxed);
		saving
	}
}

/// One entry of `/sys/class/power_supply`, as read.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default)]
struct Supply<'a> {
	/// `type`: `Mains`, `USB`, `Battery`, `UPS`, `Wireless`.
	kind:   &'a str,
	/// `online` is `1` (adapters).
	online: bool,
	/// `status` (batteries): `Charging`, `Discharging`, `Full`, `Not
	/// charging`, `Unknown`.
	status: &'a str,
	/// `scope` is `Device`: a peripheral's battery (a mouse's), not the
	/// machine's.
	device: bool,
}

/// Whether the machine runs on battery by its power supplies: none of its
/// adapters (`Mains`, `USB`, `Wireless`) is online and one of its own
/// batteries discharges.
#[cfg(any(target_os = "linux", test))]
fn on_battery<'a>(supplies: impl IntoIterator<Item = Supply<'a>>) -> bool {
	let mut discharging = false;
	for supply in supplies {
		match supply.kind {
			"Mains" | "USB" | "Wireless" if supply.online => return false,
			"Battery" if !supply.device => discharging |= supply.status == "Discharging",
			_ => {},
		}
	}
	discharging
}

#[cfg(target_os = "macos")]
mod imp {
	use std::ffi::c_void;

	use objc2_foundation::{NSProcessInfo, NSString, ns_string};

	#[link(name = "IOKit", kind = "framework")]
	unsafe extern "C" {
		/// A snapshot of the power sources (a `CFTypeRef` the caller
		/// releases), or null.
		fn IOPSCopyPowerSourcesInfo() -> *const c_void;
		/// The type of the source providing power in `snapshot` (a
		/// `CFString` the snapshot owns: `AC Power`, `Battery Power`, `UPS
		/// Power`), or null.
		fn IOPSGetProvidingPowerSourceType(snapshot: *const c_void) -> *const c_void;
	}

	#[link(name = "CoreFoundation", kind = "framework")]
	unsafe extern "C" {
		fn CFRelease(object: *const c_void);
	}

	/// Whether the battery provides power.
	fn on_battery() -> bool {
		// SAFETY: plain IOKit calls; the providing type (a CFString,
		// toll-free bridged to NSString) belongs to the snapshot and is read
		// before the snapshot is released.
		unsafe {
			let snapshot = IOPSCopyPowerSourcesInfo();
			if snapshot.is_null() {
				return false;
			}
			let battery = IOPSGetProvidingPowerSourceType(snapshot)
				.cast::<NSString>()
				.as_ref()
				.is_some_and(|kind| kind.isEqualToString(ns_string!("Battery Power")));
			CFRelease(snapshot);
			battery
		}
	}

	pub(super) fn saving_power() -> bool {
		NSProcessInfo::processInfo().isLowPowerModeEnabled() || on_battery()
	}
}

#[cfg(target_os = "ios")]
mod imp {
	use objc2::{MainThreadMarker, msg_send, rc::Retained, runtime::AnyObject};
	use objc2_foundation::NSProcessInfo;

	/// `UIDeviceBatteryStateUnplugged`.
	const UNPLUGGED: isize = 1;

	/// Whether the device runs on battery (UIKit answers on the main thread
	/// only; elsewhere: no).
	fn on_battery() -> bool {
		if MainThreadMarker::new().is_none() {
			return false;
		}
		// SAFETY: on the main thread; `currentDevice` returns the
		// singleton, `setBatteryMonitoringEnabled:` takes a BOOL (the state
		// reads unknown without it) and `batteryState` returns an
		// `NSInteger`.
		unsafe {
			let class = objc2::class!(UIDevice);
			let device: Retained<AnyObject> = msg_send![class, currentDevice];
			let _: () = msg_send![&*device, setBatteryMonitoringEnabled: true];
			let state: isize = msg_send![&*device, batteryState];
			state == UNPLUGGED
		}
	}

	pub(super) fn saving_power() -> bool {
		NSProcessInfo::processInfo().isLowPowerModeEnabled() || on_battery()
	}
}

#[cfg(windows)]
mod imp {
	use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

	pub(super) fn saving_power() -> bool {
		// SAFETY: SYSTEM_POWER_STATUS is plain old data; all zeros is a valid
		// value.
		let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
		// SAFETY: `status` is a valid, writable SYSTEM_POWER_STATUS.
		if unsafe { GetSystemPowerStatus(&raw mut status) } == 0 {
			return false;
		}
		// Offline AC (255: unknown), or battery saver on.
		status.ACLineStatus == 0 || status.SystemStatusFlag == 1
	}
}

#[cfg(target_os = "linux")]
mod imp {
	use std::{fs, path::Path};

	use super::Supply;

	/// The trimmed text of `dir/name`, empty when unreadable.
	fn attr(dir: &Path, name: &str) -> String {
		fs::read_to_string(dir.join(name)).map_or_else(|_| String::new(), |s| s.trim().to_owned())
	}

	/// Whether the power supplies say the machine runs on battery.
	///
	/// Reads only what [`super::on_battery`] weighs: `online` of adapters and
	/// `status` of the machine's own batteries. A peripheral's battery
	/// (`scope=Device`, e.g. a Bluetooth trackpad) is never read further: its
	/// `status` asks the device over HID and can block for a second.
	fn on_battery() -> bool {
		let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
			return false;
		};
		let read: Vec<[String; 4]> = entries
			.filter_map(Result::ok)
			.map(|entry| {
				let dir = entry.path();
				let kind = attr(&dir, "type");
				let scope = attr(&dir, "scope");
				let (online, status) = match kind.as_str() {
					"Mains" | "USB" | "Wireless" => (attr(&dir, "online"), String::new()),
					"Battery" if scope != "Device" => (String::new(), attr(&dir, "status")),
					_ => (String::new(), String::new()),
				};
				[kind, online, status, scope]
			})
			.collect();
		super::on_battery(read.iter().map(|[kind, online, status, scope]| Supply {
			kind,
			online: online == "1",
			status,
			device: scope == "Device",
		}))
	}

	/// Whether the firmware runs its `low-power` platform profile (what
	/// power-profiles-daemon's power saver sets where the firmware has one).
	fn low_power_profile() -> bool {
		attr(Path::new("/sys/firmware/acpi"), "platform_profile") == "low-power"
	}

	pub(super) fn saving_power() -> bool {
		low_power_profile() || on_battery()
	}
}

#[cfg(target_os = "android")]
mod imp {
	/// No query on Android: never saving.
	pub(super) const fn saving_power() -> bool {
		false
	}
}

#[cfg(test)]
mod tests {
	use super::{Supply, on_battery};

	const fn battery(status: &str) -> Supply<'_> {
		Supply { kind: "Battery", online: false, status, device: false }
	}

	const fn adapter(kind: &str, online: bool) -> Supply<'_> {
		Supply { kind, online, status: "", device: false }
	}

	#[test]
	fn battery_by_supplies() {
		// Unplugged laptop.
		assert!(on_battery([adapter("Mains", false), battery("Discharging")]));
		// Plugged in, through the barrel jack or USB-C, charged or not.
		assert!(!on_battery([adapter("Mains", true), battery("Discharging")]));
		assert!(!on_battery([battery("Not charging"), adapter("USB", true)]));
		assert!(!on_battery([adapter("Mains", false), battery("Full")]));
		// A desktop: no battery, or only a mouse's.
		assert!(!on_battery([adapter("Mains", false)]));
		assert!(!on_battery([Supply { device: true, ..battery("Discharging") }]));
	}
}
