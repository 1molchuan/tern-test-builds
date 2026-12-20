//! Optional NVIDIA device utilization. Match by PCI address so a sleeping
//! card can be skipped before even asking the driver for its handle.

use std::{
	ffi::{CString, c_char, c_uint, c_void},
	fs,
	path::PathBuf,
	ptr,
	sync::OnceLock,
};

use libloading::Library;

pub(super) struct Nvml {
	cards: Vec<Card>,
	api:   OnceLock<Option<Api>>,
}

struct Card {
	bus:    CString,
	power:  PathBuf,
	device: Option<Device>,
}

impl Nvml {
	pub(super) fn new() -> Self {
		let cards = fs::read_dir("/sys/bus/pci/drivers/nvidia")
			.into_iter()
			.flatten()
			.flatten()
			.filter_map(|entry| {
				let name = entry.file_name();
				let bus = name.to_str()?;
				if !bus.contains(':') {
					return None;
				}
				Some(Card {
					bus:    CString::new(bus).ok()?,
					power:  entry.path().join("power/runtime_status"),
					device: None,
				})
			})
			.collect();
		Self { cards, api: OnceLock::new() }
	}

	pub(super) fn readings(&mut self) -> impl Iterator<Item = Option<f32>> {
		self.cards.iter_mut().map(|card| {
			if let Ok(status) = fs::read_to_string(&card.power)
				&& matches!(status.trim(), "suspended" | "suspending")
			{
				card.device = None;
				return None;
			}
			self.api.get_or_init(Api::load).as_ref()?.busy(card)
		})
	}
}

// nvml.h: nvmlDevice_t is an opaque pointer, nvmlReturn_t is a C enum.
#[derive(Clone, Copy)]
#[repr(transparent)]
struct Device(*mut c_void);

// SAFETY: NVML is thread-safe. Only NVML ever dereferences this handle.
unsafe impl Send for Device {}
// SAFETY: Sharing the handle permits only thread-safe NVML queries.
unsafe impl Sync for Device {}

#[repr(C)]
#[derive(Default)]
struct Utilization {
	gpu:    c_uint,
	memory: c_uint,
}

struct Api {
	handle:      unsafe extern "C" fn(*const c_char, *mut Device) -> c_uint,
	utilization: unsafe extern "C" fn(Device, *mut Utilization) -> c_uint,
	shutdown:    unsafe extern "C" fn() -> c_uint,
	_library:    Library,
}

impl Api {
	fn load() -> Option<Self> {
		// SAFETY: Signatures and layouts match nvml.h. Keep the driver loaded
		// through shutdown and resolve every symbol before initializing it.
		unsafe {
			let library = Library::new("libnvidia-ml.so.1").ok()?;
			let init = *library
				.get::<unsafe extern "C" fn() -> c_uint>(b"nvmlInit_v2")
				.ok()?;
			let handle = *library.get(b"nvmlDeviceGetHandleByPciBusId_v2").ok()?;
			let utilization = *library.get(b"nvmlDeviceGetUtilizationRates").ok()?;
			let shutdown = *library.get(b"nvmlShutdown").ok()?;
			if init() != 0 {
				return None;
			}
			Some(Self { handle, utilization, shutdown, _library: library })
		}
	}

	fn busy(&self, card: &mut Card) -> Option<f32> {
		let mut rates = Utilization::default();
		// SAFETY: The bus id is NUL-terminated, both out parameters are
		// writable, and cached handles belong to this initialized driver.
		unsafe {
			let device = if let Some(device) = card.device {
				device
			} else {
				let mut device = Device(ptr::null_mut());
				if (self.handle)(card.bus.as_ptr(), &mut device) != 0 {
					return None;
				}
				card.device = Some(device);
				device
			};
			if (self.utilization)(device, &mut rates) != 0 {
				// Reacquire the handle next tick after a device reset.
				card.device = None;
				return None;
			}
		}
		(rates.gpu <= 100).then_some(rates.gpu as f32)
	}
}

impl Drop for Api {
	fn drop(&mut self) {
		// SAFETY: Each Api owns one successful init, and the library is still
		// loaded.
		unsafe {
			(self.shutdown)();
		}
	}
}
