//! Notifications: every operation result, fetch report and error, kept for
//! the bell's list; new ones are also shown once as a toast.

/// How a notification reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
	/// Something finished (`Checked out main`).
	Success,
	/// Neutral information (`Fetched 3 remotes`).
	Info,
	/// Something failed.
	Error,
}

/// One notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
	/// Monotonic id.
	pub id:    u64,
	/// Severity.
	pub level: Level,
	/// Headline.
	pub text:  String,
	/// Detail (git's message, a path, …).
	pub sub:   String,
	/// Unix seconds.
	pub time:  i64,
}

/// The notification log.
#[derive(Clone, Debug, Default)]
pub struct Notes {
	/// Newest last.
	pub list:   Vec<Note>,
	/// Notes not yet shown as a toast (the view takes them).
	pub fresh:  Vec<Note>,
	/// Notes the bell list has not shown yet (the unread dot).
	pub unread: usize,
	/// Next id.
	next:       u64,
}

/// Notes kept in the log.
const KEEP: usize = 200;

impl Notes {
	/// Records a note (and queues its toast).
	pub fn push(&mut self, level: Level, text: impl Into<String>, sub: impl Into<String>) {
		self.next += 1;
		let note = Note {
			id: self.next,
			level,
			text: text.into(),
			sub: sub.into(),
			time: jiff::Timestamp::now().as_second(),
		};
		self.fresh.push(note.clone());
		self.list.push(note);
		self.unread += 1;
		if self.list.len() > KEEP {
			let drop = self.list.len() - KEEP;
			self.list.drain(..drop);
		}
	}

	/// Marks everything read (the bell list opened).
	pub const fn read(&mut self) {
		self.unread = 0;
	}

	/// Takes the notes waiting for a toast.
	pub fn take_fresh(&mut self) -> Vec<Note> {
		std::mem::take(&mut self.fresh)
	}
}

#[cfg(test)]
mod tests {
	use super::{KEEP, Level, Notes};

	#[test]
	fn log_is_bounded_and_fresh_notes_are_taken_once() {
		let mut notes = Notes::default();
		for i in 0..KEEP + 5 {
			notes.push(Level::Info, format!("n{i}"), "");
		}
		assert_eq!(notes.list.len(), KEEP);
		assert_eq!(notes.list[0].text, "n5");
		assert_eq!(notes.take_fresh().len(), KEEP + 5);
		assert!(notes.take_fresh().is_empty());
		assert_eq!(notes.unread, KEEP + 5);
		notes.read();
		assert_eq!(notes.unread, 0);
	}
}
