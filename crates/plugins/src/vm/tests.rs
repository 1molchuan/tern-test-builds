use std::{
	fs,
	sync::atomic::{AtomicUsize, Ordering},
	thread,
};

use mlua::Value;
use stencil_thread::{Builder, Qos};

use super::*;
use crate::manifest::{Manifest, Package};

struct Fixture {
	tmp:   tempfile::TempDir,
	dir:   PathBuf,
	vm:    Vm,
	/// Read only by the process test, which runs `sh` (Unix).
	#[cfg(unix)]
	wakes: Arc<AtomicUsize>,
}

fn fixture(files: &[(&str, &str)]) -> Fixture {
	fixture_profile(files, Profile::Plugin)
}

fn fixture_profile(files: &[(&str, &str)], profile: Profile) -> Fixture {
	fixture_on(files, profile, Clock::default())
}

/// A fixture whose timers read `clock`.
fn fixture_on(files: &[(&str, &str)], profile: Profile, clock: Clock) -> Fixture {
	let tmp = tempfile::tempdir().unwrap();
	let dir = tmp.path().join("plugin");
	fs::create_dir_all(&dir).unwrap();
	for (name, text) in files {
		let path = dir.join(name);
		fs::create_dir_all(path.parent().unwrap()).unwrap();
		fs::write(path, text).unwrap();
	}
	let package = Package {
		dir:      dir.clone(),
		manifest: Manifest {
			schema: 1,
			id: "test".into(),
			name: "Test".into(),
			version: "1".into(),
			host: Some("host.luau".into()),
			..Manifest::default()
		},
		css:      String::new(),
	};
	let wakes = Arc::new(AtomicUsize::new(0));
	let counter = Arc::clone(&wakes);
	let vm = Vm::new(Setup {
		context: Context::Host,
		owner: Owner::from(&package),
		profile,
		data: tmp.path().join("data/test"),
		wake: Wake::new(move || {
			counter.fetch_add(1, Ordering::SeqCst);
		}),
		clock,
	})
	.unwrap();
	Fixture {
		tmp,
		dir,
		vm,
		#[cfg(unix)]
		wakes,
	}
}

/// Budget of calls a test needs to finish: a tight one would trip on a
/// loaded run.
const BUDGET: Duration = Duration::from_secs(10);

fn eval<R: mlua::FromLuaMulti>(vm: &Vm, code: &str) -> Result<R, Failure> {
	vm.call("test", Duration::from_secs(5), |lua| lua.load(code).set_name("=test").eval::<R>())
}

/// Runs `code` as a chunk of the plugin directory (so `require` resolves).
fn run(f: &Fixture, code: &str) -> Result<(), String> {
	let entry = f.dir.join("host.luau");
	fs::write(&entry, code).unwrap();
	f.vm.run(&entry)
}

#[test]
fn sandbox_and_require() {
	let f = fixture(&[
		("lib/util.luau", "return { answer = 42 }"),
		("mod.luau", "return require('./lib/util').answer + 1"),
	]);
	assert_eq!(f.vm.api().get::<String>("context").unwrap(), "host");
	run(
		&f,
		r#"
		assert(io == nil, "io")
		assert(os.execute == nil, "os.execute")
		assert(require("tern") == tern, "tern")
		assert(require("./mod") == 43, "relative module")
		assert(tern.plugin.id == "test")
		print("hello from the test plugin")
		local ok, err = pcall(require, "../x")
		assert(not ok, "escaped the plugin directory")
		ok = pcall(require, "./missing")
		assert(not ok, "missing module")
		escaped = tostring(err)
		"#,
	)
	.unwrap();
	let escaped: String = eval(&f.vm, "return escaped").unwrap();
	assert!(!escaped.is_empty());
	// Builtin libraries are read-only.
	assert!(eval::<()>(&f.vm, "string.upper = nil").is_err());
}

#[test]
fn budget_trips_and_disables() {
	let f = fixture(&[]);
	let failure = f
		.vm
		.call("spin", Duration::from_millis(50), |lua| lua.load("while true do end").exec())
		.unwrap_err();
	assert!(failure.tripped, "{failure:?}");
	assert!(failure.message.contains("tern: spin exceeded 50 ms"), "{failure:?}");
	assert_eq!(failure.toast("Test").0, "Plugin Test: spin failed");

	let again = f
		.vm
		.call("spin", Duration::from_millis(50), |_| Ok(()))
		.unwrap_err();
	assert!(again.disabled && !again.tripped, "{again:?}");
	// Other hooks still run, and a caught trip doesn't keep looping.
	assert_eq!(eval::<i32>(&f.vm, "return 1 + 1").unwrap(), 2);
	let caught = f.vm.call("pcall", Duration::from_millis(30), |lua| {
		lua.load("while true do pcall(function() while true do end end) end")
			.exec()
	});
	assert!(caught.unwrap_err().tripped);
}

