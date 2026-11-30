//! Model-level board operations shared by Carly and window plugins (the
//! web client has neither: only the model generations are kept there).

#[cfg(desktop)]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(desktop)]
use serde_json::{Value, json};
#[cfg(desktop)]
use stencil_board::{Board, CardId, Date, Meta};
#[cfg(desktop)]
use stencil_i18n::tr;

#[cfg(desktop)]
use super::{Phase, io, ops};
#[cfg(desktop)]
use crate::{
	session::{Pane, hosts},
	view::{Tern, read::Caps},
};

/// One closed file's model, retained while its disk text is unchanged.
#[cfg(desktop)]
pub struct Closed {
	board: Board,
	disk:  Option<String>,
	epoch: u64,
}

/// A fresh model generation, so stale references never select another card.
pub(super) fn epoch() -> u64 {
	static NEXT: AtomicU64 = AtomicU64::new(1);
	NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A board card or lane reference includes its file and model generation.
#[cfg(desktop)]
pub fn reference(path: &Path, epoch: u64, id: u64) -> Value {
	json!(serde_json::to_string(&(path, epoch, id)).expect("board reference"))
}

/// Decodes a card or lane reference returned by this API.
#[cfg(desktop)]
pub fn decode(value: &Value) -> Result<(PathBuf, u64, u64), String> {
	let text = value
		.as_str()
		.ok_or_else(|| tr!("blocks.board.expected_a_card_or_lane_id_from_board_read"))?;
	serde_json::from_str(text)
		.map_err(|_| tr!("blocks.board.expected_a_card_or_lane_id_from_board_read").into())
}

/// The mounted block showing this path on this machine (where string paths
/// point), including an unfocused board.
#[cfg(desktop)]
pub fn pane(app: &Tern, path: &Path) -> Option<u64> {
	app.session
		.panes
		.iter()
		.filter(|p| hosts::on_this_machine(hosts::host_of(p.id)))
		.find(|p| p.board().is_some_and(|b| b.path == path))
		.map(|p| p.id)
}

/// The mounted block whose model generation is `epoch` (generations are
/// unique in the process), on any host: what a card or lane reference
/// names first.
#[cfg(desktop)]
pub fn by_epoch(app: &Tern, epoch: u64) -> Option<u64> {
	app.stage
		.board_views_ref()
		.find(|v| v.epoch == epoch)
		.map(|v| v.id)
}

/// Uses the mounted model and its normal history, autosave and rendering
/// path: the result, and whether it waits for the save it asked to settle
/// ([`saved`]).
#[cfg(desktop)]
pub fn mounted(app: &mut Tern, id: u64, op: &str, args: &Value) -> Result<(Value, bool), String> {
	let path = app
		.session
		.pane(id)
		.and_then(Pane::board)
		.ok_or_else(|| tr!("blocks.board.no_such_board_pane"))?
		.path
		.clone();
	let view = app
		.stage
		.board(id)
		.ok_or_else(|| tr!("blocks.board.board_is_not_mounted"))?;
	if view.phase != Phase::Ready {
		return Err(match &view.phase {
			Phase::Failed(e) => e.clone(),
			_ => tr!("blocks.board.board_has_not_loaded").into_owned(),
		});
	}
	let generation = view.epoch;
	if op == "read" {
		let value = super::read(app, id, &Caps::clamp(args));
		return Ok((references(value, &path, generation), false));
	}
	if let Some(why) = io::read_only(app, id) {
		return Err(tr!(
			"blocks.board.board_file_takes_no_changes_why",
			why = stencil_i18n::Arg::display(&why)
		));
	}
	let (result, saving) =
		ops::change_result(app, id, |board| apply(board, &path, generation, op, args))
			.ok_or_else(|| tr!("blocks.board.board_has_not_loaded"))?;
	app.render();
	let saving = saving.map_err(|e| {
		tr!(
			"blocks.board.board_changed_in_memory_but_autosave_failed_e",
			e = stencil_i18n::Arg::display(&e)
		)
	})?;
	Ok((result?, saving))
}

/// Whether the save mounted board block `id`'s last change asked settled:
/// `None` while it runs, else written or why not.
#[cfg(desktop)]
pub fn saved(app: &Tern, id: u64) -> Option<Result<(), String>> {
	io::saved(app, id).map(|saved| {
		saved.map_err(|e| {
			tr!(
				"blocks.board.board_changed_in_memory_but_autosave_failed_e",
				e = stencil_i18n::Arg::display(&e)
			)
		})
	})
}

/// Writes `bytes` to `path` as the file hub saves (symlinks followed, the
/// file replaced atomically).
#[cfg(desktop)]
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
	crate::files::disk::save(path, [std::borrow::Cow::Borrowed(bytes)]).map(drop)
}

