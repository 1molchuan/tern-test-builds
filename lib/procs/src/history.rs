//! Tiered downsampling history, notable spike/pressure event extraction, and
//! per-process memory-growth anomaly detection.
//!
//! All types and [`History`] compile on every target (including `wasm32`, iOS
//! and Android) and serialize with `serde`.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::{Pressure, Snapshot};

/// Maximum raw high-resolution samples kept (~5–10 minutes at 1–2 s cadence).
const RAW_CAP: usize = 300;
/// Medium-resolution bucket duration in seconds (30 s × 2880 = 24 h).
const MEDIUM_BUCKET_SECS: u64 = 30;
/// Maximum medium-resolution buckets kept (24 hours).
const MEDIUM_CAP: usize = 2880;
/// Long-resolution bucket duration in seconds (300 s × 2016 = 7 days).
const LONG_BUCKET_SECS: u64 = 300;
/// Maximum long-resolution buckets kept (7 days).
const LONG_CAP: usize = 2016;
/// Window threshold below which high-resolution raw points are served.
const RAW_WINDOW_MAX_SECS: u64 = 600;
/// Window threshold below which medium-resolution 30 s buckets are served.
const MEDIUM_WINDOW_MAX_SECS: u64 = 86_400;

/// Rolling per-process memory sample window for anomaly detection.
const MEM_TRACK_CAP: usize = 12;
/// Minimum observed samples before flagging a process's memory as rising.
const MEM_ANOMALY_MIN_SAMPLES: usize = 6;
/// Minimum net resident memory increase (32 MiB) to flag `mem_rising`.
const MEM_ANOMALY_MIN_BYTES: u64 = 32 << 20;
/// Strictly-monotonic growth floor (64 MiB with zero downward steps) for large
/// processes whose relative rise is below 20% over 6–12 samples.
const MEM_ANOMALY_MONOTONIC_BYTES: u64 = 64 << 20;

/// Machine CPU percentage threshold that triggers [`EventKind::CpuSpike`].
const CPU_SPIKE_THRESHOLD: f32 = 80.0;
/// Minimum one-step memory increase (512 MiB) that triggers
/// [`EventKind::MemoryJump`].
const MEM_JUMP_MIN_BYTES: u64 = 512 << 20;
/// Minimum fraction of total RAM (8%) for a one-step [`EventKind::MemoryJump`].
const MEM_JUMP_MIN_FRAC: f64 = 0.08;

/// Top process summary captured alongside a [`HistoryPoint`] or
/// [`HistoryEvent`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TopProc {
	/// Process id.
	pub pid:    u32,
	/// Short process name.
	pub name:   String,
	/// Percent of one core at this point.
	pub cpu:    f32,
	/// Resident memory in bytes at this point.
	pub memory: u64,
}

/// One time-series sample of machine utilization.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryPoint {
	/// Unix timestamp in seconds.
	pub ts:           u64,
	/// Machine CPU usage, 0..=100.
	pub cpu:          f32,
	/// Used physical memory in bytes.
	pub memory_used:  u64,
	/// Physical memory in bytes.
	pub memory_total: u64,
	/// Used swap in bytes.
	pub swap_used:    u64,
	/// GPU device utilization 0..=100, when known.
	pub gpu:          Option<f32>,
	/// Non-loopback network bytes received per second.
	pub net_rx:       u64,
	/// Non-loopback network bytes transmitted per second.
	pub net_tx:       u64,
	/// Aggregate disk bytes read per second across sampled processes.
	pub disk_read:    u64,
	/// Aggregate disk bytes written per second across sampled processes.
	pub disk_write:   u64,
	/// System memory pressure, when known.
	#[serde(default)]
	pub pressure:     Option<Pressure>,
	/// Top processes by CPU (up to 3) at this point.
	#[serde(default)]
	pub top:          Vec<TopProc>,
}

/// Category of notable event detected in a [`HistorySeries`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
	/// Machine CPU reached or exceeded 80%.
	CpuSpike,
	/// System memory pressure entered [`Pressure::Elevated`] or
	/// [`Pressure::Critical`].
	MemoryPressure,
	/// Used physical memory jumped sharply between consecutive samples.
	MemoryJump,
}

