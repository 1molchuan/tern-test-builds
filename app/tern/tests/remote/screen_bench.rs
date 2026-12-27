//! Run alone with --ignored --nocapture. The viewer owns the UDP shim.
//! Times are microseconds on one host. Only visibly echoed inputs count.
use std::{collections::BTreeMap, io::Write as _, num::NonZeroU32};

use stencil_net::testing::shim::{Fault, Shim};
use stencil_screen::{
	Layer,
	bench::{self, mark, now},
	proto::{Codec, Event, Open, Quality, Request},
};
use tern::daemon::client::ScreenSession;

use super::*;

#[test]
#[ignore = "real QUIC, hardware video, and wall clock sampling"]
fn remote_screen_benchmark() {
	for (name, codec, kbps, delay, loss) in [
		("editor", Codec::Lossless, 0, 0, 0),
		("tiles", Codec::Jpeg, 0, 0, 0),
		("video", Codec::H264, 0, 0, 0),
		("capped", Codec::H264, 4000, 0, 0),
		("delay", Codec::H264, 0, 20, 0),
		("loss", Codec::H264, 0, 20, 1),
	] {
		run(name, Quality { codec, bitrate: NonZeroU32::new(kbps), ..Quality::LOSSY }, delay, loss);
	}
}

#[expect(deprecated, reason = "libc exposes the Mach tick conversion without another dependency")]
fn cpu(pid: u32) -> Duration {
	let mut scale = libc::mach_timebase_info { numer: 0, denom: 0 };
	// SAFETY: plain integer record initialized before use.
	let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
	// SAFETY: both output pointers refer to writable records of the requested
	// version.
	unsafe {
		assert_eq!(libc::mach_timebase_info(&raw mut scale), 0);
		assert_eq!(
			libc::proc_pid_rusage(
				pid.try_into().unwrap(),
				libc::RUSAGE_INFO_V4,
				(&raw mut usage).cast()
			),
			0
		);
	}
	Duration::from_nanos(
		(usage.ri_user_time + usage.ri_system_time) * u64::from(scale.numer) / u64::from(scale.denom),
	)
}

fn drain(session: &ScreenSession, quality: Quality) -> Option<u64> {
	while let Some(event) = session.try_recv() {
		match event {
			Event::Failed(failure) => panic!("{failure:?}"),
			Event::Host { codecs, .. } if quality.codec == Codec::H264 => {
				assert!(codecs.contains(&Codec::H264) && stencil_screen::video_supported());
				session.send(Request::Quality(quality));
			},
			_ => {},
		}
	}
	let mut tag = 0;
	let mut video = false;
	let start = now();
	let seq = session.mirror().drain_layers(|_, layer| match layer {
		Layer::Pixels(region) => {
			let r = region.rect;
			if r.y == 0 && r.x + r.width > 1216 && r.x <= 1216 {
				let p = &region.pixels[(1216 - r.x) as usize * 4..];
				if p[2] == 77 {
					tag = u16::from_le_bytes([p[0], p[1]]);
				}
			}
		},
		Layer::Video(surface) => video = surface.is_some(),
	})?;
	if seq == 0 {
		return None;
	}
	let elapsed = now() - start;
	mark("shown", seq, usize::from(tag));
	mark("drain", seq, elapsed as usize);
	if video {
		mark("surface", seq, 1);
	}
	session.send(Request::Ack(seq));
	Some(seq)
}

