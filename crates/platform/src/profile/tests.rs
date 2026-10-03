use super::{Label, Meta, Shape, folded::Folder, parse};

/// A trimmed `sample` report: a main thread mostly parked in `mach_msg2_trap`
/// with some work in a Rust function (v0-mangled, as `sample` leaves it),
/// recursion, an unsymbolicated frame and a worker thread.
const REPORT: &str = "Analysis of sampling tern (pid 4242) every 1 millisecond
Process:         tern [4242]
Path:            /Applications/Tern.app/Contents/MacOS/tern
Date/Time:       2026-10-03 04:09:11.449 +0200
----

Call graph:
    100 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)
    + 100 start  (in dyld) + 6688  [0x18b437e80]
    +   60 mach_msg2_trap  (in libsystem_kernel.dylib) + 8  [0x18b7c8c20]
    +   40 _RNvCsii7vCWDu1Iz_4tern4main  (in tern) + 1028  [0x100151724]
    +     30 _RNvCsii7vCWDu1Iz_4tern4walk  (in tern) + 12  [0x100151000]
    +     ! 20 _RNvCsii7vCWDu1Iz_4tern4walk  (in tern) + 40  [0x100151028]
    +     ! : 20 ???  (in tern)  load address 0x100150000 + 0x47b8  [0x1001547b8]
    +     5 _RNvCsii7vCWDu1Iz_4tern4walk  (in tern) + 60  [0x10015103c]
    10 Thread_2: stencil-log
    + 10 thread_start  (in libsystem_pthread.dylib) + 8  [0x18b808cec]
    +   10 __psynch_cvwait  (in libsystem_kernel.dylib) + 8  [0x18b7cd2a8]

Total number in stack (recursive counted multiple, when >=5):
";

/// The frame named `name`.
fn frame(profile: &super::Profile, name: &str) -> u32 {
	let at = profile.frames.iter().position(|f| f.name == name);
	u32::try_from(at.unwrap_or_else(|| panic!("no frame {name}"))).expect("frame index")
}

#[test]
fn a_sample_report_reads_into_stacks_of_what_ended_in_each_frame() {
	let profile = parse(REPORT).expect("report");
	assert_eq!(profile.meta.process, "tern");
	assert_eq!(profile.meta.pid, 4242);
	assert_eq!(profile.meta.interval_us, 1000);
	assert_eq!(profile.threads, ["Main thread", "stencil-log"]);
	assert_eq!(profile.samples(), 110, "every sample ends in exactly one stack");
	let main = frame(&profile, "tern::main");
	let walk = frame(&profile, "tern::walk");
	let unknown = frame(&profile, "tern + 0x47b8");
	let start = frame(&profile, "start");
	assert_eq!(profile.module(unknown), Some("tern"));
	let stack = |calls: &[u32]| -> u64 {
		profile
			.stacks
			.iter()
			.filter(|s| profile.calls(s) == calls)
			.map(|s| s.weight)
			.sum()
	};
	assert_eq!(stack(&[start, main]), 5, "40 less the 35 its callees took");
	assert_eq!(stack(&[start, main, walk]), 15, "both lines of it, at different offsets");
	assert_eq!(stack(&[start, main, walk, walk, unknown]), 20);
	assert_eq!(stack(&[start, main, walk, walk]), 0, "all of its samples went on down");
}

#[test]
fn the_tree_puts_threads_under_the_root_and_the_heaviest_calls_leftmost() {
	let profile = parse(REPORT).expect("report");
	let tree = profile.tree(Shape::default());
	let root = &tree.nodes[0];
	assert_eq!(root.total, 110);
	let [main, log] = root.children[..] else {
		panic!("two threads: {:?}", root.children);
	};
	assert_eq!(tree.nodes[main as usize].label, Label::Thread(0));
	assert_eq!(
		tree.nodes[log as usize].start, 100,
		"the lighter thread starts where the main one ends"
	);
	let start = tree.nodes[main as usize].children[0];
	let calls: Vec<u64> = tree.nodes[start as usize]
		.children
		.iter()
		.map(|&c| tree.nodes[c as usize].total)
		.collect();
	assert_eq!(calls, [60, 40], "heaviest first: the wait, then tern::main");
	assert_eq!(tree.depth, 6);
	let deepest = tree
		.nodes
		.iter()
		.position(|n| n.depth == 6)
		.expect("deepest");
	let deepest = u32::try_from(deepest).expect("index");
	assert_eq!(tree.find(&tree.labels(deepest)), deepest, "a node is found again by its labels");
}