/// Reads or edits a closed board through the engine and the atomic file writer.
#[cfg(desktop)]
pub fn closed(
	files: &mut std::collections::HashMap<PathBuf, Closed>,
	path: &Path,
	op: &str,
	args: &Value,
) -> Result<Value, String> {
	let disk = match std::fs::read_to_string(path) {
		Ok(text) => Some(text),
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
		Err(e) => return Err(format!("{}: {e}", path.display())),
	};
	let file = files.entry(path.to_path_buf()).or_insert_with(|| Closed {
		board: disk
			.as_deref()
			.map_or_else(Board::template, |s| Board::parse(s.trim_start_matches('\u{feff}'))),
		disk:  disk.clone(),
		epoch: epoch(),
	});
	if file.disk != disk {
		file.board = disk
			.as_deref()
			.map_or_else(Board::template, |s| Board::parse(s.trim_start_matches('\u{feff}')));
		file.disk = disk;
		file.epoch = epoch();
	}
	if op == "read" {
		let mut value =
			references(super::read_model(&file.board, &Caps::clamp(args)), path, file.epoch);
		value["path"] = json!(path);
		value["phase"] = json!("ready");
		return Ok(value);
	}
	let before = file.board.clone();
	let value = match apply(&mut file.board, path, file.epoch, op, args) {
		Ok(value) => value,
		Err(e) => {
			file.board = before;
			return Err(e);
		},
	};
	if file.board != before {
		let text = file.board.to_markdown();
		let text = if file
			.disk
			.as_deref()
			.is_some_and(|s| s.starts_with('\u{feff}'))
		{
			format!("\u{feff}{text}")
		} else {
			text
		};
		if let Err(e) = write(path, text.as_bytes()) {
			file.board = before;
			return Err(format!("{}: {e}", path.display()));
		}
		file.disk = Some(text);
	}
	Ok(value)
}

/// Adds addressable references to the common board reader's result.
#[cfg(desktop)]
fn references(mut value: Value, path: &Path, epoch: u64) -> Value {
	if let Some(lanes) = value["lanes"].as_array_mut() {
		for lane in lanes {
			lane["id"] = reference(path, epoch, lane["id"].as_u64().unwrap_or_default());
			if let Some(cards) = lane["cards"].as_array_mut() {
				for card in cards {
					card["id"] = reference(path, epoch, card["id"].as_u64().unwrap_or_default());
				}
			}
		}
	}
	value
}

/// Resolves a lane by exact title or an opaque id, rejecting ambiguous titles.
#[cfg(desktop)]
fn lane(board: &Board, path: &Path, epoch: u64, spec: &Value) -> Result<usize, String> {
	if let Ok((owner, generation, id)) = decode(spec) {
		if owner != path || generation != epoch {
			return Err(tr!("blocks.board.stale_or_foreign_lane_id_read_the_board_again").into());
		}
		return board
			.lanes
			.iter()
			.position(|l| l.id.0 == id)
			.ok_or_else(|| tr!("blocks.board.no_such_lane").into());
	}
	let title = spec
		.as_str()
		.ok_or_else(|| tr!("blocks.board.lane_must_be_its_exact_title_or_id"))?;
	let mut found = board
		.lanes
		.iter()
		.enumerate()
		.filter(|(_, l)| l.title.as_deref().unwrap_or("") == title);
	let (i, _) = found
		.next()
		.ok_or_else(|| tr!("blocks.board.no_lane_named_title", title = format!("{title:?}")))?;
	if found.next().is_some() {
		return Err(tr!("blocks.board.ambiguous_lane_title_use_its_id_from_read").into());
	}
	Ok(i)
}

