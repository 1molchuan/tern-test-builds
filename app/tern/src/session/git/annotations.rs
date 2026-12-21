//! Ephemeral notes and badges contributed by window plugins to one git pane.

use std::{collections::BTreeMap, sync::Arc};

use crate::reviews::Side;

/// The meaning carried by a plugin note's leading glyph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tone {
	/// An ordinary note.
	#[default]
	Info,
	/// A warning.
	Warning,
	/// An error.
	Error,
}

/// Plain text attached to an exact line of one side of a diff.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Note {
	/// Id in the owner's contribution.
	pub id:   String,
	/// Side of the diff to match.
	pub side: Side,
	/// One-based line number on that side.
	pub line: u32,
	/// Text to wrap between diff rows.
	pub text: String,
	/// Severity of the note.
	pub tone: Tone,
}

/// Everything one plugin contributes to the pane, indexed by Git path.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Set {
	/// Notes for each path, in the order the plugin supplied them.
	pub notes: BTreeMap<String, Vec<Note>>,
	/// One badge per changed path.
	pub files: BTreeMap<String, String>,
}

type Owners = BTreeMap<Arc<str>, Arc<Set>>;

/// The pane's current contributions. Views keep cheap immutable snapshots for
/// virtual rows.
#[derive(Clone, Debug, Default)]
pub struct Annotations(Option<Arc<Owners>>);

impl Annotations {
	/// Replaces everything `owner` supplied, reporting a change only when the
	/// data differs.
	pub fn set(&mut self, owner: &str, set: Set) -> bool {
		if set.notes.is_empty() && set.files.is_empty() {
			return self.remove(owner);
		}
		let owners = self.0.get_or_insert_default();
		if owners.get(owner).is_some_and(|old| **old == set) {
			return false;
		}
		Arc::make_mut(owners).insert(Arc::from(owner), Arc::new(set));
		true
	}

	/// Drops `owner`'s contributions, including on plugin unload.
	pub fn remove(&mut self, owner: &str) -> bool {
		let Some(owners) = self.0.as_mut().filter(|owners| owners.contains_key(owner)) else {
			return false;
		};
		if owners.len() == 1 {
			self.0 = None;
		} else {
			Arc::make_mut(owners).remove(owner);
		}
		true
	}

	/// Whether the pane has any contributions.
	pub const fn is_empty(&self) -> bool {
		self.0.is_none()
	}

	/// Whether both snapshots share the same data.
	pub fn same(&self, other: &Self) -> bool {
		match (&self.0, &other.0) {
			(Some(a), Some(b)) => Arc::ptr_eq(a, b),
			(None, None) => true,
			_ => false,
		}
	}

	/// Notes for `path`, in plugin id order then submission order.
	pub fn notes<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (&'a Arc<str>, &'a Note)> {
		self.0.iter().flat_map(move |owners| {
			owners.iter().flat_map(move |(owner, set)| {
				set.notes
					.get(path)
					.into_iter()
					.flatten()
					.map(move |note| (owner, note))
			})
		})
	}

	/// Badges for `path`, with their owner ids, in plugin id order.
	pub fn badges<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
		self.0.iter().flat_map(move |owners| {
			owners.iter().filter_map(move |(owner, set)| {
				set.files
					.get(path)
					.map(|badge| (owner.as_ref(), badge.as_str()))
			})
		})
	}
}
