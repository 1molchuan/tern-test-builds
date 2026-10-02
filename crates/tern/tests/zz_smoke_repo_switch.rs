//! Throwaway smoke: switching between two tabs in different checkouts.

use std::{path::Path, process::Command, time::Instant};

use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport};

fn git(dir: &Path, args: &[&str]) {
	let ok = Command::new("git")
		.args(args)
		.current_dir(dir)
		.env("GIT_AUTHOR_NAME", "a")
		.env("GIT_AUTHOR_EMAIL", "a@b")
		.env("GIT_COMMITTER_NAME", "a")
		.env("GIT_COMMITTER_EMAIL", "a@b")
		.output()
		.expect("git runs")
		.status
		.success();
	assert!(ok, "git {args:?}");
}

fn repo(dir: &Path) {
	std::fs::create_dir_all(dir).unwrap();
	git(dir, &["init", "-q", "-b", "main"]);
	std::fs::write(dir.join("f.txt"), "x").unwrap();
	git(dir, &["add", "."]);
	git(dir, &["commit", "-qm", "one"]);
	for i in 0..60 {
		git(dir, &["branch", &format!("feature/b{i}")]);
		git(dir, &["tag", &format!("v0.{i}")]);
	}
}

fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

fn opened(log: &Path) -> (usize, usize) {
	stencil_trace::flush();
	let mut text = String::new();
	for entry in std::fs::read_dir(log).into_iter().flatten().flatten() {
		text.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
	}
	(text.matches("repository opened").count(), text.matches("repository closed").count())
}

fn switches(session: &mut Session<Tern>, log: &Path, label: &str) {
	let before = opened(log);
	let mut cpu = Vec::new();
	let mut wall = Vec::new();
	for i in 0..12 {
		run(session, "run \"true\"");
		run(session, "perf mark");
		let start = Instant::now();
		run(session, if i % 2 == 0 { "tab prev" } else { "tab next" });
		wall.push(start.elapsed().as_secs_f64() * 1000.0);
		let since = run(session, "perf since").expect("perf since");
		cpu.push(since["settled"]["thread"].as_f64().unwrap_or(f64::NAN));
		// Let background reads land (snapshots, prefs) and render.
		run(session, "wait 300");
	}
	let after = opened(log);
	let max = |v: &[f64]| v.iter().copied().fold(0.0_f64, f64::max);
	let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
	eprintln!(
		"SMOKE {label}: 12 switches, repositories opened +{} closed +{}, switch call wall mean \
		 {:.1} ms max {:.1} ms, settled-frame thread CPU mean {:.2} ms max {:.2} ms",
		after.0 - before.0,
		after.1 - before.1,
		mean(&wall),
		max(&wall),
		mean(&cpu),
		max(&cpu),
	);
}

#[test]
fn smoke() {
	let root = std::env::temp_dir().join(format!("stencil-smoke-{}", std::process::id()));
	let (home, a, b, log) = (root.join("home"), root.join("a"), root.join("b"), root.join("logs"));
	std::fs::create_dir_all(&home).unwrap();
	repo(&a);
	repo(&b);
	unsafe {
		std::env::set_var("HOME", &home);
		std::env::remove_var("ZDOTDIR");
		std::env::set_var("STENCIL_LOG_DIR", &log);
		std::env::set_var("STENCIL_LOG", "warn,stencil=info");
	}
	stencil_trace::init(stencil_trace::Config::new("Smoke", "smoke"));
	let args = vec![String::from("--dir"), a.to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("boot");
	session.set_perf(true);
	let viewport = Viewport { width: 1400.0, height: 900.0, scale: 1.0 };
	session.open("smoke", root.join("out"), viewport, false, "").expect("open");
	for line in ["reduce-motion on", "window-focus off", "ready", "git-read", "files show"] {
		run(&mut session, line);
	}
	run(&mut session, "tab new");
	run(&mut session, "ready");
	run(&mut session, &format!("run \"cd {}\"", b.display()));
	run(&mut session, "git-read");
	run(&mut session, "wait 500");
	eprintln!("SMOKE setup: opened/closed so far {:?}", opened(&log));

	switches(&mut session, &log, "Files pane on Files tab");

	run(&mut session, "click \".ft-t[aria-label=Refs]\"");
	run(&mut session, "wait 1000");
	switches(&mut session, &log, "Files pane on Refs tab");

	run(&mut session, "click \".ft-t[aria-label=Files]\"");
	run(&mut session, "prefs appearance");
	run(&mut session, "wait 500");
	switches(&mut session, &log, "Settings open on Appearance");

	run(&mut session, "prefs search \"git\"");
	run(&mut session, "wait 1000");
	switches(&mut session, &log, "Settings searching \"git\"");

	let state = run(&mut session, "state").expect("state");
	eprintln!("SMOKE prefs state: {}", state["prefs"]);
}