/// One notable event annotated on a [`HistorySeries`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryEvent {
	/// Unix timestamp in seconds of the event's peak.
	pub ts:      u64,
	/// Event category.
	pub kind:    EventKind,
	/// Peak value (CPU % for [`EventKind::CpuSpike`], memory % for
	/// [`EventKind::MemoryPressure`], or jump % of total RAM for
	/// [`EventKind::MemoryJump`]).
	pub peak:    f32,
	/// Short human-readable summary of the event.
	pub summary: String,
	/// Top processes active at the event's peak.
	#[serde(default)]
	pub top:     Vec<TopProc>,
}

/// Time-series window returned by [`History::series`] or [`synthetic_series`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HistorySeries {
	/// Requested look-back window in seconds.
	pub window_secs: u64,
	/// Chronological points covering the window.
	pub points:      Vec<HistoryPoint>,
	/// Notable events extracted from the window.
	pub events:      Vec<HistoryEvent>,
}

/// Memory-growth anomaly report for a single live process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcAnomaly {
	/// Process id.
	pub pid:        u32,
	/// Process birth token (0 when unknown).
	pub born:       u64,
	/// Whether the process's resident memory has been steadily climbing.
	pub mem_rising: bool,
	/// Net resident memory increase across the observed window, in bytes.
	pub mem_delta:  u64,
}

/// One rolled-up time bucket for the medium (30 s) and long (300 s) tiers.
#[derive(Clone, Debug)]
struct Bucket {
	start_ts:       u64,
	count:          u64,
	cpu_sum:        f64,
	peak_cpu:       f32,
	peak_ts:        u64,
	mem_used_sum:   u128,
	memory_total:   u64,
	swap_used_sum:  u128,
	gpu_sum:        f64,
	gpu_count:      u64,
	net_rx_sum:     u128,
	net_tx_sum:     u128,
	disk_read_sum:  u128,
	disk_write_sum: u128,
	pressure:       Option<Pressure>,
	top:            Vec<TopProc>,
}

impl Bucket {
	fn from_point(bucket_start: u64, point: &HistoryPoint) -> Self {
		let (gpu_sum, gpu_count) = point.gpu.map_or((0.0, 0), |g| (f64::from(g), 1));
		Self {
			start_ts: bucket_start,
			count: 1,
			cpu_sum: f64::from(point.cpu),
			peak_cpu: point.cpu,
			peak_ts: point.ts,
			mem_used_sum: u128::from(point.memory_used),
			memory_total: point.memory_total,
			swap_used_sum: u128::from(point.swap_used),
			gpu_sum,
			gpu_count,
			net_rx_sum: u128::from(point.net_rx),
			net_tx_sum: u128::from(point.net_tx),
			disk_read_sum: u128::from(point.disk_read),
			disk_write_sum: u128::from(point.disk_write),
			pressure: point.pressure,
			top: point.top.clone(),
		}
	}

	fn fold(&mut self, point: &HistoryPoint) {
		self.count += 1;
		self.cpu_sum += f64::from(point.cpu);
		if point.cpu >= self.peak_cpu {
			self.peak_cpu = point.cpu;
			self.peak_ts = point.ts;
			self.top.clone_from(&point.top);
		}
		self.mem_used_sum += u128::from(point.memory_used);
		self.memory_total = point.memory_total;
		self.swap_used_sum += u128::from(point.swap_used);
		if let Some(g) = point.gpu {
			self.gpu_sum += f64::from(g);
			self.gpu_count += 1;
		}
		self.net_rx_sum += u128::from(point.net_rx);
		self.net_tx_sum += u128::from(point.net_tx);
		self.disk_read_sum += u128::from(point.disk_read);
		self.disk_write_sum += u128::from(point.disk_write);
		self.pressure = worse_pressure(self.pressure, point.pressure);
	}

