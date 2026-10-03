use std::{
	fs,
	sync::atomic::{AtomicUsize, Ordering},
	thread,
};

use mlua::Value;

use super::*;
use crate::manifest::{Manifest, Package};

struct Fixture {
	_tmp:  tempfile::TempDir,
	dir:   PathBuf,
	vm:    Vm,
	wakes: Arc<AtomicUsize>,
}

fn fixture(files: &[(&str, &str)]) -> Fixture {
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
		package: &package,
		data:    tmp.path().join("data/test"),
		wake:    Arc::new(move || {
			counter.fetch_add(1, Ordering::SeqCst);
		}),
	})
	.unwrap();
	Fixture { _tmp: tmp, dir, vm, wakes }
}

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
	let started = Instant::now();
	let failure = f
		.vm
		.call("spin", Duration::from_millis(50), |lua| lua.load("while true do end").exec())
		.unwrap_err();
	assert!(started.elapsed() < Duration::from_secs(2));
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
	assert!(
		f.vm
			.call("inner", Duration::from_secs(1), |_| Ok(()))
			.is_ok()
	);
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
			.call(r.hook, Duration::from_secs(1), |_| r.func.call::<()>(MultiValue::from_vec(r.args)))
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
				.call(r.hook, Duration::from_secs(1), |_| {
					r.func.call::<()>(MultiValue::from_vec(r.args))
				})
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

#[test]
fn fetch_results_surface_through_ready() {
	use std::{
		io::{BufRead, BufReader, Read, Write},
		net::TcpListener,
	};

	// Answers one request with a 404, returning the request it read.
	let server = TcpListener::bind("127.0.0.1:0").unwrap();
	let echo = format!("http://{}/x?y=1", server.local_addr().unwrap());
	let served = thread::spawn(move || {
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
	});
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
		"tern.fetch('http://example.com/', {})",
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
				.call(r.hook, Duration::from_secs(1), |_| {
					r.func.call::<()>(MultiValue::from_vec(r.args))
				})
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
fn runtime_reports_jit() {
	let f = fixture(&[]);
	assert_eq!(eval::<bool>(&f.vm, "return tern.runtime.jit").unwrap(), f.vm.jit());
	assert_eq!(eval::<String>(&f.vm, "return tern.runtime.os").unwrap(), std::env::consts::OS);
	#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
	assert!(f.vm.jit());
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