/// Applies one validated operation without UI mechanics or partial edits.
#[cfg(desktop)]
fn apply(
	board: &mut Board,
	path: &Path,
	epoch: u64,
	op: &str,
	args: &Value,
) -> Result<Value, String> {
	let card = || -> Result<CardId, String> {
		let (owner, generation, id) = decode(&args["card"])?;
		if owner != path || generation != epoch {
			return Err(tr!("blocks.board.stale_card_id_read_the_board_again").into());
		}
		let id = CardId(id);
		board
			.card(id)
			.ok_or_else(|| tr!("blocks.board.no_such_card"))?;
		Ok(id)
	};
	match op {
		"add" => {
			let at = lane(board, path, epoch, &args["lane"])?;
			let text = title(args, "text")?;
			let text = metadata(text, args)?;
			let subtasks = subtasks(args)?;
			let id = board.insert_card(at, board.lanes[at].cards.len(), &text);
			if let Some(notes) = subtasks {
				board.set_notes(id, &notes);
			}
			Ok(reference(path, epoch, id.0))
		},
		"move" => {
			let id = card()?;
			let at = lane(board, path, epoch, &args["lane"])?;
			let position = position(args)?.unwrap_or(board.lanes[at].cards.len());
			board.move_card(id, at, position);
			Ok(json!(true))
		},
		"check" => {
			let id = card()?;
			let done = args["done"]
				.as_bool()
				.ok_or_else(|| tr!("blocks.board.done_must_be_boolean"))?;
			board.set_done(id, done);
			Ok(json!(true))
		},
		"edit" => {
			let id = card()?;
			let text = if args.get("text").is_some() {
				title(args, "text")?
			} else {
				&board.card(id).expect("card").text
			};
			let text = metadata(text, args)?;
			board.set_text(id, &text);
			Ok(json!(true))
		},
		"remove" => {
			let id = card()?;
			board.remove_card(id);
			Ok(json!(true))
		},
		"add_lane" => {
			let text = title(args, "title")?;
			let at = position(args)?.unwrap_or(board.lanes.len());
			let id = board.insert_lane(at, text);
			Ok(reference(path, epoch, id.0))
		},
		"rename_lane" => {
			let at = lane(board, path, epoch, &args["lane"])?;
			let text = title(args, "title")?;
			board.rename_lane(at, text);
			Ok(json!(true))
		},
		"remove_lane" => {
			let at = lane(board, path, epoch, &args["lane"])?;
			board.remove_lane(at);
			Ok(json!(true))
		},
		_ => {
			Err(tr!("blocks.board.unknown_board_operation_op", op = stencil_i18n::Arg::display(&op)))
		},
	}
}

/// A nonempty single-line title.
#[cfg(desktop)]
fn title<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
	args[key]
		.as_str()
		.filter(|s| !s.trim().is_empty() && !s.contains(['\n', '\r']))
		.ok_or_else(|| {
			tr!(
				"blocks.board.key_must_be_nonempty_single_line_text",
				key = stencil_i18n::Arg::display(&key)
			)
		})
}

/// Optional insertion position, one-based and counted without the moved card.
#[cfg(desktop)]
fn position(args: &Value) -> Result<Option<usize>, String> {
	args
		.get("position")
		.map(|v| {
			v.as_u64()
				.filter(|n| *n > 0)
				.and_then(|n| usize::try_from(n - 1).ok())
				.ok_or_else(|| tr!("blocks.board.position_must_be_a_positive_integer").into())
		})
		.transpose()
}

/// Replaces only supplied metadata; false clears the due date.
#[cfg(desktop)]
fn metadata(text: &str, args: &Value) -> Result<String, String> {
	let tags = args
		.get("tags")
		.map(|v| {
			let values = v
				.as_array()
				.ok_or_else(|| tr!("blocks.board.tags_must_be_an_array"))?;
			values
				.iter()
				.map(|v| {
					let tag = v
						.as_str()
						.ok_or_else(|| tr!("blocks.board.each_tag_must_be_text"))?
						.trim_start_matches('#');
					if tag.is_empty()
						|| !tag
							.chars()
							.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))
						|| tag.chars().all(|c| c.is_ascii_digit())
					{
						return Err(tr!("blocks.board.invalid_tag").into_owned());
					}
					Ok(tag.to_string())
				})
				.collect::<Result<Vec<_>, String>>()
		})
		.transpose()?;
	let due = args
		.get("due")
		.map(|v| {
			if v == &json!(false) || v.is_null() {
				return Ok(None);
			}
			v.as_str()
				.and_then(Date::parse)
				.map(Some)
				.ok_or_else(|| tr!("blocks.board.due_must_be_yyyy_mm_dd_or_false").into_owned())
		})
		.transpose()?;
	Ok(Meta::replace(text, tags.as_deref(), due))
}

/// New-card subtasks as text strings or {text, done} records.
#[cfg(desktop)]
fn subtasks(args: &Value) -> Result<Option<String>, String> {
	args
		.get("subtasks")
		.map(|v| {
			v.as_array()
				.ok_or_else(|| tr!("blocks.board.subtasks_must_be_an_array"))?
				.iter()
				.map(|v| {
					let text = if let Some(s) = v.as_str() {
						s
					} else {
						title(v, "text")?
					};
					if text.trim().is_empty() || text.contains(['\n', '\r']) {
						return Err(tr!("blocks.board.subtask_must_be_single_line_text").into());
					}
					let done = match v.get("done") {
						Some(v) => v
							.as_bool()
							.ok_or_else(|| tr!("blocks.board.subtask_done_must_be_boolean"))?,
						None => false,
					};
					Ok(format!("- [{}] {text}", if done { 'x' } else { ' ' }))
				})
				.collect::<Result<Vec<_>, String>>()
				.map(|s| s.join("\n"))
		})
		.transpose()
}

