//! The Git page: what it shows of a repository, stages, discards and commits.

use std::{fs, path::PathBuf};

use stencil_git::{GitConfig, Identity, Repo};
use tern_sdk::Key;

use super::*;
use crate::{
	app::{errand::What, git::GitPage},
	view::git::{
		Act, Action, Field, Focus, LineHit, Tab,
		rows::{Area, Row},
	},
};

/// A chat in a repository with `files` committed.
fn repository(files: &[(&str, &str)]) -> (Chat, Repo) {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	let identity = Identity { name: "Test".to_owned(), email: "test@example.com".to_owned() };
	let config = GitConfig { identity: Some(identity), ..GitConfig::default() };
	// Beside the chat's own files.
	let dir = chat.app.launch.cwd.join("repo");
	let root = stencil_git::ops::init(&config, &dir, "main").expect("a repository");
	chat.app.launch.cwd.clone_from(&root);
	let repo = Repo { root, config };
	repo
		.git(&["config", "commit.gpgsign", "false"])
		.expect("unsigned commits");
	write(&repo, files);
	repo.git(&["add", "-A"]).expect("staged");
	repo.git(&["commit", "-qm", "first"]).expect("committed");
	chat.app.launch.git = repo.config.clone();
	(chat, repo)
}

fn write(repo: &Repo, files: &[(&str, &str)]) {
	for (path, text) in files {
		let path = repo.root.join(path);
		fs::create_dir_all(path.parent().expect("a folder")).expect("its folder");
		fs::write(path, text).expect("written");
	}
}

/// The page once `ready` holds.
#[track_caller]
fn wait(chat: &mut Chat, ready: impl Fn(&GitPage) -> bool) {
	let deadline = Instant::now() + Duration::from_secs(30);
	loop {
		chat.app.poll_git();
		let page = chat.app.screen.git.as_ref().expect("the page is open");
		if ready(page) {
			// Drawing it finds two nodes of one id, if there are any.
			chat.app.render(&mut chat.ui);
			chat.app.draw_git(&mut chat.ui);
			return;
		}
		assert!(
			Instant::now() < deadline,
			"the page never got there: {:?} {:?}",
			page.said(),
			page.lists
		);
		std::thread::sleep(Duration::from_millis(5));
	}
}

fn open(chat: &mut Chat) {
	chat.app.open_git(&mut chat.ui, "");
	wait(chat, |page| page.repo.ready && page.repo.open.as_ref().is_none_or(|o| o.doc.is_some()));
}

fn press(chat: &mut Chat, key: &str) {
	chat.app.key(&mut chat.ui, &chord(key));
}

#[test]
fn a_request_that_came_up_under_the_page_takes_no_key_as_the_page_goes() {
	let (mut chat, _repo) = repository(&[("a.txt", "one\n")]);
	open(&mut chat);
	chat.asks(90, "t1", "make");
	chat.app.show_waiting();
	chat.app.render(&mut chat.ui);
	chat.app.overlays.pass(overlay::ARM);
	chat.app.close_git(&mut chat.ui);
	press(&mut chat, "enter");
	assert!(chat.app.requests.blocker().is_some(), "nobody has seen it yet");
	chat.app.render(&mut chat.ui);
	press(&mut chat, "enter");
	assert!(chat.app.requests.blocker().is_some(), "it only just shows");
	chat.app.overlays.pass(overlay::ARM);
	press(&mut chat, "enter");
	assert!(chat.app.requests.blocker().is_none());
}

fn typed(chat: &mut Chat, text: &str) {
	for c in text.chars() {
		let key = Key { text: Some(c.to_string()), ..Key::named(c.to_string()) };
		chat.app.key(&mut chat.ui, &key);
	}
}

fn file(area: Area, path: &str) -> Row {
	Row::File(area, path.to_owned())
}

fn staged(repo: &Repo) -> String {
	repo.git(&["diff", "--cached"]).expect("the index")
}

/// Twenty lines, those in `changed` replaced.
fn lines(changed: &[usize]) -> String {
	let line = |n| {
		if changed.contains(&n) {
			format!("changed {n}\n")
		} else {
			format!("line {n}\n")
		}
	};
	(1..=20).map(line).collect()
}