fn run(name: &str, quality: Quality, delay: u64, loss: u8) {
	let (_tmp, dir) = scratch();
	let log = dir.join("trace");
	let keyfile = dir.join("id_me");
	authorize(&dir, &[&key(&keyfile)]);
	let server = serve_env(&dir, 0, &["--relay", "none"], &[
		("STENCIL_SCREEN_SOURCE", "synthetic"),
		("STENCIL_SCREEN_BENCH", log.to_str().unwrap()),
	]);
	let runtime = tokio::runtime::Runtime::new().unwrap();
	let shim = runtime
		.block_on(Shim::start(([127, 0, 0, 1], server.port).into()))
		.unwrap();
	let spec = HostSpec { host: "127.0.0.1".into(), port: shim.addr().port(), user: None };
	KnownHosts::at(dir.join("known_hosts"))
		.trust(&spec.authority(), &server.fingerprint)
		.unwrap();
	let (client, _) = connect_with(&spec, &options(&dir, &keyfile)).unwrap();
	shim.set_latency(Duration::from_millis(delay));
	bench::viewer(Some(&log));
	let session = client.screen_session();
	let opened = Instant::now();
	let initial = if quality.codec == Codec::H264 {
		Quality { codec: Codec::Jpeg, ..quality }
	} else {
		quality
	};
	session.send(Request::Open(Open {
		quality: initial,
		audio: NonZeroU32::new(96),
		..Open::default()
	}));
	while drain(&session, quality).is_none() {
		assert!(opened.elapsed() < WAIT, "first frame");
		thread::sleep(Duration::from_millis(1));
	}
	let first = opened.elapsed();
	let daemon = read(&log).iter().find(|r| r.stage == "host").unwrap().value;
	let host = || cpu(daemon.try_into().unwrap()) + cpu(server.child.id());
	let viewer = || cpu(std::process::id());
	let mut id = 0u16;
	let mut next = Instant::now();
	let mut tick = || {
		if Instant::now() >= next {
			next += Duration::from_micros(16667);
			id += 1;
			mark("send", id.into(), 0);
			session.send(Request::Wheel {
				x:     100.,
				y:     200.,
				dx:    if name == "editor" { 0. } else { 1. },
				dy:    f32::from(id),
				lines: false,
				mods:  Default::default(),
			});
		}
		let frame = drain(&session, quality);
		thread::sleep(Duration::from_micros(500));
		frame
	};
	for _ in 0..8 {
		while tick().is_none() {
			assert!(opened.elapsed() < WAIT, "warmup {name}");
		}
	}
	shim.set(Fault::Drop(loss));
	let before = shim.bytes();
	let (h, v) = (host(), viewer());
	let start = now();
	let clock = Instant::now();
	while clock.elapsed() < Duration::from_secs(5) {
		tick();
	}
	let elapsed = clock.elapsed().as_secs_f64();
	let end = now();
	let after = shim.bytes();
	let percent = |cpu: Duration| (1000. * cpu.as_secs_f64() / elapsed).round() / 10.;
	let mut result = serde_json::json!({
		  "case": name,
		  "first_ms": first.as_millis(),
		  "elapsed_s": elapsed,
		  "host_cpu_pct": percent(host().checked_sub(h).unwrap()),
		  "viewer_shim_cpu_pct": percent(viewer().checked_sub(v).unwrap()),
		  "udp_up": after.0 - before.0,
		  "udp_down": after.1 - before.1,
		  "drops": shim.dropped()
	});
	session.send(Request::Close);
	bench::viewer(None);
	client.detach();
	let rows = read(&log);
	summarize(&rows, start, end, &mut result);
	writeln!(std::io::stdout().lock(), "{result}").unwrap();
	if quality.codec == Codec::H264 {
		assert_ne!(result["video"], 0, "no H.264 frames");
		assert_ne!(result["surface"], 0, "no display surfaces");
	}
	if name == "capped" {
		// Include the initial desktop and leave room for a cold hardware start.
		assert!(result["largest_pre_video_reply"].as_u64().unwrap() < 512 * 1024);
		assert!(result["first_surface_ms"].as_u64().unwrap() < 2000);
	}
}

struct Row {
	at:    u64,
	stage: String,
	seq:   u64,
	value: u64,
}

fn read(path: &Path) -> Vec<Row> {
	BufReader::new(std::fs::File::open(path).unwrap())
		.lines()
		.map(|line| {
			let line = line.unwrap();
			let mut fields = line.split_ascii_whitespace();
			let mut field = || fields.next().unwrap();
			Row {
				at:    field().parse().unwrap(),
				stage: field().to_owned(),
				seq:   field().parse().unwrap(),
				value: field().parse().unwrap(),
			}
		})
		.collect()
}