	fn to_point(&self) -> HistoryPoint {
		let count = self.count.max(1);
		let count_u128 = u128::from(count);
		HistoryPoint {
			ts:           self.start_ts,
			cpu:          (self.cpu_sum / count as f64) as f32,
			memory_used:  (self.mem_used_sum / count_u128) as u64,
			memory_total: self.memory_total,
			swap_used:    (self.swap_used_sum / count_u128) as u64,
			gpu:          if self.gpu_count > 0 {
				Some((self.gpu_sum / self.gpu_count as f64) as f32)
			} else {
				None
			},
			net_rx:       (self.net_rx_sum / count_u128) as u64,
			net_tx:       (self.net_tx_sum / count_u128) as u64,
			disk_read:    (self.disk_read_sum / count_u128) as u64,
			disk_write:   (self.disk_write_sum / count_u128) as u64,
			pressure:     self.pressure,
			top:          self.top.clone(),
		}
	}
}

/// Three-tier ring buffer recording machine utilization history across the
/// lifetime of a process or daemon, plus per-process memory growth tracking.
#[derive(Clone, Debug, Default)]
pub struct History {
	/// High-resolution raw samples (cap 300).
	raw:      VecDeque<HistoryPoint>,
	/// Medium-resolution 30 s rolled-up buckets (cap 2880 = 24 h).
	medium:   VecDeque<Bucket>,
	/// Long-resolution 300 s rolled-up buckets (cap 2016 = 7 d).
	long:     VecDeque<Bucket>,
	/// Rolling resident memory samples (last 12) keyed by `(pid, born)`.
	proc_mem: HashMap<(u32, u64), VecDeque<u64>>,
}

impl History {
	/// Creates an empty history buffer.
	pub fn new() -> Self {
		Self::default()
	}

	/// Records `snap` at unix timestamp `ts` (seconds) into all three tiers and
	/// updates per-process rolling memory history.
	pub fn record(&mut self, ts: u64, snap: &Snapshot) {
		let point = point_from_snapshot(ts, snap);
		if self.raw.len() == RAW_CAP {
			self.raw.pop_front();
		}
		self.raw.push_back(point.clone());

		push_bucket(&mut self.medium, MEDIUM_BUCKET_SECS, MEDIUM_CAP, &point);
		push_bucket(&mut self.long, LONG_BUCKET_SECS, LONG_CAP, &point);

		let mut next_mem: HashMap<(u32, u64), VecDeque<u64>> =
			HashMap::with_capacity(snap.procs.len());
		for proc in &snap.procs {
			let key = (proc.pid, proc.born);
			let mut samples = self
				.proc_mem
				.remove(&key)
				.unwrap_or_else(|| VecDeque::with_capacity(MEM_TRACK_CAP));
			if samples.len() == MEM_TRACK_CAP {
				samples.pop_front();
			}
			samples.push_back(proc.memory);
			next_mem.insert(key, samples);
		}
		self.proc_mem = next_mem;
	}

	/// Returns a [`HistorySeries`] covering the last `window_secs` seconds,
	/// picking the appropriate resolution tier and extracting notable events.
	pub fn series(&self, window_secs: u64) -> HistorySeries {
		let Some(latest) = self.raw.back() else {
			return HistorySeries { window_secs, points: Vec::new(), events: Vec::new() };
		};
		let cutoff = latest.ts.saturating_sub(window_secs);
		// At faster sampling rates the raw ring can evict samples still
		// inside the requested window. Keep the full time span in that case.
		let truncated = self.raw.len() == RAW_CAP && self.raw[0].ts > cutoff;
		if window_secs <= RAW_WINDOW_MAX_SECS && !truncated {
			let points: Vec<HistoryPoint> = self
				.raw
				.iter()
				.filter(|p| p.ts >= cutoff)
				.cloned()
				.collect();
			let peaks: Vec<(u64, f32)> = points.iter().map(|p| (p.ts, p.cpu)).collect();
			let events = extract_events(&points, &peaks);
			return HistorySeries { window_secs, points, events };
		}

		let buckets = if window_secs <= MEDIUM_WINDOW_MAX_SECS {
			&self.medium
		} else {
			&self.long
		};
		let Some(latest_ts) = buckets.back().map(|b| b.start_ts) else {
			return HistorySeries { window_secs, points: Vec::new(), events: Vec::new() };
		};
		let cutoff = latest_ts.saturating_sub(window_secs);
		let mut points = Vec::new();
		let mut peaks = Vec::new();
		for bucket in buckets.iter().filter(|b| b.start_ts >= cutoff) {
			points.push(bucket.to_point());
			peaks.push((bucket.peak_ts, bucket.peak_cpu));
		}
		let events = extract_events(&points, &peaks);
		HistorySeries { window_secs, points, events }
	}