#[test]
fn git_opens_on_a_folder_of_a_repository_and_nothing_elsewhere() {
	let mut chat = Chat::with(json!({"protocolVersion": 1}));
	chat.app.open_git(&mut chat.ui, "");
	chat.app.open_git(&mut chat.ui, "no-such-folder");
	assert!(chat.app.screen.git.is_none(), "neither is in a repository");

	let (mut chat, repo) = repository(&[("src/deep/a.rs", "a\n")]);
	let (asked, blocks) = flume::unbounded();
	chat.app.launch.open_git = Some(std::sync::Arc::new(move |dir: &Path| {
		asked.send(dir.to_owned()).expect("the test listens");
		Ok(())
	}));
	chat.app.open_git(&mut chat.ui, "src/deep");
	let shown = chat.app.screen.git.as_ref().expect("the page");
	assert_eq!(shown.repo.root, repo.root);
	press(&mut chat, "o");
	assert!(chat.app.screen.git.is_none(), "the block takes the page's place");
	let dir: PathBuf = blocks
		.recv_timeout(Duration::from_secs(30))
		.expect("the block is asked for");
	assert_eq!(dir, repo.root);
}

#[test]
fn staging_goes_on_with_the_next_file_and_a_commit_shows_once_all_is_in() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n"), ("src/b.rs", "b\n")]);
	write(&repo, &[("a.rs", "A\n"), ("src/b.rs", "B\n")]);
	open(&mut chat);
	wait(&mut chat, |page| page.shown == Some(file(Area::Unstaged, "src/b.rs")));

	press(&mut chat, "s");
	wait(&mut chat, |page| page.lists.count(Area::Staged) == 1);
	let page = chat.app.screen.git.as_ref().expect("the page");
	assert_eq!(page.shown, Some(file(Area::Unstaged, "a.rs")), "the next to look at");
	press(&mut chat, "s");
	wait(&mut chat, |page| page.lists.count(Area::Staged) == 2);

	press(&mut chat, "c");
	typed(&mut chat, "capitals");
	press(&mut chat, "enter");
	wait(&mut chat, |page| page.lists.count(Area::Commit) == 2);
	let subject = repo.git(&["log", "-1", "--format=%s"]).expect("a commit");
	assert_eq!(subject.trim(), "capitals");
	press(&mut chat, "escape");
	assert!(chat.app.screen.git.is_none());
	assert_eq!(chat.app.draft.composer.text, "", "none of it went to the prompt");
}

#[test]
fn a_hunk_is_staged_alone_and_discarded_only_when_asked_twice() {
	let (mut chat, repo) = repository(&[("a.rs", &lines(&[]))]);
	write(&repo, &[("a.rs", &lines(&[2, 18]))]);
	open(&mut chat);
	press(&mut chat, "4");
	let hunks = |count: usize| {
		move |page: &GitPage| {
			let doc = page.repo.open.as_ref().and_then(|open| open.diff());
			doc.is_some_and(|doc| doc.hunks.len() == count) && page.repo.running.is_empty()
		}
	};
	wait(&mut chat, hunks(2));
	chat.app.git_action(&mut chat.ui, Action::Act(Act::Hunk(1)));
	wait(&mut chat, |page| page.lists.count(Area::Staged) == 1 && hunks(1)(page));
	let index = staged(&repo);
	assert!(index.contains("+changed 18") && !index.contains("+changed 2\n"), "{index}");

	let on_disk = || fs::read_to_string(repo.root.join("a.rs")).expect("the file");
	press(&mut chat, "x");
	assert_eq!(on_disk(), lines(&[2, 18]), "asked first");
	press(&mut chat, "x");
	wait(&mut chat, |page| page.lists.count(Area::Unstaged) == 0);
	assert_eq!(on_disk(), lines(&[18]), "the staged hunk stays");
}

#[test]
fn moving_on_takes_back_the_first_press_of_a_discard() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n"), ("b.rs", "b\n")]);
	write(&repo, &[("a.rs", "A\n"), ("b.rs", "B\n")]);
	open(&mut chat);
	press(&mut chat, "delete");
	press(&mut chat, "down");
	press(&mut chat, "up");
	press(&mut chat, "delete");
	let page = chat.app.screen.git.as_ref().expect("the page");
	assert!(page.repo.running.is_empty(), "nothing is discarded");
	press(&mut chat, "delete");
	wait(&mut chat, |page| page.lists.files.len() == 1);
	let a = fs::read_to_string(repo.root.join("a.rs")).expect("the file");
	assert_eq!(a, "a\n");
}

