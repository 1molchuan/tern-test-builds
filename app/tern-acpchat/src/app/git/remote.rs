//! What the Git page does one thing after another: a commit and then its
//! push, a pull and then the push that was rejected, and any of them again
//! once a password is given.

use stencil_git::{
	model::{Branch, PullMode},
	ops::{AuthInput, AuthPromptKind, Op},
	repo::AuthPrompt,
};
use stencil_i18n::tr;

use super::{App, Doomed, GitPage};
use crate::{
	composer::Composer,
	history::History,
	view::{
		self,
		git::{Field, Focus, Tone},
	},
};

/// An operation followed to its end.
pub(super) struct Watch {
	done:            flume::Receiver<Result<String, String>>,
	/// What runs once it worked.
	next:            Option<Op>,
	/// What is under way, in the page's words.
	pub(super) busy: String,
}

/// Git asked for a password: what runs again with it.
pub(in crate::app) struct SignIn {
	pub(in crate::app) prompt: AuthPrompt,
	next: Option<Op>,
	pub(in crate::app) username: Composer,
	pub(in crate::app) secret: Composer,
}

impl SignIn {
	/// It asks for a name beside the password.
	pub(super) const fn names(&self) -> bool {
		matches!(self.prompt.kind, AuthPromptKind::Credentials { password_only: false, .. })
	}

	const fn first(&self) -> Field {
		if self.names() {
			Field::Username
		} else {
			Field::Secret
		}
	}
}

/// What `op` is called while it runs.
fn busy(op: &Op) -> String {
	tr!(match op {
		Op::Pull(_) => "git.pulling",
		Op::Push { .. } => "git.pushing",
		Op::Fetch { .. } => "git.fetching",
		_ => "git.committing",
	})
	.into_owned()
}

impl GitPage {
	/// The branch checked out.
	pub(super) fn branch(&self) -> Option<&Branch> {
		let branches = &self.repo.snap.branches;
		branches
			.iter()
			.find(|branch| branch.current && branch.remote.is_none())
	}

	/// Whether something it started has yet to end.
	pub(in crate::app) const fn busy(&self) -> bool {
		self.watch.is_some() || !self.repo.running.is_empty()
	}

	/// Runs `op`, then `next` once it worked. One at a time.
	pub(super) fn follow(&mut self, op: Op, next: Option<Op>, auth: Option<AuthInput>) {
		if self.watch.is_some() {
			return self.say(Tone::Muted, tr!("git.one_at_a_time"));
		}
		self.doomed = None;
		self.rejected = None;
		let busy = busy(&op);
		match self.repo.retry_observed(op, auth) {
			Ok(done) => {
				self.watch = Some(Watch { done, next, busy });
				self.status = None;
				self.dirty = true;
			},
			Err(why) => self.say(Tone::Muted, why),
		}
	}

	/// Goes on from the operation that ended: with the next one, or with what
	/// it takes for it to work.
	pub(super) fn follow_up(&mut self) {
		let ended = self
			.watch
			.as_ref()
			.and_then(|watch| match watch.done.try_recv() {
				Ok(result) => Some(result.is_ok()),
				Err(flume::TryRecvError::Empty) => None,
				Err(flume::TryRecvError::Disconnected) => Some(false),
			});
		let mut next = None;
		if let Some(worked) = ended {
			self.dirty = true;
			next = self.watch.take().and_then(|watch| watch.next);
			if worked && let Some(op) = next.take() {
				return self.follow(op, None, None);
			}
		}
		if let Some(prompt) = self.repo.take_auth_prompt() {
			let field = || Composer::new(History::default());
			let sign_in = SignIn { prompt, next, username: field(), secret: field() };
			// Not out of a field being typed in: the rest would go in this one.
			if !matches!(self.focus, Focus::Field(_)) {
				self.focus = Focus::Field(sign_in.first());
			}
			self.sign_in = Some(sign_in);
			self.dirty = true;
		}
		if let Some(rejected) = self.repo.take_push_rejected() {
			self.rejected = Some(rejected.op);
			self.dirty = true;
		}
	}

