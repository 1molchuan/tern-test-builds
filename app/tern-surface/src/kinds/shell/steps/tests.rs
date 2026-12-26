use serde_json::{Map, Value};

use super::{MEMO_BYTES, lower::derive, read};

/// A presentation's rows as text, two spaces a level.
fn shown(presentation: &Map<String, Value>) -> Vec<String> {
	let rows = presentation["rows"].as_array().expect("rows");
	rows
		.iter()
		.map(|row| {
			let depth = row["depth"].as_u64().expect("depth") as usize;
			let text: String = row["segments"]
				.as_array()
				.expect("segments")
				.iter()
				.filter_map(|segment| segment["text"].as_str())
				.collect();
			format!("{}{text}", "  ".repeat(depth))
		})
		.collect()
}

#[test]
#[expect(clippy::literal_string_with_formatting_args, reason = "shell expansions")]
fn commands_read_as_the_steps_they_run() {
	let cases: &[(&str, &[&str])] = &[
		("cd app && bun test auth | tail -5", &["cd app", "  and bun test auth ⇣ last 5"]),
		("a && b || c; d", &["a", "  and b", "  or c", "d"]),
		// The pipe takes `cargo` alone, whatever the redirection before it.
		("cd app && cargo test 2>&1 | grep -v ok > out.txt", &[
			"cd app",
			"  and cargo test +err | grep -v ok >out.txt",
		]),
		("rg -n 'foo bar' src | head", &["rg -n 'foo bar' src ⇡ first 10"]),
		("ls | head -n 3 | sort", &["ls ⇡ first 3 | sort"]),
		// Not a plain cut: other options keep their text.
		("cat x 2>/dev/null | tail -n +3", &["cat x 🔇 err | tail -n +3"]),
		("make >/dev/null 2>&1", &["make 🔇 all"]),
		("make 2>&1 >/dev/null", &["make +err 🔇 out"]),
		("sort < in >> out", &["sort <in >>out"]),
		("sleep 5 & wait", &["sleep 5 &", "wait"]),
		// Quotes go only where they change nothing.
		("git add 'a.rs' \"b c\" '*.rs'; ls", &["git add a.rs \"b c\" '*.rs'", "ls"]),
		("RUST_LOG=debug cargo run; X='a b'; Y=$X", &[
			"RUST_LOG=debug cargo run",
			"X = \"a b\"",
			"Y = $X",
		]),
		("mkdir -p \"$D/x\" && echo \"made $D\" 1", &[
			"mkdir -p f\"{D}/x\"",
			"  and print(f\"made {D}\", \"1\")",
		]),
		// `echo` keeps its text where the shell would change its words.
		("cd a; echo *.rs; echo -n b; echo $x", &["cd a", "echo *.rs", "echo -n b", "echo $x"]),
		("x=$(git log -1 \"$(cat \"a b\")\"); echo \"${x:-none} $(date)\"", &[
			"x = $(git log -1 \"$(cat \"a b\")\")",
			"echo \"${x:-none} $(date)\"",
		]),
		("cat > f.txt <<'EOF'\n  hi $x\n\nyo\nEOF\necho done", &[
			"cat >f.txt <<'EOF'",
			"    hi $x",
			"  ",
			"  yo",
			"print(\"done\")",
		]),
		("cat <<EOF | grep x && ls\nhi\nEOF", &["cat <<EOF | grep x", "  hi", "  and ls"]),
		("for i in 1 2 3 4; do go run ./b > r-$i.log 2>&1; done", &[
			"for i in [\"1\", \"2\", +2 more]:",
			"  go run ./b >f\"r-{i}.log\" +err",
		]),
		// Words the grammar splits (`run-$`, `i.log`) stay one.
		("cp $A/x-$i.txt \"$B\"/y-$i.txt; go > $OUT/run-$i.log 2>/dev/null; make > log all", &[
			"cp $A/x-$i.txt \"$B\"/y-$i.txt",
			"go >$OUT/run-$i.log 🔇 err",
			"make >log all",
		]),
		("for f in *.rs $(ls); do wc \"$f\"; done", &["for f in *.rs $(ls):", "  wc f\"{f}\""]),
		("if [ -f x ] && b; then c; elif d; then e; else f; fi", &[
			"if [ -f x ] and b:",
			"  c",
			"elif d:",
			"  e",
			"else:",
			"  f",
		]),
		("mkdir -p a && while read -r l; do\n  use $l # each\ndone", &[
			"mkdir -p a",
			"  and while read -r l:",
			"    use $l  # each",
		]),
		// Unknown forms keep their text, inside a known list too.
		("cd a && (b; c) | d", &["cd a", "  and (b; c) | d"]),
		("cd a; case $x in a) b;; esac", &["cd a", "case $x in a) b;; esac"]),
		("a && b & c", &["a && b &", "c"]),
		("a \\\n  --b \\\n  | c", &["a --b | c"]),
	];
	let mut wrong = Vec::new();
	for (command, want) in cases {
		let steps = derive(command);
		let got = steps.as_ref().map(|steps| shown(&steps.pseudo));
		if got.as_deref().is_none_or(|got| got != *want) {
			wrong.push(format!("{command}\n  got {got:?}\n want {want:?}"));
		}
		if let Some(steps) = steps {
			assert_eq!(shown(&steps.raw).join("\n"), *command, "Raw is the command itself");
		}
	}
	assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn nothing_to_gain_has_no_steps() {
	for command in [
		"",
		"  \n",
		"cargo test -p surface",
		"grep -rn 'foo' src",
		"echo hi",
		"FOO=1 make",
		"! grep -q 'x' f",
		"git status  # tree",
		// Reads the same either way.
		"ls -la\npwd",
		"git log | sort",
		"sort <in >>out",
		"case $x in a) b;; esac",
		// Unbalanced: nothing is guessed.
		"cd a && echo \"b",
		"echo 'a && b; c",
		"cd a && $(b",
		"for i in 1 2; do a && b",
	] {
		assert!(derive(command).is_none(), "{command:?}");
	}
}

#[test]
fn a_broken_end_keeps_its_text_after_the_steps_before_it() {
	let steps = derive("cd a && ls\necho \"b && c\nd").expect("steps");
	assert_eq!(shown(&steps.pseudo), ["cd a", "  and ls", "echo \"b && c\nd"]);
}

#[test]
fn the_analysis_is_bounded_and_kept_per_command() {
	let long = format!("cd a && echo {}", "x".repeat(16 * 1024));
	assert!(derive(&long).is_none(), "too long to read");
	// Deep nesting stays on the stack, long lists stay steps.
	let deep = format!("a; {}b{}", "$(".repeat(5000), ")".repeat(5000));
	let _ = derive(&deep);
	let scopes = format!("{}a;{}", "if b; then ".repeat(900), " fi;".repeat(900));
	let _ = derive(&scopes);
	let list = format!("{}a", "a && ".repeat(3000));
	assert_eq!(shown(&derive(&list).expect("steps").pseudo).len(), 3001);

	assert!(read(&list).is_none(), "one command never fills the memo");

	let [first, again] = [(); 2].map(|()| read("cd kept && ls").expect("steps"));
	assert!(std::rc::Rc::ptr_eq(&first, &again), "read once per command");
}

#[test]
fn many_commands_stay_within_the_memos_budget_and_the_oldest_go() {
	let read_nth = |i: usize| {
		let command = format!("cd src && cargo test -p crate-{i} --lib 2>&1 | tail -20");
		std::rc::Rc::downgrade(&read(&command).expect("steps"))
	};
	let kept: Vec<_> = (0..2000).map(read_nth).collect();
	let live: Vec<_> = kept.iter().filter_map(std::rc::Weak::upgrade).collect();
	let held: usize = live.iter().map(|steps| steps.held()).sum();
	assert!(held <= MEMO_BYTES, "{} commands hold {held} bytes", live.len());
	assert!(held > MEMO_BYTES / 2, "the budget is used: {held} bytes");
	assert!(kept[0].upgrade().is_none(), "the oldest went");
	assert!(kept[1999].upgrade().is_some(), "the newest stays");
}