#[test]
fn a_commit_git_cannot_sign_says_so() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n")]);
	repo
		.git(&["config", "commit.gpgsign", "true"])
		.expect("signed commits");
	repo
		.git(&["config", "gpg.program", "no-such-gpg"])
		.expect("no way to sign");
	write(&repo, &[("a.rs", "A\n")]);
	open(&mut chat);
	press(&mut chat, "s");
	wait(&mut chat, |page| page.lists.count(Area::Staged) == 1);
	press(&mut chat, "c");
	typed(&mut chat, "capitals");
	press(&mut chat, "enter");
	// It looks like a passphrase is missing; saying no to that says why.
	wait(&mut chat, |page| page.sign_in.is_some());
	press(&mut chat, "escape");
	let page = chat.app.screen.git.as_ref().expect("the page");
	assert!(page.sign_in.is_none());
	assert!(page.said().is_some_and(|said| said.contains("no-such-gpg")), "{:?}", page.said());
}

#[test]
fn a_merge_begun_meanwhile_leaves_the_message_being_written() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n")]);
	repo.git(&["checkout", "-qb", "side"]).expect("a branch");
	write(&repo, &[("b.rs", "b\n")]);
	repo.git(&["add", "-A"]).expect("staged");
	repo.git(&["commit", "-qm", "second"]).expect("committed");
	repo.git(&["checkout", "-q", "main"]).expect("back");
	write(&repo, &[("c.rs", "c\n")]);
	open(&mut chat);
	press(&mut chat, "c");
	typed(&mut chat, "mine");
	repo
		.git(&["merge", "-q", "--no-ff", "--no-commit", "side"])
		.expect("a merge to commit");
	let page = chat.app.screen.git.as_mut().expect("the page");
	page.repo.refresh();
	wait(&mut chat, |page| page.repo.snap.commit_template.is_some());
	let page = chat.app.screen.git.as_mut().expect("the page");
	assert_eq!(summary(page), "mine");
}

#[test]
fn the_agent_writes_the_message_when_there_is_none() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n")]);
	chat.app.launch.git_prompts.commit = "Write it in Latin.".to_owned();
	write(&repo, &[("a.rs", "A\n")]);
	open(&mut chat);
	press(&mut chat, "s");
	wait(&mut chat, |page| page.lists.count(Area::Staged) == 1);
	press(&mut chat, "ctrl+enter");
	let deadline = Instant::now() + Duration::from_secs(30);
	while !chat.app.errands.out(What::Commit) {
		assert!(Instant::now() < deadline, "the agent is asked");
		chat.app.poll_git();
		std::thread::sleep(Duration::from_millis(5));
	}
	chat
		.app
		.errand_opened(What::Commit, json!({"sessionId": "s2"}));
	let sent = chat.wire_until(|sent| sent.iter().any(|m| m["method"] == "session/prompt"));
	let question = sent.last().expect("the question").to_string();
	assert!(question.contains("Write it in Latin."), "{question}");
	chat
		.app
		.message_written("# feat(a): made it loud\n\n- Raised the letter.\n");
	let page = chat.app.screen.git.as_ref().expect("the page");
	assert_eq!(page.focus, Focus::Field(Field::Summary), "to read it over");
	press(&mut chat, "enter");
	wait(&mut chat, |page| page.lists.count(Area::Commit) == 1);
	let subject = repo.git(&["log", "-1", "--format=%s"]).expect("a commit");
	assert_eq!(subject.trim(), "feat(a): made it loud");
}

fn summary(page: &mut GitPage) -> String {
	let field = page.field(Field::Summary).expect("the form");
	field.text.clone()
}

/// Clicks a line of the diff shown by its old or new number.
fn pick(chat: &mut Chat, old: Option<u32>, new: Option<u32>, range: bool) {
	let hit = LineHit { old, new, range };
	chat.app.git_action(&mut chat.ui, Action::Line(hit));
}

