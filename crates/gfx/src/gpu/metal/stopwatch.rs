//! Pass timestamps ([`Stopwatch`]): a counter sample buffer that passes
//! sample at their boundaries, read as their command buffers complete.

use std::{fmt, sync::Arc};

use objc2::runtime::ProtocolObject;
use objc2_foundation::NSRange;
use objc2_metal::{
	MTLCounterErrorValue, MTLCounterSampleBuffer, MTLCounterSampleBufferDescriptor, MTLCounterSet,
	MTLDevice, MTLStorageMode,
};
use parking_lot::Mutex;

use super::{Obj, device::Shared};
use crate::gpu::{
	backend,
	types::{Error, Lap},
};

/// GPU timestamps of pass boundaries, a pair of samples per lap: the
/// begin at `2 * lap`, the end at `2 * lap + 1`. Cloning shares it.
#[derive(Clone)]
pub struct Stopwatch(Arc<Watch>);

struct Watch {
	samples: Obj<ProtocolObject<dyn MTLCounterSampleBuffer>>,
	laps:    Mutex<Vec<Times>>,
	/// Nanoseconds per tick.
	tick_ns: f64,
}

impl fmt::Debug for Stopwatch {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Stopwatch")
			.field("laps", &self.0.laps.lock().len())
			.finish()
	}
}

/// What is known of one lap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Times {
	/// Command buffers stamping it that were committed and did not
	/// complete.
	pending: u32,
	/// The last begin and end stamps the GPU ran, in ticks.
	begin:   Option<u64>,
	end:     Option<u64>,
}

impl Times {
	/// A command buffer that stamps it ran (`ran`) or failed, with what
	/// its pass sampled at the lap's begin and end.
	fn settle(&mut self, ran: bool, begin: Sample, end: Sample) {
		self.pending = self.pending.saturating_sub(1);
		for (sample, time) in [(begin, &mut self.begin), (end, &mut self.end)] {
			match sample {
				Sample::Ticks(ticks) if ran => *time = Some(ticks),
				Sample::Ticks(_) | Sample::Unwritten if !ran => *time = None,
				// A sample its pass did not write (a pass that drew nothing)
				// still holds the last one written, which is what it reads.
				_ => {},
			}
		}
	}

	fn lap(&self, tick_ns: f64) -> Lap {
		if self.pending > 0 {
			return Lap::Running;
		}
		match (self.begin, self.end) {
			(Some(begin), Some(end)) if end > begin => Lap::Done((end - begin) as f64 * tick_ns / 1e6),
			_ => Lap::Lost,
		}
	}
}

/// What a pass's command buffer gives a lap's begin or end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sample {
	/// The pass does not stamp it.
	Unstamped,
	/// The pass stamps it, and the GPU wrote no sample.
	Unwritten,
	/// The pass stamps it at this tick.
	Ticks(u64),
}

/// A sample the GPU wrote; `None` for one it never did.
const fn written(ticks: u64) -> Option<u64> {
	if ticks == 0 || ticks == MTLCounterErrorValue {
		None
	} else {
		Some(ticks)
	}
}

impl Stopwatch {
	/// A stopwatch of `laps` laps sampling `set`.
	pub(super) fn new(
		shared: &Shared,
		set: &ProtocolObject<dyn MTLCounterSet>,
		laps: u32,
	) -> Result<Self, Error> {
		let desc = MTLCounterSampleBufferDescriptor::new();
		desc.setCounterSet(Some(set));
		desc.setStorageMode(MTLStorageMode::Shared);
		// SAFETY: a positive count, two samples per lap.
		unsafe { desc.setSampleCount(2 * laps.max(1) as usize) };
		let samples = shared
			.raw
			.newCounterSampleBufferWithDescriptor_error(&desc)
			.map_err(|error| {
				Error::Gpu(stencil_i18n::tr!(
					"error.stopwatch",
					detail = error.localizedDescription().to_string()
				))
			})?;
		Ok(Self(Arc::new(Watch {
			samples: Obj(samples),
			laps:    Mutex::new(vec![Times::default(); laps as usize]),
			tick_ns: shared.tick_ns,
		})))
	}

