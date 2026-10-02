//! GPU accounting from the `IORegistry`: every `IOAccelerator` service's user
//! clients (one per Metal device a process opened) carry their creator
//! (`IOUserClientCreator`: "pid 123, name") and GPU time per command queue
//! (`AppUsage`: dictionaries with `accumulatedGPUTime` in nanoseconds); the
//! service's `PerformanceStatistics` carry `Device Utilization %`.
//!
//! The registry has no per-process GPU memory, so `memory` is always `None`.

use std::{collections::HashMap, ffi::c_char, time::Instant};

use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_io_kit::{
	IOIteratorNext, IOObjectRelease, IORegistryEntryCreateCFProperty,
	IORegistryEntryGetChildIterator, IOServiceGetMatchingServices, IOServiceMatching, io_object_t,
	kIOMainPortDefault,
};

use super::{Reading, Usage};

/// GPU reader over the `IORegistry`.
pub struct Gpu {
	/// GPU nanoseconds per pid at the previous reading.
	prev: HashMap<u32, u64>,
	/// When the previous reading was taken.
	at:   Option<Instant>,
}

impl Gpu {
	pub fn new() -> Self {
		Self { prev: HashMap::new(), at: None }
	}

	/// Reads GPU time per process and the device utilization.
	pub fn sample(&mut self, _procs: &[(u32, u64)]) -> Reading {
		let Some(registry) = read() else {
			tracing::debug!("the IOKit registry has no IOAccelerator services; no GPU figures");
			self.prev.clear();
			self.at = None;
			return Reading::default();
		};
		let now = Instant::now();
		let wall = self
			.at
			.map(|at| now.duration_since(at).as_nanos() as f64)
			.filter(|&ns| ns > 0.0);
		self.at = Some(now);
		let procs = registry
			.times
			.iter()
			.map(|(&pid, &ns)| {
				let busy = match (self.prev.get(&pid), wall) {
					(Some(&before), Some(wall)) => {
						(ns.saturating_sub(before) as f64 / wall * 100.0).min(100.0) as f32
					},
					_ => 0.0,
				};
				(pid, Usage { busy: Some(busy), memory: None })
			})
			.collect();
		self.prev = registry.times;
		Reading { device: registry.device, procs, rest: Usage { busy: Some(0.0), memory: None } }
	}
}

/// What one pass over the registry found.
struct Registry {
	/// Highest `Device Utilization %` over the accelerators.
	device: Option<f32>,
	/// Accumulated GPU nanoseconds per pid, summed over its clients and queues.
	times:  HashMap<u32, u64>,
}

/// An `IOKit` object handle released on drop.
struct Object(io_object_t);

impl Drop for Object {
	fn drop(&mut self) {
		IOObjectRelease(self.0);
	}
}

impl Object {
	/// The next object of the iterator `self`.
	fn next(&self) -> Option<Self> {
		let next = IOIteratorNext(self.0);
		(next != 0).then_some(Self(next))
	}

	/// Property `key` of the registry entry `self`.
	fn property(&self, key: &CFString) -> Option<CFRetained<CFType>> {
		// SAFETY: `self` is a registry entry; `key` and the default allocator are
		// valid.
		unsafe { IORegistryEntryCreateCFProperty(self.0, Some(key), None, 0) }
	}
}

/// Walks the accelerators and their user clients; `None` when `IOKit` has none.
fn read() -> Option<Registry> {
	// SAFETY: the class name is NUL-terminated.
	let matching = unsafe { IOServiceMatching(c"IOAccelerator".as_ptr()) }?;
	// SAFETY: a mutable dictionary is a dictionary.
	let matching: CFRetained<CFDictionary> = unsafe { CFRetained::cast_unchecked(matching) };
	let mut iter = 0;
	// SAFETY: `iter` receives an iterator we release; the call consumes
	// `matching`.
	if unsafe { IOServiceGetMatchingServices(kIOMainPortDefault, Some(matching), &mut iter) } != 0
		|| iter == 0
	{
		return None;
	}
	let services = Object(iter);

	let stats_key = CFString::from_static_str("PerformanceStatistics");
	let device_key = CFString::from_static_str("Device Utilization %");
	let creator_key = CFString::from_static_str("IOUserClientCreator");
	let usage_key = CFString::from_static_str("AppUsage");
	let time_key = CFString::from_static_str("accumulatedGPUTime");
	let mut plane = [0 as c_char; 128];
	for (to, from) in plane.iter_mut().zip(c"IOService".to_bytes()) {
		*to = *from as c_char;
	}

	let mut registry = Registry { device: None, times: HashMap::new() };
	let mut found = false;
	while let Some(service) = services.next() {
		found = true;
		let device = service
			.property(&stats_key)
			.and_then(|stats| dictionary(stats)?.get(&device_key))
			.and_then(|v| v.downcast::<CFNumber>().ok()?.as_f64());
		if let Some(device) = device {
			registry.device = Some(registry.device.unwrap_or(0.0).max(device as f32));
		}

		let mut children = 0;
		// SAFETY: `service` is a registry entry, `plane` a NUL-terminated
		// io_name_t and `children` receives an iterator we release.
		if unsafe { IORegistryEntryGetChildIterator(service.0, &mut plane, &mut children) } != 0
			|| children == 0
		{
			continue;
		}
		let children = Object(children);
		while let Some(client) = children.next() {
			let Some(pid) = client
				.property(&creator_key)
				.and_then(|v| v.downcast::<CFString>().ok())
				.and_then(|creator| creator_pid(&creator.to_string()))
			else {
				continue;
			};
			let Some(usage) = client
				.property(&usage_key)
				.and_then(|v| v.downcast::<CFArray>().ok())
			else {
				continue;
			};
			// SAFETY: registry arrays hold CF objects.
			let usage: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(usage) };
			let ns: u64 = usage
				.iter()
				.filter_map(|queue| {
					dictionary(queue)?
						.get(&time_key)?
						.downcast::<CFNumber>()
						.ok()?
						.as_i64()
				})
				.map(|ns| ns.max(0) as u64)
				.sum();
			*registry.times.entry(pid).or_default() += ns;
		}
	}
	found.then_some(registry)
}

/// `value` as a dictionary of string keys.
fn dictionary(value: CFRetained<CFType>) -> Option<CFRetained<CFDictionary<CFString, CFType>>> {
	let dict = value.downcast::<CFDictionary>().ok()?;
	// SAFETY: registry dictionaries have string keys and CF object values.
	Some(unsafe { CFRetained::cast_unchecked(dict) })
}

/// The pid of an `IOUserClientCreator` value ("pid 123, name").
fn creator_pid(creator: &str) -> Option<u32> {
	creator
		.strip_prefix("pid ")?
		.split(',')
		.next()?
		.trim()
		.parse()
		.ok()
}
