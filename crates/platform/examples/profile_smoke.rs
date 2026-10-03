//! Throwaway smoke run of the profiler (deleted after use).
use std::{sync::Arc, time::Duration};

use stencil_platform::profile::{Label, Profile, Recording, Shape, short};

fn summary(p: &Profile) {
	println!("{:?}", p.meta);
	println!("threads {}", p.threads.len());
	for shape in [Shape { hide_idle: true, ..Shape::default() }, Shape { hide_idle: true, inverted: true, ..Shape::default() }] {
		let t = std::time::Instant::now();
		let tree = p.tree(shape);
		println!("tree {:?}: nodes {} depth {} shown {} hidden {} in {:?}", shape, tree.nodes.len(), tree.depth, tree.nodes[0].total, tree.hidden, t.elapsed());
		// The heaviest path.
		let mut at = 0u32;
		let mut line = Vec::new();
		while let Some(&c) = tree.nodes[at as usize].children.first() {
			at = c;
			let n = &tree.nodes[c as usize];
			let name = match n.label {
				Label::Frame(f) => short(&p.frames[f as usize].name).into_owned(),
				Label::Thread(t) => p.threads[t as usize].clone(),
				Label::Root => String::from("root"),
			};
			line.push(format!("{} {}", n.total, name));
			if line.len() > 30 { break; }
		}
		println!("  {}", line.join("\n  "));
	}
	for f in p.functions(Shape { hide_idle: true, ..Shape::default() }).iter().take(15) {
		let fr = &p.frames[f.frame as usize];
		println!("{:>6} {:>6}  {}  [{}]", f.own, f.total, short(&fr.name), p.module(f.frame).unwrap_or("-"));
	}
}

fn main() {
	let arg = std::env::args().nth(1).expect("pid or file");
	if let Ok(pid) = arg.parse::<u32>() {
		let stop_after: u64 = std::env::args().nth(2).and_then(|p| p.parse().ok()).unwrap_or(10);
		let out = std::env::temp_dir().join(format!("smoke-{pid}.sample.txt"));
		let rec = Recording::start(pid, Duration::from_secs(10), out, Arc::new(|| {}));
		std::thread::sleep(Duration::from_secs(stop_after));
		rec.stop();
		let result = loop {
			if let Some(r) = rec.take() {
				break r;
			}
			std::thread::sleep(Duration::from_millis(50));
		};
		match result {
			Ok(p) => summary(&p),
			Err(e) => println!("error: {e}"),
		}
		return;
	}
	let t = std::time::Instant::now();
	let p = stencil_platform::profile::load(std::path::Path::new(&arg)).expect("load");
	println!("loaded in {:?}", t.elapsed());
	summary(&p);
}