/// Gives `repo` a remote that has its `main`, and another clone of that.
fn with_remote(repo: &Repo) -> Repo {
	let beside = |name: &str| repo.root.with_file_name(name);
	let path = |dir: &Path| dir.to_str().expect("a path").to_owned();
	let (bare, other) = (beside("remote.git"), beside("other"));
	repo
		.git(&["clone", "-q", "--bare", ".", &path(&bare)])
		.expect("a remote");
	repo
		.git(&["remote", "add", "origin", &path(&bare)])
		.expect("added");
	repo.git(&["fetch", "-q", "origin"]).expect("fetched");
	repo
		.git(&["branch", "-q", "--set-upstream-to=origin/main"])
		.expect("tracked");
	repo
		.git(&["clone", "-q", &path(&bare), &path(&other)])
		.expect("another clone");
	let other = Repo { root: other, config: repo.config.clone() };
	other
		.git(&["config", "commit.gpgsign", "false"])
		.expect("unsigned commits");
	other
}

fn pushed(repo: &Repo) -> String {
	let log = repo.git(&["--git-dir=../remote.git", "log", "--format=%s", "main"]);
	log.expect("the remote's commits")
}

#[test]
fn picked_lines_are_staged_and_discarded_alone() {
	let (mut chat, repo) = repository(&[("a.rs", &lines(&[]))]);
	write(&repo, &[("a.rs", &lines(&[2, 3, 4, 18]))]);
	open(&mut chat);
	pick(&mut chat, None, Some(2), false);
	pick(&mut chat, None, Some(3), false);
	// Let go again: one click each way.
	pick(&mut chat, Some(3), None, false);
	press(&mut chat, "s");
	wait(&mut chat, |page| page.lists.count(Area::Staged) == 1 && page.picked.is_empty());
	let index = staged(&repo);
	assert!(index.contains("+changed 2") && !index.contains("+changed 3"), "{index}");

	wait(&mut chat, |page| page.repo.running.is_empty() && page.repo.open.is_some());
	pick(&mut chat, None, Some(3), false);
	pick(&mut chat, None, Some(18), true);
	let on_disk = || fs::read_to_string(repo.root.join("a.rs")).expect("the file");
	press(&mut chat, "x");
	assert_eq!(on_disk(), lines(&[2, 3, 4, 18]), "asked first");
	press(&mut chat, "x");
	wait(&mut chat, |page| page.lists.count(Area::Unstaged) == 0);
	assert_eq!(on_disk(), lines(&[2]), "what is staged stays");
}

#[test]
fn a_discarded_file_comes_back_even_when_the_page_was_closed_since() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n")]);
	chat.app.launch.git.auto_stash = true;
	write(&repo, &[("a.rs", "A\n")]);
	open(&mut chat);
	press(&mut chat, "c");
	typed(&mut chat, "half a mess");
	press(&mut chat, "escape");
	press(&mut chat, "delete");
	press(&mut chat, "delete");
	wait(&mut chat, |page| page.lists.count(Area::Unstaged) == 0 && page.repo.can_undo());
	press(&mut chat, "escape");
	assert!(chat.app.screen.git.is_none());

	open(&mut chat);
	let page = chat.app.screen.git.as_mut().expect("the page");
	assert_eq!(summary(page), "half a mess");
	press(&mut chat, "z");
	wait(&mut chat, |page| page.lists.count(Area::Unstaged) == 1);
	let back = fs::read_to_string(repo.root.join("a.rs")).expect("the file");
	assert_eq!(back, "A\n");
	press(&mut chat, "z");
	let page = chat.app.screen.git.as_ref().expect("the page");
	assert!(page.repo.running.is_empty(), "there is nothing more");
}

#[test]
fn a_rejected_push_goes_through_once_the_remotes_commits_are_pulled() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n"), ("b.rs", "b\n")]);
	let other = with_remote(&repo);
	write(&other, &[("b.rs", "B\n")]);
	other.git(&["commit", "-qam", "theirs"]).expect("committed");
	other.git(&["push", "-q"]).expect("pushed");
	write(&repo, &[("a.rs", "A\n")]);
	open(&mut chat);
	press(&mut chat, "s");
	wait(&mut chat, |page| page.lists.count(Area::Staged) == 1);
	press(&mut chat, "c");
	typed(&mut chat, "mine");
	press(&mut chat, "ctrl+shift+enter");
	wait(&mut chat, |page| page.rejected.is_some());
	assert_eq!(pushed(&repo), "theirs\nfirst\n", "committed, but not there");

	press(&mut chat, "p");
	wait(&mut chat, |page| page.rejected.is_none() && !page.busy());
	let there = pushed(&repo);
	assert!(there.contains("mine") && there.contains("theirs"), "{there}");
}