	/// Computes live processes exhibiting sustained resident memory growth.
	///
	/// A process is flagged (`mem_rising == true`) once at least 6 samples have
	/// been observed, its net growth is at least 32 MiB, its steps are
	/// predominantly upward, and either its relative growth is at least 20% or
	/// it climbed strictly monotonically by at least 64 MiB with zero drops.
	pub fn anomalies(&self) -> Vec<ProcAnomaly> {
		let mut out = Vec::new();
		for (&(pid, born), samples) in &self.proc_mem {
			if let Some(anomaly) = detect_mem_anomaly(pid, born, samples) {
				out.push(anomaly);
			}
		}
		out.sort_by(|a, b| {
			b.mem_delta
				.cmp(&a.mem_delta)
				.then_with(|| a.pid.cmp(&b.pid))
		});
		out
	}
}

/// Generates a deterministic, realistic [`HistorySeries`] for headless shots
/// and tests, anchored on [`crate::synthetic_snapshot`] at `seq`.
pub fn synthetic_series(seq: u64, window_secs: u64) -> HistorySeries {
	let snap = crate::synthetic::snapshot(seq.max(1));
	let end_ts = crate::synthetic::NOW + seq;
	let count: usize = if window_secs <= RAW_WINDOW_MAX_SECS {
		60
	} else if window_secs <= MEDIUM_WINDOW_MAX_SECS {
		72
	} else {
		84
	};
	let span = window_secs.max(count as u64);
	let step = (span / count as u64).max(1);
	let start_ts = end_ts.saturating_sub(step * (count as u64 - 1));

	let spike_idx = (count * 68) / 100;
	let pressure_idx = (count * 40) / 100;
	let base_mem = snap
		.totals
		.memory_used
		.saturating_sub(960 * crate::synthetic::MB);
	let mem_total = crate::synthetic::MEMORY;

	let own_name = crate::synthetic::own_name();
	let build_top = vec![
		TopProc {
			pid:    1290,
			name:   String::from("rustc"),
			cpu:    96.4,
			memory: 1_240 * crate::synthetic::MB,
		},
		TopProc {
			pid:    1291,
			name:   String::from("rustc"),
			cpu:    88.7,
			memory: 980 * crate::synthetic::MB,
		},
		TopProc {
			pid:    crate::synthetic::OWN,
			name:   String::from(own_name),
			cpu:    6.3,
			memory: 284 * crate::synthetic::MB,
		},
	];
	let steady_top = vec![
		TopProc {
			pid:    152,
			name:   String::from("WindowServer"),
			cpu:    7.8,
			memory: 512 * crate::synthetic::MB,
		},
		TopProc {
			pid:    crate::synthetic::OWN,
			name:   String::from(own_name),
			cpu:    6.3,
			memory: 284 * crate::synthetic::MB,
		},
		TopProc {
			pid:    650,
			name:   String::from("com.apple.WebKit.WebContent"),
			cpu:    4.6,
			memory: 812 * crate::synthetic::MB,
		},
	];

	let mut points = Vec::with_capacity(count);
	for i in 0..count {
		let ts = start_ts + step * i as u64;
		let wave = crate::synthetic::WAVE[(i + seq as usize) % crate::synthetic::WAVE.len()];
		let frac = i as f64 / (count.saturating_sub(1).max(1)) as f64;
		let is_spike = i >= spike_idx && i <= spike_idx + 2;
		let is_pressure = window_secs >= 300 && i >= pressure_idx && i <= pressure_idx + 1;

		let cpu = if i == spike_idx + 1 {
			87.5
		} else if is_spike {
			81.2
		} else {
			(28.0 * wave + (frac as f32) * 6.0).clamp(5.0, 72.0)
		};
		let memory_used = if is_pressure {
			(base_mem + (960.0 * frac) as u64 * crate::synthetic::MB + 1_200 * crate::synthetic::MB)
				.min(mem_total - 512 * crate::synthetic::MB)
		} else {
			base_mem + (960.0 * frac) as u64 * crate::synthetic::MB
		};
		let pressure = Some(if is_pressure {
			Pressure::Elevated
		} else {
			Pressure::Normal
		});
		let gpu = Some((19.5 * wave + if is_spike { 6.0 } else { 0.0 }).min(100.0));
		let net_rx = (165_000.0 * wave) as u64;
		let net_tx = (21_000.0 * wave) as u64;
		let disk_read = if is_spike {
			4_800_000
		} else {
			(3_200_000.0 * wave) as u64
		};
		let disk_write = if is_spike {
			5_400_000
		} else {
			(2_400_000.0 * wave) as u64
		};

		points.push(HistoryPoint {
			ts,
			cpu,
			memory_used,
			memory_total: mem_total,
			swap_used: snap.totals.swap_used,
			gpu,
			net_rx,
			net_tx,
			disk_read,
			disk_write,
			pressure,
			top: if is_spike {
				build_top.clone()
			} else {
				steady_top.clone()
			},
		});
	}

	let peaks: Vec<(u64, f32)> = points.iter().map(|p| (p.ts, p.cpu)).collect();
	let events = extract_events(&points, &peaks);
	HistorySeries { window_secs, points, events }
}