#[test]
fn a_tripped_hook_pauses_with_backoff_and_resumes() {
	let f = fixture(&[]);
	let spin = |f: &Fixture| {
		f.vm
			.call("spin", Duration::from_millis(10), |lua| lua.load("while true do end").exec())
	};
	let end_pause = |f: &Fixture| {
		f.vm
			.state
			.paused
			.borrow_mut()
			.get_mut("spin")
			.expect("paused")
			.until = Instant::now();
	};
	assert!(spin(&f).unwrap_err().tripped);
	assert!(matches!(&f.vm.notices()[..], [Notice::Paused { hook, ms: 10, paused_for }]
			if hook == "spin" && *paused_for == FIRST_PAUSE));
	assert_eq!(f.vm.paused(), ["spin"]);
	let skipped = f.vm.call("spin", BUDGET, |_| Ok(())).unwrap_err();
	assert!(skipped.disabled && !skipped.tripped, "{skipped:?}");
	// The pause ends: the hook runs again, and that is told once.
	end_pause(&f);
	assert_eq!(f.vm.notices(), [Notice::Resumed { hook: String::from("spin") }]);
	assert!(f.vm.notices().is_empty());
	assert!(f.vm.paused().is_empty());
	assert!(f.vm.call("spin", BUDGET, |_| Ok(())).is_ok());
	// Tripping again soon doubles the pause, up to the longest.
	assert!(spin(&f).unwrap_err().tripped);
	assert!(
		matches!(&f.vm.notices()[..], [Notice::Paused { paused_for, .. }] if *paused_for == FIRST_PAUSE * 2)
	);
	for _ in 0..10 {
		end_pause(&f);
		let _ = f.vm.notices();
		assert!(spin(&f).unwrap_err().tripped);
	}
	assert!(
		matches!(f.vm.notices().last(), Some(Notice::Paused { paused_for, .. }) if *paused_for == MOST_PAUSE)
	);
	// A trip long after the last pause ended starts over.
	if let Some(long_ago) = Instant::now().checked_sub(CLEAN_RUN + Duration::from_secs(1)) {
		f.vm
			.state
			.paused
			.borrow_mut()
			.get_mut("spin")
			.expect("paused")
			.until = long_ago;
		let _ = f.vm.notices();
		assert!(spin(&f).unwrap_err().tripped);
		assert!(
			matches!(&f.vm.notices()[..], [Notice::Paused { paused_for, .. }] if *paused_for == FIRST_PAUSE)
		);
	}
}

#[test]
fn native_calls_do_not_count_against_the_budget_but_end_at_the_wall_limit() {
	let f = fixture(&[]);
	let nap = || {
		f.vm
			.lua
			.create_function(|_, ()| {
				thread::sleep(Duration::from_millis(30));
				Ok(())
			})
			.unwrap()
	};
	// A slow native call, even the last one, leaves the Lua budget alone.
	let ran = f.vm.call("slow", Duration::from_millis(50), |lua| {
		lua.load("local nap = ...; nap(); nap(); return 1")
			.call::<i32>(nap())
	});
	assert_eq!(ran.unwrap(), 1);
	// A loop of them still ends, at ten budgets of wall time.
	let failure = f
		.vm
		.call("loop", Duration::from_millis(20), |lua| {
			lua.load("local nap = ...; while true do nap() end")
				.call::<()>(nap())
		})
		.unwrap_err();
	assert!(failure.tripped, "{failure:?}");
	assert!(
		failure
			.message
			.contains("tern: loop exceeded 200 ms, native calls included"),
		"{failure:?}"
	);
}

#[test]
fn nested_calls_keep_the_outer_deadline() {
	let f = fixture(&[]);
	let failure = f
		.vm
		.call("outer", Duration::from_millis(50), |_| {
			let inner = f
				.vm
				.call("inner", Duration::from_secs(5), |lua| lua.load("while true do end").exec());
			let inner = inner.unwrap_err();
			assert!(!inner.tripped);
			assert!(inner.message.contains("outer exceeded"), "{inner:?}");
			Err::<(), _>(mlua::Error::runtime(inner.message))
		})
		.unwrap_err();
	assert!(failure.tripped);
	assert!(f.vm.call("inner", BUDGET, |_| Ok(())).is_ok());
}

#[test]
fn memory_limit() {
	let f = fixture(&[]);
	let failure = eval::<()>(&f.vm, "local s = string.rep('x', 1e9)").unwrap_err();
	assert!(!failure.tripped);
	assert!(failure.message.to_lowercase().contains("memory"), "{failure:?}");
	assert_eq!(eval::<i32>(&f.vm, "return #string.rep('x', 10)").unwrap(), 10);
}