#[test]
fn a_pull_under_the_agents_work_is_asked_twice() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n")]);
	let other = with_remote(&repo);
	write(&other, &[("b.rs", "B\n")]);
	other.git(&["add", "-A"]).expect("staged");
	other.git(&["commit", "-qm", "theirs"]).expect("committed");
	other.git(&["push", "-q"]).expect("pushed");
	chat.submit("go on", Delivery::FollowUp);
	assert!(chat.app.prompts.turn.is_some(), "the agent works");
	open(&mut chat);
	press(&mut chat, "p");
	let page = chat.app.screen.git.as_ref().expect("the page");
	assert!(!page.busy(), "asked first");
	press(&mut chat, "p");
	wait(&mut chat, |page| !page.busy());
	assert!(repo.root.join("b.rs").exists());
}

#[test]
fn a_push_goes_on_after_the_passphrase_and_with_the_page_closed() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n")]);
	with_remote(&repo);
	// Signs once the file is there, as an agent that knows the passphrase.
	let gpg = repo.root.with_file_name("gpg.sh");
	let script = "#!/bin/sh\ncat >/dev/null\nif [ -f \"$0.ok\" ]; then\n\techo '[GNUPG:] \
	              SIG_CREATED D 1 8 00 0 0' >&2\n\techo '-----BEGIN PGP SIGNATURE-----'\n\techo \
	              '-----END PGP SIGNATURE-----'\nelse\n\techo 'gpg: signing failed: No secret key' \
	              >&2\n\texit 1\nfi\n";
	fs::write(&gpg, script).expect("a signer");
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt as _;
		fs::set_permissions(&gpg, fs::Permissions::from_mode(0o755)).expect("it runs");
	}
	let program = gpg.to_str().expect("a path");
	chat.app.launch.git.gpg_program = program.to_owned();
	repo
		.git(&["config", "commit.gpgsign", "true"])
		.expect("set");
	write(&repo, &[("a.rs", "A\n")]);
	open(&mut chat);
	press(&mut chat, "s");
	wait(&mut chat, |page| page.lists.count(Area::Staged) == 1);
	press(&mut chat, "c");
	typed(&mut chat, "signed");
	press(&mut chat, "ctrl+shift+enter");
	wait(&mut chat, |page| page.sign_in.is_some());
	fs::write(format!("{program}.ok"), "").expect("unlocked");
	typed(&mut chat, "open sesame");
	press(&mut chat, "enter");
	let page = chat.app.screen.git.as_ref().expect("the page");
	assert!(page.sign_in.is_none() && page.busy());
	press(&mut chat, "escape");
	assert!(chat.app.screen.git.is_none());
	let deadline = Instant::now() + Duration::from_secs(30);
	while !pushed(&repo).starts_with("signed\n") {
		let hint = chat.app.screen.hint.as_ref().map(|hint| hint.text.as_str());
		assert!(Instant::now() < deadline, "it never got there: {hint:?}");
		chat.app.poll_git();
		std::thread::sleep(Duration::from_millis(5));
	}
}

#[test]
fn the_commits_tab_shows_what_each_of_the_branchs_commits_changed() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n")]);
	write(&repo, &[("b.rs", "b\n")]);
	repo.git(&["add", "-A"]).expect("staged");
	repo.git(&["commit", "-qm", "second"]).expect("committed");
	// Another branch's are not listed.
	repo.git(&["checkout", "-qb", "side"]).expect("a branch");
	repo
		.git(&["commit", "-qm", "aside", "--allow-empty"])
		.expect("committed");
	repo.git(&["checkout", "-q", "main"]).expect("back");
	write(&repo, &[("a.rs", "A\n")]);
	open(&mut chat);
	press(&mut chat, "y");
	wait(&mut chat, |page| page.shown == Some(file(Area::Commit, "b.rs")));
	let page = chat.app.screen.git.as_ref().expect("the page");
	assert_eq!((page.tab, page.past.len()), (Tab::Commits, 2));
	press(&mut chat, "down");
	wait(&mut chat, |page| page.shown == Some(file(Area::Commit, "a.rs")));
	press(&mut chat, "y");
	wait(&mut chat, |page| page.shown == Some(file(Area::Unstaged, "a.rs")));
}