fn push_bucket(ring: &mut VecDeque<Bucket>, bucket_secs: u64, cap: usize, point: &HistoryPoint) {
	let bucket_start = (point.ts / bucket_secs) * bucket_secs;
	if let Some(last) = ring.back_mut() {
		if bucket_start == last.start_ts {
			last.fold(point);
			return;
		}
		if bucket_start < last.start_ts {
			return;
		}
	}
	if ring.len() == cap {
		ring.pop_front();
	}
	ring.push_back(Bucket::from_point(bucket_start, point));
}

fn point_from_snapshot(ts: u64, snap: &Snapshot) -> HistoryPoint {
	let mut disk_read = 0u64;
	let mut disk_write = 0u64;
	for proc in &snap.procs {
		disk_read = disk_read.saturating_add(proc.disk_read);
		disk_write = disk_write.saturating_add(proc.disk_write);
	}

	let mut ranked: Vec<usize> = (0..snap.procs.len()).collect();
	ranked.sort_by(|&a, &b| {
		let pa = &snap.procs[a];
		let pb = &snap.procs[b];
		pb.cpu
			.total_cmp(&pa.cpu)
			.then_with(|| pb.memory.cmp(&pa.memory))
			.then_with(|| pa.pid.cmp(&pb.pid))
	});
	let top = ranked
		.into_iter()
		.take(3)
		.map(|i| {
			let p = &snap.procs[i];
			TopProc { pid: p.pid, name: p.name.clone(), cpu: p.cpu, memory: p.memory }
		})
		.collect();

	HistoryPoint {
		ts,
		cpu: snap.totals.cpu,
		memory_used: snap.totals.memory_used,
		memory_total: snap.totals.memory_total,
		swap_used: snap.totals.swap_used,
		gpu: snap.totals.gpu,
		net_rx: snap.totals.net_rx,
		net_tx: snap.totals.net_tx,
		disk_read,
		disk_write,
		pressure: snap.totals.pressure,
		top,
	}
}

const fn pressure_rank(pressure: Option<Pressure>) -> u8 {
	match pressure {
		None => 0,
		Some(Pressure::Normal) => 1,
		Some(Pressure::Elevated) => 2,
		Some(Pressure::Critical) => 3,
	}
}

const fn worse_pressure(a: Option<Pressure>, b: Option<Pressure>) -> Option<Pressure> {
	if pressure_rank(b) > pressure_rank(a) {
		b
	} else {
		a
	}
}