#[cfg(all(test, desktop))]
mod tests {
	use super::*;

	#[test]
	fn board_api_stable_cards_and_done_lane() {
		let path = Path::new("/board.md");
		let mut board = Board::template();
		let id = apply(&mut board, path, 1, "add", &json!({"lane":"Todo", "text":"Task", "tags":["docs"], "due":"2026-10-03", "subtasks":["Read", {"text":"Write", "done":true}]})).unwrap();
		apply(&mut board, path, 1, "move", &json!({"card":id, "lane":"Doing", "position":1}))
			.unwrap();
		apply(&mut board, path, 1, "check", &json!({"card":id, "done":true})).unwrap();
		let (_, _, raw) = decode(&id).unwrap();
		assert_eq!(board.find(CardId(raw)), Some((2, 0)));
		assert!(board.card(CardId(raw)).unwrap().done());
		assert_eq!(board.card(CardId(raw)).unwrap().subtasks(), Some((1, 2)));
		assert!(apply(&mut board, path, 2, "remove", &json!({"card":id})).is_err());
	}

	#[test]
	fn board_api_errors_do_not_change_model() {
		let path = Path::new("/board.md");
		let mut board = Board::template();
		let before = board.clone();
		assert!(
			apply(
				&mut board,
				path,
				1,
				"add",
				&json!({"lane":"Todo", "text":"bad", "due":"2026-02-30"})
			)
			.is_err()
		);
		assert_eq!(board, before);
		assert!(apply(&mut board, path, 1, "add", &json!({"lane":"Missing", "text":"bad"})).is_err());
		assert_eq!(board, before);
	}

	#[test]
	fn board_api_lane_ids_and_ambiguous_titles() {
		let path = Path::new("/board.md");
		let mut board = Board::template();
		let lane_id =
			apply(&mut board, path, 1, "add_lane", &json!({"title":"Todo", "position":2})).unwrap();
		assert!(
			apply(&mut board, path, 1, "add", &json!({"lane":"Todo", "text":"ambiguous"})).is_err()
		);
		apply(&mut board, path, 1, "rename_lane", &json!({"lane":lane_id, "title":"Review"}))
			.unwrap();
		let card =
			apply(&mut board, path, 1, "add", &json!({"lane":lane_id, "text":"Review task"})).unwrap();
		apply(&mut board, path, 1, "remove_lane", &json!({"lane":lane_id})).unwrap();
		assert!(apply(&mut board, path, 1, "remove", &json!({"card":card})).is_err());
		assert_eq!(board.lanes.len(), 3);
	}

	#[test]
	fn board_api_closed_identity_atomic_write_and_reload() {
		let path = std::env::temp_dir().join(format!(
			"stencil-board-api-{}-{}.md",
			std::process::id(),
			epoch(),
		));
		let original = "\u{feff}# Keep\r\n\r\n## Todo\r\n- [ ] A\r\n\r\n## Done\r\n";
		std::fs::write(&path, original).unwrap();
		let mut files = std::collections::HashMap::new();
		let first = closed(&mut files, &path, "read", &json!({})).unwrap();
		let id = first["lanes"][0]["cards"][0]["id"].clone();
		closed(&mut files, &path, "check", &json!({"card":id,"done":true})).unwrap();
		let after = closed(&mut files, &path, "read", &json!({})).unwrap();
		assert_eq!(after["lanes"][1]["cards"][0]["id"], id);
		let disk = std::fs::read_to_string(&path).unwrap();
		assert!(disk.starts_with("\u{feff}# Keep\r\n"));
		assert!(disk.contains("- [x] A\r\n"));
		assert!(!disk.replace("\r\n", "").contains('\n'));
		std::fs::write(&path, "## Todo\n- [ ] Different\n").unwrap();
		assert!(closed(&mut files, &path, "remove", &json!({"card":id})).is_err());
		assert_eq!(std::fs::read_to_string(&path).unwrap(), "## Todo\n- [ ] Different\n");
		std::fs::remove_file(&path).unwrap();

		let card =
			closed(&mut files, &path, "add", &json!({"lane":"Doing","text":"New file"})).unwrap();
		assert!(std::fs::read_to_string(&path).unwrap().contains("New file"));
		closed(&mut files, &path, "remove", &json!({"card":card})).unwrap();
		std::fs::remove_file(&path).unwrap();
	}
}
