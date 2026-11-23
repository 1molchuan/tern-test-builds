//! `tern://` links that reach Tern from outside it (the system hands them
//! over: any page or document can offer one, the camera reads one) ask
//! before they act, end to end on a headless Tern. A link to an omp session
//! no pane runs, its file outside omp's sessions folder, resumes it in a
//! new tab only after Resume (one inside resumes at once); a "Connect from
//! mobile" code adds its host only after Pair. Cancel leaves everything as
//! it was.
//!
//! Headless ([`hermetic::session`]: the stock login shell, whose quoting
//! Tern knows).

use serde_json::Value;
use stencil_encoding::base64::{Engine as _, URL_SAFE_NO_PAD};
use stencil_harness::{Session, Viewport};
use stencil_tern::{
	daemon::remote::pair::{self, SECRET_LEN},
	view::{Tern, session_link},
};

use crate::hermetic;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Value> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The system hands the window `url`, as when a page's link is clicked.
fn open_url(session: &mut Session<Tern>, url: &str) {
	run(session, &format!("open-url \"{url}\""));
}

/// The message boxes waiting for an answer.
fn questions(session: &mut Session<Tern>) -> Vec<Value> {
	let system = run(session, "system").expect("system state");
	system["dialogs"].as_array().cloned().unwrap_or_default()
}

/// The one question waiting, its message and detail as one text.
fn question(session: &mut Session<Tern>) -> String {
	let asked = questions(session);
	let [question] = &asked[..] else {
		panic!("one question is open: {asked:?}");
	};
	format!(
		"{}\n{}",
		question["message"].as_str().unwrap_or_default(),
		question["detail"].as_str().unwrap_or_default()
	)
}

#[test]
fn links_from_outside_tern_ask_before_they_act() {
	let mut session = hermetic::session("tern-links");
	let out = std::env::temp_dir().join(format!("stencil-tern-links-out-{}", std::process::id()));
	let viewport = Viewport { width: 1100.0, height: 700.0, scale: 1.0 };
	session
		.open("tern-links", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");

	// An omp session of this machine that no pane runs any more, its file
	// named with what shells read as syntax.
	let file = hermetic::work("tern-links").join("it's a b&c.jsonl");
	std::fs::write(&file, "{}\n").expect("a session file");
	let file = file.to_str().expect("UTF-8").to_owned();
	let link = session_link::Link { pane: 999, session: Some(file.clone()), host: None };
	let tabs = |session: &mut Session<Tern>| session.app().session.tabs.len();
	let before = tabs(&mut session);
	for answer in ["dialog cancel", "dialog button 0"] {
		open_url(&mut session, &link.to_url());
		let asked = question(&mut session);
		assert!(asked.contains(&file), "the question names the file: {asked}");
		assert_eq!(tabs(&mut session), before, "no tab opens before the answer");
		run(&mut session, answer);
		assert!(questions(&mut session).is_empty(), "{answer} answers it");
		if answer == "dialog cancel" {
			assert_eq!(tabs(&mut session), before, "Cancel opens no tab");
		}
	}
	assert_eq!(tabs(&mut session), before + 1, "Resume opens one tab");
	let app = session.app();
	let pane = app.session.focus_id().expect("the new tab's pane");
	let command = app.session.pane(pane).and_then(|p| p.agent.command.clone());
	assert!(
		command
			.as_deref()
			.is_some_and(|c| c.starts_with("omp --resume ")),
		"it resumes the session: {command:?}"
	);

	// A session omp keeps on this machine, its file in the sessions folder
	// of the omp folder set here, resumes without a question.
	let omp = hermetic::work("tern-links").join("omp");
	let kept = omp.join("sessions/project/1_kept.jsonl");
	std::fs::create_dir_all(kept.parent().expect("its folder")).expect("a sessions folder");
	std::fs::write(&kept, "{}\n").expect("a session file");
	session.app().session.settings.omp_dir = omp.to_str().expect("UTF-8").to_owned();
	let kept = kept.to_str().expect("UTF-8").to_owned();
	let link = session_link::Link { pane: 998, session: Some(kept), host: None };
	let before = tabs(&mut session);
	open_url(&mut session, &link.to_url());
	assert!(questions(&mut session).is_empty(), "omp's own session needs no question");
	assert_eq!(tabs(&mut session), before + 1, "it resumes at once");

	// A "Connect from mobile" code.
	let (id, fingerprint) = pair::sample_host();
	let code = pairing_code(id, fingerprint.clone(), "Paired workstation");
	// By its address: this machine may share the name.
	let address = code.spec().to_string();
	let hosts = |session: &mut Session<Tern>| session.app().session.hosts().len();
	let known = hosts(&mut session);
	for answer in ["dialog cancel", "dialog button 0"] {
		open_url(&mut session, &code.to_url());
		let asked = question(&mut session);
		for shown in ["Paired workstation", address.as_str(), fingerprint.as_str()] {
			assert!(asked.contains(shown), "the question shows {shown}: {asked}");
		}
		assert_eq!(hosts(&mut session), known, "no host is added before the answer");
		run(&mut session, answer);
		assert!(questions(&mut session).is_empty(), "{answer} answers it");
		if answer == "dialog cancel" {
			assert_eq!(hosts(&mut session), known, "Cancel adds no host");
		}
	}
	assert!(paired(&mut session, &address), "Pair adds the host the code names");

	// On the phone the scanner's confirm card asks instead, for another
	// computer's code.
	let keys = hermetic::work("tern-links").join("phone-key");
	std::fs::create_dir_all(&keys).expect("a key directory");
	let (id, fingerprint) = pair::host_key(&keys).expect("a host key");
	let code = pairing_code(id, fingerprint, "Phone-paired box");
	let address = code.spec().to_string();
	for line in ["resize 390 844", "phone on", "wait 500"] {
		run(&mut session, line);
	}
	let cards = |session: &mut Session<Tern>| {
		session
			.app()
			.ui
			.query_all(".tn-pp-card")
			.expect("selector")
			.len()
	};
	for (button, pairs) in [("\".tn-pp-confirm .tn-pp-alt\"", false), (".tn-pp-pair", true)] {
		open_url(&mut session, &code.to_url());
		run(&mut session, "wait 500");
		assert!(questions(&mut session).is_empty(), "no message box on the phone");
		assert_eq!(cards(&mut session), 1, "the confirm card asks");
		assert!(!paired(&mut session, &address), "no host is added before the answer");
		run(&mut session, &format!("click {button}"));
		run(&mut session, "wait 500");
		assert_eq!(paired(&mut session, &address), pairs, "{button}");
		if !pairs {
			assert_eq!(cards(&mut session), 0, "Cancel takes the card away");
		}
	}
}

/// A "Connect from mobile" code for the host of key `id` (`fingerprint`)
/// called `name`.
fn pairing_code(id: [u8; 32], fingerprint: String, name: &str) -> pair::Link {
	pair::Link {
		id,
		fingerprint,
		name: name.to_owned(),
		user: String::from("you"),
		secret: URL_SAFE_NO_PAD.encode([5; SECRET_LEN]),
		expires: None,
		addrs: Vec::new(),
	}
}

/// Whether the window has the host at `address`.
fn paired(session: &mut Session<Tern>, address: &str) -> bool {
	session
		.app()
		.session
		.hosts()
		.iter()
		.any(|h| h.address() == address)
}