fn detect_mem_anomaly(pid: u32, born: u64, samples: &VecDeque<u64>) -> Option<ProcAnomaly> {
	if samples.len() < MEM_ANOMALY_MIN_SAMPLES {
		return None;
	}
	let first = *samples.front()?;
	let last = *samples.back()?;
	let net_delta = last.saturating_sub(first);
	if net_delta < MEM_ANOMALY_MIN_BYTES {
		return None;
	}

	let total_steps = samples.len() - 1;
	let mut up_steps = 0usize;
	let mut down_steps = 0usize;
	for i in 0..total_steps {
		let a = samples[i];
		let b = samples[i + 1];
		if b > a {
			up_steps += 1;
		} else if b < a {
			down_steps += 1;
		}
	}
	// Require predominantly upward steps (at least 2/3 of steps rising).
	if up_steps <= down_steps || up_steps * 3 < total_steps * 2 {
		return None;
	}

	let relative_rise = first > 0 && net_delta.saturating_mul(5) >= first;
	let strictly_monotonic_climb =
		down_steps == 0 && up_steps == total_steps && net_delta >= MEM_ANOMALY_MONOTONIC_BYTES;
	if !(relative_rise || strictly_monotonic_climb) {
		return None;
	}

	Some(ProcAnomaly { pid, born, mem_rising: true, mem_delta: net_delta })
}

fn extract_events(points: &[HistoryPoint], cpu_peaks: &[(u64, f32)]) -> Vec<HistoryEvent> {
	let mut events = Vec::new();

	// 1. Coalesce consecutive CPU spike episodes (>= 80%).
	let mut cpu_run: Option<(u64, f32, Vec<TopProc>)> = None;
	for (point, &(peak_ts, peak_cpu)) in points.iter().zip(cpu_peaks.iter()) {
		let effective_cpu = peak_cpu.max(point.cpu);
		if effective_cpu >= CPU_SPIKE_THRESHOLD {
			match &mut cpu_run {
				Some((ts, best, top)) => {
					if effective_cpu > *best {
						*ts = peak_ts;
						*best = effective_cpu;
						top.clone_from(&point.top);
					}
				},
				None => {
					cpu_run = Some((peak_ts, effective_cpu, point.top.clone()));
				},
			}
		} else if let Some((ts, peak, top)) = cpu_run.take() {
			events.push(cpu_spike_event(ts, peak, top));
		}
	}
	if let Some((ts, peak, top)) = cpu_run.take() {
		events.push(cpu_spike_event(ts, peak, top));
	}

	// 2. Coalesce consecutive Elevated/Critical memory pressure episodes.
	let mut pressure_run: Option<(u64, Pressure, f32, Vec<TopProc>)> = None;
	for point in points {
		if let Some(p @ (Pressure::Elevated | Pressure::Critical)) = point.pressure {
			let pct = mem_percent(point.memory_used, point.memory_total);
			match &mut pressure_run {
				Some((ts, worst, best_pct, top)) => {
					let worse = pressure_rank(Some(p)) > pressure_rank(Some(*worst));
					if worse || (p == *worst && pct > *best_pct) {
						*ts = point.ts;
						*worst = p;
						*best_pct = pct;
						top.clone_from(&point.top);
					}
				},
				None => {
					pressure_run = Some((point.ts, p, pct, point.top.clone()));
				},
			}
		} else if let Some((ts, level, peak, top)) = pressure_run.take() {
			events.push(pressure_event(ts, level, peak, top));
		}
	}
	if let Some((ts, level, peak, top)) = pressure_run.take() {
		events.push(pressure_event(ts, level, peak, top));
	}

	// 3. Detect sharp one-step memory jumps.
	for pair in points.windows(2) {
		let prev = &pair[0];
		let curr = &pair[1];
		if curr.memory_total == 0 || curr.memory_used <= prev.memory_used {
			continue;
		}
		let delta = curr.memory_used - prev.memory_used;
		let frac = delta as f64 / curr.memory_total as f64;
		if delta >= MEM_JUMP_MIN_BYTES && frac >= MEM_JUMP_MIN_FRAC {
			let summary = if delta >= (1 << 30) {
				format!("Memory +{:.1} GiB", delta as f64 / (1u64 << 30) as f64)
			} else {
				format!("Memory +{} MiB", delta >> 20)
			};
			events.push(HistoryEvent {
				ts: curr.ts,
				kind: EventKind::MemoryJump,
				peak: (frac * 100.0) as f32,
				summary,
				top: curr.top.clone(),
			});
		}
	}

	events.sort_by(|a, b| {
		a.ts
			.cmp(&b.ts)
			.then_with(|| event_rank(a.kind).cmp(&event_rank(b.kind)))
	});
	events
}