#[test]
fn hiding_idle_drops_stacks_that_end_in_a_wait_and_counts_them() {
	let profile = parse(REPORT).expect("report");
	let tree = profile.tree(Shape { hide_idle: true, ..Shape::default() });
	assert_eq!(tree.hidden, 70, "60 in mach_msg2_trap, 10 in __psynch_cvwait");
	assert_eq!(tree.nodes[0].total, 40);
	assert_eq!(tree.nodes[0].children.len(), 1, "the worker had nothing else");
	assert_eq!(profile.idle_samples(Some(1)), 10);
}

#[test]
fn an_inverted_tree_starts_from_the_innermost_frames_of_one_thread() {
	let profile = parse(REPORT).expect("report");
	let tree = profile.tree(Shape { thread: Some(0), inverted: true, hide_idle: false });
	let names: Vec<(String, u64)> = tree.nodes[0]
		.children
		.iter()
		.map(|&c| {
			let node = &tree.nodes[c as usize];
			let Label::Frame(f) = node.label else {
				panic!("frames only when one thread is shown");
			};
			(profile.frames[f as usize].name.clone(), node.total)
		})
		.collect();
	assert_eq!(names, [
		(String::from("mach_msg2_trap"), 60),
		(String::from("tern + 0x47b8"), 20),
		(String::from("tern::walk"), 15),
		(String::from("tern::main"), 5),
	]);
}

#[test]
fn function_totals_count_a_recursive_function_once_per_stack() {
	let profile = parse(REPORT).expect("report");
	let functions = profile.functions(Shape { hide_idle: true, ..Shape::default() });
	let walk = frame(&profile, "tern::walk");
	let row = functions.iter().find(|f| f.frame == walk).expect("walk");
	assert_eq!((row.own, row.total), (15, 35), "the recursive stack counts once in its total");
	assert_eq!(functions[0].frame, frame(&profile, "tern + 0x47b8"), "most self time first");
}

#[test]
fn folded_stacks_read_back_as_they_were_written() {
	let mut folder = Folder::new();
	folder.add(
		"main",
		[("_start", Some("tern")), ("_ZN4tern4main17h0123456789abcdefE", Some("tern"))],
		3,
	);
	folder.add(
		"main",
		[("_start", Some("tern")), ("_ZN4tern4main17h0123456789abcdefE", Some("tern"))],
		2,
	);
	folder.add("io;worker", [("epoll_wait", None)], 7);
	let meta = Meta {
		process: String::from("tern"),
		pid: 7,
		tool: String::from("perf"),
		interval_us: 1001,
		duration_ms: 5000,
		..Meta::default()
	};
	let profile = parse(&folder.text(&meta)).expect("folded");
	assert_eq!(profile.meta, meta);
	assert_eq!(profile.threads, ["io:worker", "main"], "separators in names are replaced");
	assert_eq!(profile.samples(), 12, "identical stacks add up");
	let main = frame(&profile, "tern::main");
	assert_eq!(profile.module(main), Some("tern"));
	assert!(profile.frames[frame(&profile, "epoll_wait") as usize].idle);
}

#[test]
fn foreign_folded_stacks_are_one_thread_and_a_bad_line_is_an_error() {
	let profile = parse("a;b 3\na;c 1\n").expect("folded");
	assert_eq!(profile.threads, ["All threads"]);
	assert_eq!(profile.tree(Shape::default()).nodes[0].total, 4);
	assert!(parse("a;b three\n").is_err());
}
