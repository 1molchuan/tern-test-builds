//! The Git page: what it shows of a repository, stages, discards and commits.

use std::{fs, path::PathBuf};

use stencil_git::{GitConfig, Identity, Repo};
use tern_sdk::Key;

use super::*;
use crate::{
	app::{errand::What, git::GitPage},
	view::git::{
		Act, Action, Field, Focus,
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
	wait(&mut chat, |page| page.said().is_some_and(|said| said.contains("no-such-gpg")));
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
	assert_eq!(page.field(Field::Summary).text, "mine");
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