const fn event_rank(kind: EventKind) -> u8 {
	match kind {
		EventKind::CpuSpike => 0,
		EventKind::MemoryPressure => 1,
		EventKind::MemoryJump => 2,
	}
}

fn mem_percent(used: u64, total: u64) -> f32 {
	if total == 0 {
		0.0
	} else {
		(used as f64 / total as f64 * 100.0) as f32
	}
}

fn cpu_spike_event(ts: u64, peak: f32, top: Vec<TopProc>) -> HistoryEvent {
	let summary = top
		.first()
		.map_or_else(|| format!("CPU {peak:.0}%"), |p| format!("CPU {peak:.0}% ({})", p.name));
	HistoryEvent { ts, kind: EventKind::CpuSpike, peak, summary, top }
}

fn pressure_event(ts: u64, level: Pressure, peak: f32, top: Vec<TopProc>) -> HistoryEvent {
	let label = match level {
		Pressure::Critical => "critical",
		Pressure::Elevated => "elevated",
		Pressure::Normal => "normal",
	};
	HistoryEvent {
		ts,
		kind: EventKind::MemoryPressure,
		peak,
		summary: format!("Memory pressure {label} ({peak:.0}%)"),
		top,
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use super::*;
	use crate::{Proc, State, Totals};

	fn make_snap(
		seq: u64,
		cpu: f32,
		mem_used: u64,
		pressure: Option<Pressure>,
		procs: Vec<Proc>,
	) -> Snapshot {
		Snapshot {
			seq,
			procs,
			totals: Totals {
				cpu,
				memory_used: mem_used,
				memory_total: 16 << 30,
				pressure,
				..Totals::default()
			},
			took: Duration::from_millis(1),
		}
	}

	fn make_proc(pid: u32, born: u64, name: &str, cpu: f32, memory: u64) -> Proc {
		Proc {
			pid,
			parent: Some(1),
			name: name.to_owned(),
			exe: None,
			cwd: None,
			cmd: Vec::new(),
			user: None,
			state: State::Running,
			cpu,
			memory,
			gpu: None,
			gpu_memory: None,
			disk_read: 0,
			disk_write: 0,
			threads: Some(1),
			started: 1_700_000_000,
			born,
		}
	}

	#[test]
	fn tiered_ring_buffers_cap_and_downsample_by_window() {
		let mut history = History::new();
		// Record 350 samples spaced 2 s apart (700 s total > RAW_CAP 300).
		for i in 0..350u64 {
			let ts = 1_700_000_000 + i * 2;
			let cpu = if i == 200 { 92.0 } else { 20.0 };
			let pressure = if i == 250 {
				Some(Pressure::Elevated)
			} else {
				Some(Pressure::Normal)
			};
			let snap = make_snap(i + 1, cpu, 8 << 30, pressure, vec![make_proc(
				42,
				99,
				"worker",
				cpu,
				200 << 20,
			)]);
			history.record(ts, &snap);
		}
		assert_eq!(history.raw.len(), RAW_CAP);
		assert!(history.medium.len() < history.raw.len());
		assert!(history.long.len() <= history.medium.len());

		// Short window uses high-res raw points.
		let short = history.series(300);
		assert_eq!(short.window_secs, 300);
		assert!(short.points.len() >= 150 && short.points.len() <= 152);
		assert!(
			short
				.events
				.iter()
				.any(|e| e.kind == EventKind::CpuSpike && e.peak >= 90.0)
		);
		assert!(
			short
				.events
				.iter()
				.any(|e| e.kind == EventKind::MemoryPressure)
		);

		// 1-hour window uses 30 s rolled-up buckets and preserves the peak CPU
		// spike.
		let hour = history.series(3600);
		assert_eq!(hour.points.len(), history.medium.len());
		assert!(
			hour
				.events
				.iter()
				.any(|e| e.kind == EventKind::CpuSpike && e.peak >= 90.0)
		);
		assert!(
			hour
				.events
				.iter()
				.any(|e| e.kind == EventKind::MemoryPressure)
		);

		// 7-day window uses 300 s rolled-up buckets.
		let week = history.series(7 * 86_400);
		assert_eq!(week.points.len(), history.long.len());
		assert!(week.events.iter().any(|e| e.kind == EventKind::CpuSpike));
	}

	#[test]
	fn a_ten_minute_window_keeps_early_spikes_at_fast_sampling_rates() {
		let mut history = History::new();
		for i in 0..=1200 {
			let cpu = if i == 120 { 98.0 } else { 15.0 };
			history.record(i / 2, &make_snap(i, cpu, 0, None, Vec::new()));
		}
		let series = history.series(600);
		assert_eq!(series.points.first().unwrap().ts, 0);
		assert_eq!(series.points.last().unwrap().ts, 600);
		assert!(
			series
				.events
				.iter()
				.any(|e| e.ts == 60 && e.kind == EventKind::CpuSpike)
		);
		assert!(history.series(120).events.is_empty());
	}

	#[test]
	fn detects_real_and_synthetic_memory_growth_anomalies() {
		// Real threshold: 100 MiB -> 136 MiB (+36 MiB, +36%, predominantly
		// upward) over 6 samples.
		let mut history = History::new();
		let leak_curve = [100u64, 108, 116, 115, 125, 136];
		let small_curve = [50u64, 54, 58, 62, 66, 70]; // +20 MiB (< 32 MiB) -> not flagged
		let flat_curve = [400u64, 405, 400, 405, 400, 405]; // oscillating -> not flagged
		let noisy_large = [1000u64, 1010, 1005, 1020, 1015, 1040]; // +40 MiB, +4%, drops -> not flagged

		for i in 0..6 {
			let snap = make_snap(i as u64 + 1, 15.0, 8 << 30, Some(Pressure::Normal), vec![
				make_proc(10, 100, "leaker", 5.0, leak_curve[i] << 20),
				make_proc(11, 101, "small", 1.0, small_curve[i] << 20),
				make_proc(12, 102, "flat", 1.0, flat_curve[i] << 20),
				make_proc(13, 103, "noisy_large", 1.0, noisy_large[i] << 20),
			]);
			history.record(1_700_000_000 + i as u64, &snap);
		}
		let anomalies = history.anomalies();
		assert_eq!(anomalies.len(), 1);
		assert_eq!(anomalies[0].pid, 10);
		assert_eq!(anomalies[0].born, 100);
		assert!(anomalies[0].mem_rising);
		assert_eq!(anomalies[0].mem_delta, 36 << 20);

		// Synthetic mode: `rustc` (1290, 1291) grows 16 MiB every sample; after
		// 6+ samples both are flagged and no constant-memory synthetic process is
		// flagged.
		let mut syn_hist = History::new();
		for seq in 1..=5u64 {
			syn_hist.record(crate::synthetic::NOW + seq, &crate::synthetic::snapshot(seq));
		}
		assert!(syn_hist.anomalies().is_empty(), "fewer than 6 samples never triggers");

		syn_hist.record(crate::synthetic::NOW + 6, &crate::synthetic::snapshot(6));
		let syn_anomalies = syn_hist.anomalies();
		let pids: Vec<u32> = syn_anomalies.iter().map(|a| a.pid).collect();
		assert_eq!(pids, vec![1290, 1291]);
		assert!(
			syn_anomalies
				.iter()
				.all(|a| a.mem_rising && a.mem_delta == 80 << 20)
		);
	}

	#[test]
	fn memory_jump_event_is_extracted() {
		let mut history = History::new();
		history.record(100, &make_snap(1, 10.0, 4 << 30, Some(Pressure::Normal), Vec::new()));
		history.record(102, &make_snap(2, 12.0, 6 << 30, Some(Pressure::Normal), Vec::new()));
		let series = history.series(60);
		assert!(
			series
				.events
				.iter()
				.any(|e| e.kind == EventKind::MemoryJump && e.ts == 102)
		);
	}

	#[test]
	fn synthetic_series_is_deterministic_and_populated() {
		let a = synthetic_series(3, 300);
		let b = synthetic_series(3, 300);
		assert_eq!(a, b);
		assert_eq!(a.window_secs, 300);
		assert!(!a.points.is_empty());
		assert!(a.points.windows(2).all(|w| w[0].ts < w[1].ts));
		assert!(a.events.iter().any(|e| e.kind == EventKind::CpuSpike));
		assert!(a.events.iter().any(|e| e.kind == EventKind::MemoryPressure));
	}
}