	/// Runs what asked for a password again with what was typed.
	fn sign_in(&mut self) {
		let Some(sign_in) = &self.sign_in else {
			return;
		};
		let username = sign_in.username.text.trim();
		let missing = if sign_in.secret.text.is_empty() {
			Some(Field::Secret)
		} else {
			// A token can stand without a name.
			None
		};
		if let Some(field) = missing {
			self.focus = Focus::Field(field);
			return;
		}
		let auth = AuthInput {
			kind:     sign_in.prompt.kind.clone(),
			username: username.to_owned(),
			secret:   sign_in.secret.text.clone(),
		};
		let Some(SignIn { prompt, next, .. }) = self.sign_in.take() else {
			return;
		};
		self.focus = Focus::Changes;
		self.follow(prompt.op, next, Some(auth));
	}

	/// Enter in a field of the sign-in.
	pub(super) fn enter_sign_in(&mut self, field: Field) {
		if field == Field::Username {
			self.focus = Focus::Field(Field::Secret);
		} else {
			self.sign_in();
		}
	}

	/// Gives up what asked for a password.
	pub(super) fn refuse_sign_in(&mut self) {
		let Some(sign_in) = self.sign_in.take() else {
			return;
		};
		if matches!(self.focus, Focus::Field(Field::Username | Field::Secret)) {
			self.focus = Focus::Changes;
		}
		let why = view::git::why(&sign_in.prompt.detail);
		if why.is_empty() {
			self.say(Tone::Error, tr!("git.not_signed_in"));
		} else {
			self.say(Tone::Error, why);
		}
	}

	pub(super) fn push(&mut self) {
		if self.repo.snap.remotes.is_empty() {
			return self.say(Tone::Muted, tr!("git.no_remote"));
		}
		if self.branch().is_none() {
			return self.say(Tone::Muted, tr!("git.no_branch"));
		}
		self.follow(Op::Push { force: false }, None, None);
	}

	pub(super) fn fetch(&mut self) {
		if self.repo.snap.remotes.is_empty() {
			return self.say(Tone::Muted, tr!("git.no_remote"));
		}
		self.follow(Op::Fetch { prune: false }, None, None);
	}

	/// Takes the upstream in, then pushes again where that was rejected.
	pub(super) fn pull(&mut self, mode: PullMode) {
		if self.branch().is_none_or(|branch| branch.upstream.is_none()) {
			return self.say(Tone::Muted, tr!("git.no_upstream"));
		}
		let mode = match mode {
			PullMode::FetchAll => PullMode::FastForward,
			mode => mode,
		};
		let again = self.rejected.clone();
		self.follow(Op::Pull(mode), again, None);
	}

	/// Commits what the form says, then pushes it when `push`.
	pub(super) fn commit(&mut self, push: bool) {
		self.hand_over();
		let Some(op) = self.repo.commit_op(false) else {
			return self.say(Tone::Muted, tr!("git.stage_first"));
		};
		if self.watch.is_none() {
			self.focus = Focus::Changes;
		}
		self.follow(op, push.then_some(Op::Push { force: false }), None);
	}

	/// Takes back the last thing done here, or (`again`) does it again.
	pub(super) fn travel(&mut self, again: bool) {
		let can = if again {
			self.repo.can_redo()
		} else {
			self.repo.can_undo()
		};
		if self.watch.is_some() || !can {
			let why = if again {
				tr!("git.nothing_to_redo")
			} else {
				tr!("git.nothing_to_undo")
			};
			return self.say(Tone::Muted, why);
		}
		self.doomed = None;
		if again {
			self.repo.redo(&mut self.notes);
		} else {
			self.repo.undo(&mut self.notes);
		}
	}
}

impl App {
	/// Pulls; asked twice while the agent works in the same files.
	pub(super) fn pull_git(&mut self) {
		let works = self.prompts.turn.is_some();
		let agent = self.name().to_owned();
		let mode = self.launch.git_pull;
		let Some(page) = &mut self.screen.git else {
			return;
		};
		if works && page.doomed != Some(Doomed::Pull) {
			page.say(Tone::Warning, tr!("git.pull_again", agent = agent));
			page.doomed = Some(Doomed::Pull);
			return;
		}
		page.pull(mode);
	}
}
