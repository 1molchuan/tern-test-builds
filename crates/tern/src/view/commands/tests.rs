use stencil_hash::HashSet;

use super::*;

#[test]
fn all_command_ids_are_unique_and_non_empty() {
	assert_eq!(Command::ALL.len(), 241);
	let mut seen = HashSet::default();
	for command in Command::ALL {
		let id = command.id();
		assert!(!id.is_empty(), "{command:?} has an empty id");
		assert!(seen.insert(id), "duplicate command id `{id}`");
	}
}

#[test]
fn from_id_round_trips_every_command() {
	for command in Command::ALL {
		assert_eq!(
			Command::from_id(command.id()),
			Some(command),
			"from_id failed for {command:?} ({})",
			command.id()
		);
	}
	assert_eq!(Command::from_id(""), None);
	assert_eq!(Command::from_id("no_such_command"), None);
}

#[test]
fn every_command_has_a_non_empty_label() {
	for command in Command::ALL {
		assert!(!command.label().is_empty(), "{command:?} has an empty label");
	}
}