#[test]
fn the_agent_is_told_of_the_lines_picked() {
	let (mut chat, repo) = repository(&[("a.rs", &lines(&[]))]);
	write(&repo, &[("a.rs", &lines(&[2, 3, 18]))]);
	open(&mut chat);
	pick(&mut chat, None, Some(2), false);
	pick(&mut chat, None, Some(3), true);
	press(&mut chat, "m");
	typed(&mut chat, "say why");
	press(&mut chat, "enter");
	let sent = chat.wire_until(|sent| sent.iter().any(|m| m["method"] == "session/prompt"));
	let prompt = sent.last().expect("the prompt")["params"]["prompt"].clone();
	let blocks = prompt.as_array().expect("blocks");
	assert_eq!(blocks.last().expect("the words")["text"], "say why\n\n`a.rs:2-3`");
	let note = blocks[0]["text"].as_str().expect("a note");
	assert!(note.contains("-line 2\n-line 3\n+changed 2\n+changed 3\n"), "{note}");
	assert!(!note.contains("changed 18"), "{note}");
	let page = chat.app.screen.git.as_ref().expect("the page stays");
	assert!(page.picked.is_empty() && page.focus == Focus::Diff);
	assert_eq!(chat.app.draft.composer.text, "");
}

#[test]
fn the_agents_edits_leave_what_is_written_to_it_under_the_keys() {
	let (mut chat, repo) = repository(&[("a.rs", &lines(&[])), ("b.rs", "b\n")]);
	write(&repo, &[("a.rs", &lines(&[2, 18])), ("b.rs", "B\n")]);
	open(&mut chat);
	pick(&mut chat, None, Some(18), false);
	press(&mut chat, "m");
	typed(&mut chat, "say ");
	// A line more above it: the one picked is the nineteenth now.
	write(&repo, &[("a.rs", &format!("new\n{}", lines(&[2, 18])))]);
	chat
		.app
		.screen
		.git
		.as_mut()
		.expect("the page")
		.repo
		.refresh();
	wait(&mut chat, |page| {
		let numbers = page.repo.open.as_ref().and_then(|open| {
			let doc = open.diff()?;
			Some(crate::view::git::patch::numbers(doc, &page.picked))
		});
		numbers == Some([vec![18], vec![19]])
	});
	// Then the file is as it was, and another takes its place.
	write(&repo, &[("a.rs", &lines(&[]))]);
	chat
		.app
		.screen
		.git
		.as_mut()
		.expect("the page")
		.repo
		.refresh();
	wait(&mut chat, |page| page.shown == Some(file(Area::Unstaged, "b.rs")));
	typed(&mut chat, "push");
	let page = chat.app.screen.git.as_mut().expect("the page");
	assert!(!page.busy(), "no key did anything else");
	assert_eq!(page.focus, Focus::Field(Field::Ask));
	assert_eq!(page.field(Field::Ask).expect("the field").text, "say push");
}

#[test]
fn nothing_is_committed_from_the_commits_tab() {
	let (mut chat, repo) = repository(&[("a.rs", "a\n")]);
	write(&repo, &[("a.rs", "A\n")]);
	open(&mut chat);
	press(&mut chat, "s");
	wait(&mut chat, |page| page.lists.count(Area::Staged) == 1);
	press(&mut chat, "c");
	typed(&mut chat, "capitals");
	press(&mut chat, "escape");
	press(&mut chat, "y");
	press(&mut chat, "ctrl+enter");
	let page = chat.app.screen.git.as_ref().expect("the page");
	assert!(page.tab == Tab::Changes && !page.busy(), "the form is shown first");
	press(&mut chat, "ctrl+enter");
	wait(&mut chat, |page| page.lists.count(Area::Commit) == 1);
}