#[test]
fn json_empties_and_arrays() {
	let f = fixture(&[]);
	let encode =
		|code: &str| eval::<String>(&f.vm, &format!("return tern.json.encode({code})")).unwrap();
	assert_eq!(encode("{}"), "{}");
	assert_eq!(encode("tern.json.array({})"), "[]");
	assert_eq!(encode("tern.json.array()"), "[]");
	assert_eq!(encode("tern.json.decode('[]')"), "[]");
	assert_eq!(encode("tern.json.decode('{\"a\":[],\"b\":{}}')"), r#"{"a":[],"b":{}}"#);
	assert_eq!(encode("tern.json.decode('[1,null,3]')"), "[1,null,3]");
	assert_eq!(encode("{1, 2, 3}"), "[1,2,3]");
	assert_eq!(encode("{[1] = 'a', [3] = 'c'}"), r#"{"1":"a","3":"c"}"#);
	assert_eq!(encode("{1, x = 2}"), r#"{"1":1,"x":2}"#);
	assert_eq!(encode("{n = 1.5, i = 2, big = 2^40}"), r#"{"big":1099511627776,"i":2,"n":1.5}"#);
	assert_eq!(encode("tern.json.null"), "null");
	assert!(eval::<String>(&f.vm, "local t = {}; t.t = t; return tern.json.encode(t)").is_err());
	assert!(eval::<String>(&f.vm, "return tern.json.encode({f = print})").is_err());
	assert!(eval::<Value>(&f.vm, "return tern.json.decode('{')").is_err());
	let decoded: bool = eval(
		&f.vm,
		"local v = tern.json.decode('{\"a\":null,\"b\":1}'); return v.a == nil and v.b == 1",
	)
	.unwrap();
	assert!(decoded);
}

#[test]
fn a_paused_hooks_due_callbacks_wait_for_the_pause_to_end() {
	let f = fixture(&[]);
	run(&f, "tern.timer(0, function() end)").unwrap();
	f.vm.pause("timer", Duration::from_millis(50));
	assert!(f.vm.ready().is_empty(), "held while paused");
	assert!(f.vm.ready().is_empty(), "still held, not dropped");
	f.vm
		.state
		.paused
		.borrow_mut()
		.get_mut("timer")
		.expect("paused")
		.until = Instant::now();
	let ready = f.vm.ready();
	assert_eq!(ready.len(), 1);
	assert_eq!(ready[0].hook, "timer");
}

#[test]
fn callbacks_due_in_a_round_wait_when_their_hook_pauses_mid_round() {
	let f = fixture(&[]);
	run(
		&f,
		r#"
		fired = {}
		tern.timer(0, function() table.insert(fired, "a") end)
		tern.timer(0, function() table.insert(fired, "b") end)
		tern.timer(0, function() table.insert(fired, "c") end)
		"#,
	)
	.unwrap();
	let round = f.vm.ready();
	assert_eq!(round.len(), 3);
	for (i, r) in round.into_iter().enumerate() {
		let Some(r) = f.vm.unpaused(r) else { continue };
		f.vm
			.call(r.hook, BUDGET, |_| r.func.call::<()>(MultiValue::from_vec(r.args)))
			.unwrap();
		if i == 0 {
			f.vm.pause("timer", Duration::from_millis(50));
		}
	}
	assert_eq!(eval::<String>(&f.vm, "return table.concat(fired, ',')").unwrap(), "a");
	assert!(f.vm.ready().is_empty(), "held while paused");
	f.vm
		.state
		.paused
		.borrow_mut()
		.get_mut("timer")
		.expect("paused")
		.until = Instant::now();
	for r in f.vm.ready() {
		let r = f.vm.unpaused(r).expect("pause ended");
		f.vm
			.call(r.hook, BUDGET, |_| r.func.call::<()>(MultiValue::from_vec(r.args)))
			.unwrap();
	}
	assert_eq!(eval::<String>(&f.vm, "return table.concat(fired, ',')").unwrap(), "a,b,c");
}

#[test]
fn timer_delays_past_the_clock_raise_and_negative_ones_fire_at_once() {
	let f = fixture(&[]);
	for ms in ["math.huge", "-math.huge", "0/0", "1e300"] {
		assert!(run(&f, &format!("tern.timer({ms}, function() end)")).is_err(), "{ms}");
	}
	assert!(f.vm.next_deadline().is_none(), "nothing scheduled");
	run(&f, "tern.timer(-5, function() end)").unwrap();
	assert_eq!(f.vm.ready().len(), 1);
}

/// On a manual clock timers and sleeps come due only as the clock moves:
/// none before its deadline, the due ones in due order whatever order they
/// were set in, and `tern.now` reads the clock.
#[test]
fn a_manual_clock_fires_due_timers_in_order_and_none_early() {
	let clock = Clock::manual();
	let f = fixture_on(&[], Profile::Plugin, clock.clone());
	run(
		&f,
		r#"
		fired = {}
		tern.timer(300, function() table.insert(fired, "c") end)
		tern.timer(100, function() table.insert(fired, "a") end)
		tern.timer(200, function() table.insert(fired, "b") end)
		tern.timer(1000, function() table.insert(fired, "late") end)
		tern.sleep(150):next(function() table.insert(fired, "slept@" .. tern.now()) end)
		"#,
	)
	.unwrap();
	let step = |ms: f64| {
		clock.set(ms);
		for r in f.vm.ready() {
			let r = f.vm.unpaused(r).expect("nothing paused");
			f.vm
				.call(r.hook, BUDGET, |_| r.func.call::<()>(MultiValue::from_vec(r.args)))
				.unwrap();
		}
		eval::<String>(&f.vm, "return table.concat(fired, ',')").unwrap()
	};
	assert_eq!(step(0.0), "", "nothing is due at the start");
	assert_eq!(step(99.0), "", "not before the first deadline");
	assert_eq!(step(250.0), "a,b,slept@250");
	assert_eq!(eval::<i64>(&f.vm, "return tern.now()").unwrap(), 250);
	assert!(
		f.vm
			.next_deadline()
			.is_some_and(|due| due > clock.now() && due < clock.now() + Duration::from_millis(51)),
		"`c` is next"
	);
	assert_eq!(step(999.0), "a,b,slept@250,c");
	assert_eq!(step(1000.0), "a,b,slept@250,c,late");
	assert!(f.vm.next_deadline().is_none());
}

#[test]
fn timers_surface_through_ready() {
	let f = fixture(&[]);
	run(
		&f,
		r#"
		fired = {}
		tern.timer(0, function() table.insert(fired, "a") end)
		local cancelled = tern.timer(0, function() table.insert(fired, "x") end)
		cancelled:cancel()
		tern.timer(60000, function() table.insert(fired, "late") end)
		"#,
	)
	.unwrap();
	assert!(f.vm.next_deadline().is_some());
	let ready = f.vm.ready();
	assert_eq!(ready.len(), 1);
	for r in ready {
		assert_eq!(r.hook, "timer");
		f.vm
			.call(r.hook, BUDGET, |_| r.func.call::<()>(MultiValue::from_vec(r.args)))
			.unwrap();
	}
	assert_eq!(eval::<String>(&f.vm, "return table.concat(fired, ',')").unwrap(), "a");
	assert!(f.vm.ready().is_empty());
	assert!(
		f.vm
			.next_deadline()
			.is_some_and(|d| d > Instant::now() + Duration::from_secs(30))
	);
}

#[cfg(unix)]
#[test]
fn process_results_surface_through_ready() {
	let f = fixture(&[]);
	run(
		&f,
		r#"
		tern.process.run({"sh", "-c", "cat; echo err >&2; exit 3"}, {stdin = "in", env = {X = "1"}}, function(r)
			result = r
		end)
		tern.process.run({"sh", "-c", "sleep 5"}, {timeout_ms = 50}, function(r) slow = r end)
		"#,
	)
	.unwrap();
	assert!(eval::<()>(&f.vm, "tern.process.run({'/no/such/program'}, function() end)").is_err());
	let deadline = Instant::now() + Duration::from_secs(10);
	let mut done = 0;
	while done < 2 && Instant::now() < deadline {
		for r in f.vm.ready() {
			assert_eq!(r.hook, "process");
			f.vm
				.call(r.hook, BUDGET, |_| r.func.call::<()>(MultiValue::from_vec(r.args)))
				.unwrap();
			done += 1;
		}
		thread::sleep(Duration::from_millis(10));
	}
	assert_eq!(done, 2);
	assert!(f.wakes.load(Ordering::SeqCst) >= 2);
	let summary: String = eval(
		&f.vm,
		"return string.format('%d|%s|%s|%s|%d|%s', result.status, result.stdout, result.stderr, \
		 tostring(result.timed_out), slow.status, tostring(slow.timed_out))",
	)
	.unwrap();
	assert_eq!(summary, "3|in|err\n|false|-1|true");
}

#[cfg(unix)]
#[test]
fn owner_env_reaches_every_process_and_a_calls_own_env_wins() {
	let f = fixture(&[]);
	Vm::set_process_env(f.vm.lua(), "TERN_WINDOW_KEY", "3");
	Vm::set_process_env(f.vm.lua(), "TERN_WINDOW_KEY", "2");
	run(
		&f,
		r#"
		tern.process.run({"sh", "-c", "printf %s \"$TERN_WINDOW_KEY\""}, function(r) own = r.stdout end)
		tern.process.run({"sh", "-c", "printf %s \"$TERN_WINDOW_KEY\""}, {env = {TERN_WINDOW_KEY = ""}},
			function(r) given = r.stdout end)
		"#,
	)
	.unwrap();
	let deadline = Instant::now() + Duration::from_secs(10);
	let mut done = 0;
	while done < 2 && Instant::now() < deadline {
		for r in f.vm.ready() {
			f.vm
				.call(r.hook, BUDGET, |_| r.func.call::<()>(MultiValue::from_vec(r.args)))
				.unwrap();
			done += 1;
		}
		thread::sleep(Duration::from_millis(10));
	}
	assert_eq!(done, 2);
	let both: String = eval(&f.vm, "return own .. '|' .. given").unwrap();
	assert_eq!(both, "2|");
}

#[test]
fn fetch_results_surface_through_ready() {
	use std::{
		io::{BufRead, BufReader, Read, Write},
		net::TcpListener,
	};

	// Answers one request with a 404, returning the request it read.
	let server = TcpListener::bind("127.0.0.1:0").unwrap();
	let echo = format!("http://{}/x?y=1", server.local_addr().unwrap());
	let served = Builder::new("test-fetch-server", Qos::User)
		.spawn(move || {
			let (mut stream, _) = server.accept().unwrap();
			let mut reader = BufReader::new(stream.try_clone().unwrap());
			let (mut head, mut len) = (String::new(), 0);
			loop {
				let mut line = String::new();
				reader.read_line(&mut line).unwrap();
				if line == "\r\n" {
					break;
				}
				if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
					len = n.trim().parse().unwrap();
				}
				head.push_str(&line);
			}
			let mut body = vec![0; len];
			reader.read_exact(&mut body).unwrap();
			stream
			.write_all(
				b"HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\nX-Twice: a\r\nX-Twice: b\r\n\r\ngone",
			)
			.unwrap();
			(head, body)
		})
		.unwrap();
	// Accepts connections (the backlog does) and never answers.
	let silent = TcpListener::bind("127.0.0.1:0").unwrap();
	let silent_url = format!("http://{}/", silent.local_addr().unwrap());
	// Nothing listens there.
	let closed = TcpListener::bind("127.0.0.1:0")
		.unwrap()
		.local_addr()
		.unwrap();

	let f = fixture(&[]);
	let globals = f.vm.lua().globals();
	globals.set("ECHO", echo).unwrap();
	globals.set("SILENT", silent_url).unwrap();
	globals.set("CLOSED", format!("http://{closed}/")).unwrap();
	run(
		&f,
		r#"
		tern.fetch(ECHO, {method = "post", headers = {["X-Token"] = "t"}, body = "hi"}, function(r)
			answered = r
		end)
		tern.fetch(SILENT, {timeout_ms = 100}, function(r) slow = r end)
		tern.fetch(CLOSED, function(r) refused = r end)
		"#,
	)
	.unwrap();
	for call in [
		"tern.fetch('ftp://example.com/', function() end)",
		"tern.fetch('/relative', function() end)",
		"tern.fetch('http://example.com/', {method = 'NO PE'}, function() end)",
		"tern.fetch('http://example.com/', {headers = {['bad name'] = 'x'}}, function() end)",
		"tern.fetch('http://example.com/', false)",
	] {
		let failure = eval::<()>(&f.vm, call).unwrap_err();
		assert!(failure.message.contains("tern.fetch"), "{call}: {failure:?}");
	}
	let deadline = Instant::now() + Duration::from_secs(10);
	let mut done = 0;
	while done < 3 && Instant::now() < deadline {
		for r in f.vm.ready() {
			assert_eq!(r.hook, "fetch");
			f.vm
				.call(r.hook, BUDGET, |_| r.func.call::<()>(MultiValue::from_vec(r.args)))
				.unwrap();
			done += 1;
		}
		thread::sleep(Duration::from_millis(10));
	}
	assert_eq!(done, 3);
	let (head, body) = served.join().unwrap();
	assert!(head.starts_with("POST /x?y=1 HTTP/1.1\r\n"), "{head}");
	assert!(head.to_ascii_lowercase().contains("\r\nx-token: t\r\n"), "{head}");
	assert_eq!(body, b"hi");
	let summary: String = eval(
		&f.vm,
		"return table.concat({answered.status, answered.body, answered.headers['x-twice'], \
		 tostring(answered.error), tostring(answered.timed_out), slow.status, \
		 tostring(slow.timed_out), tostring(slow.error ~= nil), refused.status, \
		 tostring(refused.timed_out), tostring(refused.error ~= nil)}, '|')",
	)
	.unwrap();
	assert_eq!(summary, "404|gone|a, b|nil|false|0|true|true|0|false|true");
}

#[test]
fn kv_and_fs() {
	let f = fixture(&[]);
	run(
		&f,
		r#"
		tern.kv.set("count", 3)
		tern.kv.set("list", tern.json.array())
		tern.kv.set("gone", "x")
		tern.kv.set("gone", nil)
		assert(tern.kv.get("count") == 3)
		assert(tern.kv.get("missing") == nil)
		tern.fs.mkdir("out/deep")
		tern.fs.write("out/deep/a.txt", "hello")
		assert(tern.fs.read("out/deep/a.txt") == "hello")
		assert(tern.fs.exists("out/deep/a.txt"))
		assert(tern.fs.list("out")[1] == "deep")
		assert(tern.json.encode(tern.fs.list("out/deep")) == '["a.txt"]')
		tern.fs.remove("out")
		assert(not tern.fs.exists("out"))
		assert(not pcall(tern.fs.read, "nope.txt"))
		"#,
	)
	.unwrap();
	let data = PathBuf::from(eval::<String>(&f.vm, "return tern.plugin.data").unwrap());
	let kv: serde_json::Value =
		serde_json::from_slice(&fs::read(data.join("kv.json")).unwrap()).unwrap();
	assert_eq!(kv, serde_json::json!({"count": 3, "list": []}));
}

#[test]
fn carly_profile_captures_prints_and_executes_external_source() {
	let f = fixture_profile(&[("snippet.luau", "return 42")], Profile::Carly);
	let outside = f.tmp.path().join("outside.luau");
	fs::write(&outside, "return 9").unwrap();
	let path = serde_json::to_string(&outside.to_string_lossy()).unwrap();
	let code = format!(
		r#"
		assert(type(loadstring) == "function")
		assert(tern.command == nil and tern.bind == nil and tern.override == nil)
		assert(tern.route == nil and tern.chrome == nil and tern.css == nil and tern.on == nil)
		print("hello", 42, true, nil)
		assert(require("snippet") == 42)
		assert(loadstring(tern.fs.read({path}))() == 9)
		persistent = (persistent or 0) + 1
		return persistent
	"#
	);
	let slice = || Slice { soft: BUDGET, hard: BUDGET };
	let thread = f.vm.load("lua#1", &code).unwrap();
	let resumed = f.vm.resume(&thread, MultiValue::new(), slice());
	assert!(matches!(&resumed, Step::Done(_)), "{resumed:?}");
	assert_eq!(f.vm.take_prints(), "hello\t42\ttrue\tnil\n");
	assert!(f.vm.take_prints().is_empty());
	let thread = f.vm.load("lua#2", "return persistent + 1").unwrap();
	let Step::Done(values) = f.vm.resume(&thread, MultiValue::new(), slice()) else {
		panic!("second chunk failed");
	};
	assert!(matches!(values.front(), Some(Value::Integer(2))));
	let plugin = fixture(&[]);
	assert!(eval::<bool>(&plugin.vm, "return type(loadstring) == 'function'").unwrap());
	assert!(plugin.vm.take_prints().is_empty());
	let failure = eval::<()>(&f.vm, "local s = string.rep('x', 70 * 1024 * 1024)").unwrap_err();
	assert!(failure.message.to_lowercase().contains("memory"), "{failure}");
}

#[test]
fn slices_preempt_roots_and_interrupt_nested_coroutines() {
	let f = fixture_profile(&[], Profile::Carly);
	let yielding = f
		.vm
		.load("lua#yield", "local n = coroutine.yield(9); return n + 1")
		.unwrap();
	assert!(matches!(
		f.vm
			.resume(&yielding, MultiValue::new(), Slice { soft: BUDGET, hard: BUDGET }),
		Step::Yielded(_)
	));
	let Step::Done(result) =
		f.vm
			.resume(&yielding, MultiValue::from_vec(vec![Value::Integer(9)]), Slice {
				soft: BUDGET,
				hard: BUDGET,
			})
	else {
		panic!("explicit yield did not resume");
	};
	assert!(matches!(result.front(), Some(Value::Integer(10))));
	let thread = f.vm.load("lua#spin", "while true do end").unwrap();
	assert!(matches!(
		f.vm.resume(&thread, MultiValue::new(), Slice {
			soft: Duration::from_millis(2),
			hard: BUDGET,
		}),
		Step::Preempted
	));
	// A user coroutine must not yield as if it were the driver's root.
	let nested = f
		.vm
		.load(
			"lua#nested",
			r"
		local co = coroutine.create(function() while true do end end)
		local ok, err = coroutine.resume(co)
		if not ok then error(err) end
	",
		)
		.unwrap();
	let Step::Failed(error) = f.vm.resume(&nested, MultiValue::new(), Slice {
		soft: Duration::from_millis(2),
		hard: Duration::from_millis(10),
	}) else {
		panic!("nested coroutine escaped the hard budget");
	};
	assert!(error.contains("hard slice budget of 10 ms"), "{error}");
	let hard = f.vm.load("lua#hard", "while true do end").unwrap();
	assert!(matches!(
		f.vm.resume(&hard, MultiValue::new(), Slice {
			soft: Duration::from_secs(1),
			hard: Duration::ZERO,
		}),
		Step::Failed(_)
	));
	let next = f.vm.load("lua#next", "return 7").unwrap();
	assert!(matches!(
		f.vm
			.resume(&next, MultiValue::new(), Slice { soft: BUDGET, hard: BUDGET }),
		Step::Done(_)
	));
}

#[test]
fn gates_refuse_each_capability_before_side_effects() {
	let f = fixture(&[]);
	let seen = Rc::new(RefCell::new(Vec::new()));
	let checked = Rc::clone(&seen);
	f.vm.set_gate(Some(Rc::new(move |cap| {
		checked.borrow_mut().push(cap);
		Err(mlua::Error::runtime("refused by test gate"))
	})));
	for (code, cap) in [
		("tern.process.run({'sh', '-c', 'exit 0'})", Cap::Process),
		("tern.fetch('http://127.0.0.1/')", Cap::Fetch),
		("tern.getenv('PATH')", Cap::Env),
		("tern.fs.write('blocked', 'text')", Cap::FsWrite),
		("tern.fs.mkdir('blocked')", Cap::FsWrite),
		("tern.fs.remove('blocked')", Cap::FsWrite),
	] {
		let error = eval::<()>(&f.vm, code).unwrap_err();
		assert!(error.message.contains("refused by test gate"), "{error}");
		assert_eq!(seen.borrow().last(), Some(&cap));
	}
	assert!(!f.dir.join("blocked").exists());
	assert!(eval::<bool>(&f.vm, "return tern.fs.exists('.')").unwrap());
	f.vm.set_gate(None);
	assert_eq!(
		eval::<Option<String>>(&f.vm, "return tern.getenv('PATH')").unwrap(),
		std::env::var("PATH").ok()
	);
}

#[test]
fn write_root_blocks_traversal_and_allows_new_descendants() {
	let f = fixture(&[]);
	let root = f.dir.join("workspace");
	fs::create_dir(&root).unwrap();
	f.vm.set_write_root(Some(root));
	eval::<()>(&f.vm, "tern.fs.mkdir('workspace/a'); tern.fs.write('workspace/a/file', 'ok')")
		.unwrap();
	for code in [
		"tern.fs.write('outside', 'bad')",
		"tern.fs.mkdir('workspace/../outside')",
		"tern.fs.remove('workspace/../snippet')",
	] {
		assert!(eval::<()>(&f.vm, code).is_err(), "{code}");
	}
	assert_eq!(fs::read_to_string(f.dir.join("workspace/a/file")).unwrap(), "ok");
}

#[cfg(unix)]
#[test]
fn carly_writes_refuse_symlink_escapes_while_modules_resolve_anywhere() {
	use std::os::unix::fs::symlink;
	let f = fixture_profile(&[], Profile::Carly);
	let outside = f.tmp.path().join("outside");
	fs::create_dir(&outside).unwrap();
	fs::write(outside.join("module.luau"), "return 99").unwrap();
	symlink(&outside, f.dir.join("escape")).unwrap();
	f.vm.set_write_root(Some(f.dir.clone()));
	assert!(eval::<()>(&f.vm, "tern.fs.write('escape/file', 'bad')").is_err());
	assert!(eval::<()>(&f.vm, "tern.fs.mkdir('escape/new')").is_err());
	assert!(eval::<()>(&f.vm, "tern.fs.remove('escape/module.luau')").is_err());
	assert_eq!(eval::<i64>(&f.vm, "return require('./escape/module')").unwrap(), 99);
}

#[test]
fn awaitable_outcomes_are_taken_once_and_callbacks_use_ready() {
	let f = fixture(&[]);
	let value = f.vm.hold("window").unwrap();
	let id = value.borrow::<Awaitable>().unwrap().id;
	f.vm.lua().globals().set("a", value).unwrap();
	eval::<()>(&f.vm, "a:next(function(result, err) answer = result; failure = err end)").unwrap();
	assert!(f.vm.outcome(id).is_none());
	f.vm.settle(id, Ok(Value::Integer(42)));
	f.vm.settle(id, Err("ignored second settlement".into()));
	let ready = f.vm.ready();
	assert_eq!(ready.len(), 1);
	assert_eq!(ready[0].hook, "await");
	assert_eq!(ready[0].args.len(), 2);
	ready[0]
		.func
		.call::<()>(MultiValue::from_vec(ready[0].args.clone()))
		.unwrap();
	assert_eq!(eval::<i64>(&f.vm, "return answer").unwrap(), 42);
	assert!(matches!(f.vm.outcome(id), Some(Ok(Value::Integer(42)))));
	assert!(f.vm.outcome(id).is_none());
	let a = Awaitable::hold(f.vm.lua(), "window").unwrap();
	let id = a.borrow::<Awaitable>().unwrap().id;
	f.vm.lua().globals().set("a", a).unwrap();
	Awaitable::settle(f.vm.lua(), id, Err("failed operation".into()));
	eval::<()>(&f.vm, "a:next(function(result, err) answer = result; failure = err end)").unwrap();
	let ready = f.vm.ready();
	ready[0]
		.func
		.call::<()>(MultiValue::from_vec(ready[0].args.clone()))
		.unwrap();
	assert_eq!(eval::<String>(&f.vm, "return failure").unwrap(), "failed operation");
	assert!(eval::<bool>(&f.vm, "return answer == nil").unwrap());
}

#[test]
fn callbacks_keep_their_registration_policy_scope() {
	let f = fixture_profile(&[], Profile::Carly);
	f.vm.set_callback_scope(11);
	eval::<()>(&f.vm, "tern.timer(0, function() end)").unwrap();
	let a = f.vm.hold("window").unwrap();
	let id = a.borrow::<Awaitable>().unwrap().id;
	f.vm.lua().globals().set("a", a).unwrap();
	eval::<()>(&f.vm, "a:next(function() end)").unwrap();
	f.vm.set_callback_scope(22);
	eval::<()>(&f.vm, "a:next(function() end)").unwrap();
	f.vm.set_callback_scope(33);
	f.vm.settle(id, Ok(Value::Nil));
	let ready = f.vm.ready();
	let mut scopes: Vec<_> = ready.iter().map(|r| (r.hook, r.scope)).collect();
	scopes.sort_unstable();
	assert_eq!(scopes, vec![("await", 11), ("await", 22), ("timer", 11)]);
	// Late subscribers use the policy at subscription, not completion.
	eval::<()>(&f.vm, "a:next(function() end)").unwrap();
	f.vm.set_callback_scope(44);
	assert_eq!(f.vm.ready()[0].scope, 33);
}

#[cfg(unix)]
#[test]
fn process_callbacks_keep_their_registration_policy_scope() {
	let f = fixture_profile(&[], Profile::Carly);
	f.vm.set_callback_scope(11);
	eval::<()>(&f.vm, "tern.process.run({'sh', '-c', 'exit 0'}, function() end)").unwrap();
	f.vm.set_callback_scope(22);
	let deadline = Instant::now() + Duration::from_secs(5);
	let ready = loop {
		let ready = f.vm.ready();
		if !ready.is_empty() {
			break ready;
		}
		assert!(Instant::now() < deadline, "process callback never arrived");
		thread::sleep(Duration::from_millis(5));
	};
	assert_eq!(ready[0].hook, "process");
	assert_eq!(ready[0].scope, 11);
}

#[test]
fn sleep_settles_on_the_owner_clock() {
	let f = fixture(&[]);
	let a: AnyUserData = eval(&f.vm, "return tern.sleep(0)").unwrap();
	let id = a.borrow::<Awaitable>().unwrap().id;
	assert!(f.vm.next_deadline().is_some());
	assert!(f.vm.ready().is_empty());
	assert!(matches!(f.vm.outcome(id), Some(Ok(Value::Nil))));
	assert!(f.vm.next_deadline().is_none());
	eval::<()>(&f.vm, "tern.sleep(0):next(function() slept = true end)").unwrap();
	f.vm.lua().gc_collect().unwrap();
	let ready = f.vm.ready();
	assert_eq!(ready.len(), 1);
	ready[0]
		.func
		.call::<()>(MultiValue::from_vec(ready[0].args.clone()))
		.unwrap();
	assert!(eval::<bool>(&f.vm, "return slept").unwrap());
	for code in ["tern.sleep(-1)", "tern.sleep(math.huge)", "tern.sleep(0/0)"] {
		assert!(eval::<Value>(&f.vm, code).is_err());
	}
}

#[cfg(unix)]
#[test]
fn process_without_callback_settles_an_awaitable() {
	let f = fixture_profile(&[], Profile::Carly);
	let a: AnyUserData =
		eval(&f.vm, "return tern.process.run({'sh', '-c', 'printf done'})").unwrap();
	let id = a.borrow::<Awaitable>().unwrap().id;
	let starts = f.vm.take_processes();
	assert_eq!(starts, vec![(id, vec!["sh".into(), "-c".into(), "printf done".into()])]);
	let deadline = Instant::now() + Duration::from_secs(5);
	let result = loop {
		assert!(f.vm.ready().is_empty());
		if let Some(result) = f.vm.outcome(id) {
			break result.unwrap();
		}
		assert!(Instant::now() < deadline, "process awaitable never settled");
		thread::sleep(Duration::from_millis(5));
	};
	let Value::Table(result) = result else {
		panic!("expected process result");
	};
	assert_eq!(result.get::<String>("stdout").unwrap(), "done");
	assert_eq!(result.get::<i32>("status").unwrap(), 0);
	assert_eq!(f.vm.take_process_outcomes(), vec![(id, true)]);
	assert!(f.vm.outcome(id).is_none());
}

#[test]
fn fetch_without_callback_settles_an_awaitable() {
	use std::{io::Write, net::TcpListener};
	let server = TcpListener::bind("127.0.0.1:0").unwrap();
	let url = format!("http://{}/", server.local_addr().unwrap());
	let worker = Builder::new("test-fetch-server", Qos::User)
		.spawn(move || {
			let (mut stream, _) = server.accept().unwrap();
			use std::io::{BufRead, BufReader};
			let mut reader = BufReader::new(stream.try_clone().unwrap());
			loop {
				let mut line = String::new();
				reader.read_line(&mut line).unwrap();
				if line == "\r\n" {
					break;
				}
			}
			stream
				.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
				.unwrap();
		})
		.unwrap();
	let f = fixture(&[]);
	f.vm.lua().globals().set("url", url).unwrap();
	let a: AnyUserData = eval(&f.vm, "return tern.fetch(url, {})").unwrap();
	let id = a.borrow::<Awaitable>().unwrap().id;
	let deadline = Instant::now() + Duration::from_secs(5);
	let result = loop {
		assert!(f.vm.ready().is_empty());
		if let Some(result) = f.vm.outcome(id) {
			break result.unwrap();
		}
		assert!(Instant::now() < deadline, "fetch awaitable never settled");
		thread::sleep(Duration::from_millis(5));
	};
	let Value::Table(result) = result else {
		panic!("expected fetch result");
	};
	assert_eq!(result.get::<String>("body").unwrap(), "ok");
	assert_eq!(result.get::<u16>("status").unwrap(), 200);
	worker.join().unwrap();
}

#[test]
fn runtime_reports_jit() {
	let f = fixture(&[]);
	assert_eq!(eval::<bool>(&f.vm, "return tern.runtime.jit").unwrap(), f.vm.jit());
	assert_eq!(eval::<String>(&f.vm, "return tern.runtime.os").unwrap(), std::env::consts::OS);
	#[cfg(all(feature = "luau-jit", target_os = "macos", target_arch = "aarch64"))]
	assert!(f.vm.jit());
	#[cfg(not(feature = "luau-jit"))]
	assert!(!f.vm.jit(), "a build without the code generator interprets");
	assert!(eval::<f64>(&f.vm, "return tern.now()").unwrap() >= 0.0);
	assert_eq!(
		eval::<Option<String>>(&f.vm, "return tern.getenv('PATH')").unwrap(),
		std::env::var("PATH").ok()
	);
	assert_eq!(
		eval::<Option<String>>(&f.vm, "return tern.getenv('TERN_NO_SUCH_VAR_X')").unwrap(),
		None
	);
}