fn summarize(rows: &[Row], start: u64, end: u64, out: &mut serde_json::Value) {
	let during = |stage: &str| {
		rows
			.iter()
			.filter(|r| r.stage == stage && (start..end).contains(&r.at))
			.collect::<Vec<_>>()
	};
	for stage in ["send", "input", "opus", "audio", "video", "surface", "receive", "shown", "submit"]
	{
		out[stage] = during(stage).len().into();
	}
	let sum = |stage| during(stage).iter().map(|r| r.value).sum::<u64>();
	out["reply_bytes"] = sum("receive").into();
	let proxy = during("proxy");
	if let (Some(first), Some(last)) = (proxy.first(), proxy.last()) {
		out["quic_lost"] = (last.value - first.value).into();
	}
	out["min_cwnd"] = during("cwnd").iter().map(|r| r.value).min().into();
	out["max_frame_wire"] = during("written").iter().map(|r| r.value).max().into();
	out["peak_flight"] = during("publish").iter().map(|r| r.value).max().into();
	out["peak_bytes_before_encode"] = during("encode").iter().map(|r| r.value).max().into();
	if let Some(surface) = rows.iter().find(|r| r.stage == "surface") {
		let motion = rows.iter().find(|r| r.stage == "send").unwrap();
		out["first_surface_ms"] = ((surface.at - motion.at) / 1000).into();
		// A large lossless candidate can consume seconds of pacing before
		// the first hardware frame. Keep the transition separate from steady
		// state.
		let largest = rows
			.iter()
			.filter(|r| r.stage == "receive" && r.seq < surface.seq)
			.max_by_key(|r| r.value)
			.unwrap();
		out["largest_pre_video_reply"] = largest.value.into();
		let published = |seq| {
			rows
				.iter()
				.find(|r| r.stage == "publish" && r.seq == seq)
				.unwrap()
				.at
		};
		out["next_publish_ms"] =
			((published(largest.seq + 1) - published(largest.seq)) / 1000).into();
	}
	out["blocked_ready"] = sum("ready").into();
	out["full_at_ack"] = sum("ack").into();
	let shown = during("shown");
	let frames = u32::try_from(shown.len()).unwrap();
	assert!(frames > 0 && sum("receive") > 0);
	out["fps"] = (f64::from(frames) / out["elapsed_s"].as_f64().unwrap()).into();
	let mut times = BTreeMap::new();
	for row in rows {
		times.insert((row.stage.as_str(), row.seq), row.at);
	}
	let mut samples: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
	for packet in during("audio") {
		if let Some(sent) = times.get(&("opus", packet.seq)) {
			samples.entry("audio").or_default().push(packet.at - sent);
		}
	}
	for row in shown {
		let id = row.value;
		let seq = row.seq;
		for (label, a, b) in [
			("echo", ("send", id), ("shown", seq)),
			("uplink", ("send", id), ("wheel", id)),
			("source", ("wheel", id), ("capture", id)),
			("wait", ("capture", id), ("encode", seq)),
			("encode", ("encode", seq), ("ready", seq)),
			("async", ("submit", seq), ("ready", seq)),
			("hold", ("ready", seq), ("publish", seq)),
			("transport", ("publish", seq), ("receive", seq)),
			("ipc", ("publish", seq), ("proxy", seq)),
			("remote", ("proxy", seq), ("receive", seq)),
			("writer", ("proxy", seq), ("written", seq)),
			("downstream", ("written", seq), ("receive", seq)),
			("queue", ("receive", seq), ("decode", seq)),
			("decode", ("decode", seq), ("prepared", seq)),
			("commit", ("prepared", seq), ("commit", seq)),
			("window", ("commit", seq), ("shown", seq)),
			("credit", ("publish", seq), ("ack", seq)),
		] {
			if let (Some(x), Some(y)) = (times.get(&a), times.get(&b))
				&& y >= x
			{
				samples.entry(label).or_default().push(y - x);
			}
		}
	}
	samples.insert("drain", during("drain").iter().map(|r| r.value).collect());
	assert!(!samples["echo"].is_empty());
	assert!(out["input"].as_u64().unwrap() > 0 && out["audio"].as_u64().unwrap() > 0);
	for (name, mut values) in samples {
		values.sort_unstable();
		let percentile = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
		out["us"][name] = serde_json::json!([percentile(50), percentile(95), values.len()]);
	}
}