	/// The sample buffer passes write into.
	pub(super) fn samples(&self) -> &ProtocolObject<dyn MTLCounterSampleBuffer> {
		&self.0.samples
	}
}

impl backend::Stopwatch for Stopwatch {
	fn lap(&self, lap: u32) -> Lap {
		self
			.0
			.laps
			.lock()
			.get(lap as usize)
			.map_or(Lap::Lost, |times| times.lap(self.0.tick_ns))
	}
}

/// The stamps one pass writes, settled with its command buffer.
pub(super) struct Stamped {
	pub(super) watch: Stopwatch,
	pub(super) lap:   u32,
	pub(super) begin: bool,
	pub(super) end:   bool,
}

impl Stamped {
	/// Its command buffer is about to be committed: the lap is running.
	pub(super) fn submitted(&self) {
		if let Some(times) = self.watch.0.laps.lock().get_mut(self.lap as usize) {
			times.pending += 1;
		}
	}

	/// Its command buffer completed: ran, or failed.
	pub(super) fn ran(&self, ran: bool) {
		let mut samples = [None; 2];
		if ran {
			// SAFETY: the range lies inside the buffer (two samples per lap),
			// and the command buffer that wrote it completed.
			let resolved = unsafe {
				self
					.watch
					.samples()
					.resolveCounterRange(NSRange::new(2 * self.lap as usize, 2))
			};
			if let Some(data) = resolved {
				let bytes = data.to_vec();
				for (sample, ticks) in samples.iter_mut().zip(bytes.as_chunks::<8>().0) {
					*sample = written(u64::from_ne_bytes(*ticks));
				}
			}
		}
		let [begin, end] = samples;
		if let Some(times) = self.watch.0.laps.lock().get_mut(self.lap as usize) {
			let sample = |stamped: bool, ticks: Option<u64>| match (stamped, ticks) {
				(false, _) => Sample::Unstamped,
				(true, None) => Sample::Unwritten,
				(true, Some(ticks)) => Sample::Ticks(ticks),
			};
			times.settle(ran, sample(self.begin, begin), sample(self.end, end));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{Lap, Sample, Times};

	#[test]
	fn a_lap_runs_until_every_stamp_of_it_ran() {
		let mut times = Times::default();
		assert_eq!(times.lap(1.0), Lap::Lost, "never stamped");
		// Begin and end in two command buffers of one frame.
		times.pending = 2;
		times.settle(true, Sample::Ticks(1_000_000), Sample::Unstamped);
		assert_eq!(times.lap(1.0), Lap::Running);
		times.settle(true, Sample::Unstamped, Sample::Ticks(3_000_000));
		assert_eq!(times.lap(1.0), Lap::Done(2.0));
		assert_eq!(times.lap(83.333), Lap::Done(2_000_000.0 * 83.333 / 1e6));
	}

	#[test]
	fn a_sample_not_written_keeps_the_last_one_that_was() {
		let mut times = Times { pending: 1, begin: Some(10), end: Some(20) };
		// The next frame's pass drew nothing: its begin was not sampled.
		times.settle(true, Sample::Unwritten, Sample::Ticks(50));
		assert_eq!(times, Times { pending: 0, begin: Some(10), end: Some(50) });
	}

	#[test]
	fn a_failed_command_buffer_loses_its_stamps() {
		let mut times = Times { pending: 1, begin: Some(10), end: Some(20) };
		times.settle(false, Sample::Unwritten, Sample::Unstamped);
		assert_eq!(times.lap(1.0), Lap::Lost);
		assert_eq!(times.end, Some(20));
	}

	#[test]
	fn an_end_before_its_begin_is_lost() {
		let times = Times { pending: 0, begin: Some(30), end: Some(20) };
		assert_eq!(times.lap(1.0), Lap::Lost);
	}
}
