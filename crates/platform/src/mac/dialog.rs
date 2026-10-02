//! Native dialogs as sheets on the window: `NSOpenPanel`, `NSSavePanel`
//! (optionally followed by writing the chosen file) and `NSAlert`.
//!
//! Each request is presented from the main queue once the app callback that
//! asked for it has returned; its completion handler delivers
//! [`Event::Dialog`] through the view's normal dispatch. A window that
//! closed before its sheet showed or ended drops the answer.

use std::{
	cell::Cell,
	path::{Path, PathBuf},
	thread,
};

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::{
	MainThreadMarker, MainThreadOnly,
	rc::{Retained, Weak},
};
use objc2_app_kit::{
	NSAlert, NSAlertStyle, NSControlStateValueOff, NSControlStateValueOn, NSModalResponse,
	NSModalResponseOK, NSOpenPanel, NSSavePanel, NSWindow,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_uniform_type_identifiers::UTType;

use super::view::StencilView;
use crate::{
	Contents, DialogId, DialogResult, Event, FileFilter, MessageBox, MessageKind, OpenDialog, Pick,
	SaveDialog,
};

/// `NSAlertFirstButtonReturn`: the response of the first button; later
/// buttons count up from it.
const FIRST_BUTTON: NSModalResponse = 1000;

/// Shows an open panel for `dialog` as a sheet on `view`'s window;
/// [`DialogResult::Open`] follows.
pub fn open(view: &StencilView, dialog: &OpenDialog) -> DialogId {
	let id = DialogId::next();
	let dialog = dialog.clone();
	present(view, move |view, window| {
		let panel = NSOpenPanel::openPanel(view.mtm());
		let (files, directories) = match dialog.pick {
			Pick::Files => (true, false),
			Pick::Directories => (false, true),
			Pick::Both => (true, true),
		};
		panel.setCanChooseFiles(files);
		panel.setCanChooseDirectories(directories);
		panel.setAllowsMultipleSelection(dialog.multiple);
		configure(
			&panel,
			dialog.title.as_deref(),
			dialog.message.as_deref(),
			dialog.button.as_deref(),
			dialog.directory.as_deref(),
			dialog.show_hidden,
		);
		if files
			&& let Some(types) = extensions(&dialog.filters)
				.as_deref()
				.and_then(content_types)
		{
			panel.setAllowedContentTypes(&types);
		}
		let view = Weak::from(view);
		// Taken by the handler: breaks the panel → handler → panel cycle.
		let held = Cell::new(Some(panel.clone()));
		let handler = RcBlock::new(move |response: NSModalResponse| {
			let Some(panel) = held.take() else { return };
			let files = if response == NSModalResponseOK {
				panel
					.URLs()
					.iter()
					.filter_map(|url| url.to_file_path())
					.collect()
			} else {
				Vec::new()
			};
			deliver(&view, id, DialogResult::Open { files, blobs: Vec::new() });
		});
		panel.beginSheetModalForWindow_completionHandler(window, &handler);
	});
	id
}

/// Shows a save panel for `dialog` as a sheet on `view`'s window;
/// [`DialogResult::Save`] follows, or, with `contents`, the chosen file is
/// written on a background thread and [`DialogResult::Written`] follows.
pub fn save(view: &StencilView, dialog: &SaveDialog, contents: Option<Contents>) -> DialogId {
	let id = DialogId::next();
	let dialog = dialog.clone();
	present(view, move |view, window| {
		let panel = NSSavePanel::savePanel(view.mtm());
		panel.setCanCreateDirectories(true);
		configure(
			&panel,
			dialog.title.as_deref(),
			dialog.message.as_deref(),
			dialog.button.as_deref(),
			dialog.directory.as_deref(),
			dialog.show_hidden,
		);
		let extensions = extensions(&dialog.filters);
		if let Some(types) = extensions.as_deref().and_then(content_types) {
			panel.setAllowedContentTypes(&types);
		}
		if let Some(name) = &dialog.name {
			// The panel would append the type's preferred extension (`jpeg`
			// for `jpg`), not the filter's.
			let name = with_extension(name, extensions.as_deref());
			panel.setNameFieldStringValue(&NSString::from_str(&name));
		}
		let view = Weak::from(view);
		let held = Cell::new(Some((panel.clone(), contents)));
		let handler = RcBlock::new(move |response: NSModalResponse| {
			let Some((panel, contents)) = held.take() else {
				return;
			};
			let path = (response == NSModalResponseOK)
				.then(|| panel.URL())
				.flatten()
				.and_then(|url| url.to_file_path());
			match (contents, path) {
				(None, path) => deliver(&view, id, DialogResult::Save(path)),
				(Some(_), None) => deliver(&view, id, DialogResult::Written(Ok(false))),
				(Some(contents), Some(path)) => write_file(view.clone(), id, path, contents),
			}
		});
		panel.beginSheetModalForWindow_completionHandler(window, &handler);
	});
	id
}

/// Shows `message` as an alert sheet on `view`'s window;
/// [`DialogResult::Message`] follows.
pub fn message_box(view: &StencilView, message: &MessageBox) -> DialogId {
	let id = DialogId::next();
	let message = message.clone();
	present(view, move |view, window| {
		let alert = NSAlert::new(view.mtm());
		alert.setAlertStyle(style(message.kind));
		alert.setMessageText(&NSString::from_str(&message.message));
		if let Some(detail) = &message.detail {
			alert.setInformativeText(&NSString::from_str(detail));
		}
		let labels = if message.buttons.is_empty() {
			vec![String::from("OK")]
		} else {
			message
				.buttons
				.iter()
				.map(|label| plain_label(label))
				.collect()
		};
		for (index, label) in labels.iter().enumerate() {
			let button = alert.addButtonWithTitle(&NSString::from_str(label));
			// Explicit equivalents replace AppKit's (Return on the first button,
			// Escape on one titled "Cancel").
			let key = if index == message.default {
				"\r"
			} else if Some(index) == message.cancel {
				"\u{1b}"
			} else {
				""
			};
			button.setKeyEquivalent(&NSString::from_str(key));
		}
		if let Some((label, checked)) = &message.checkbox {
			alert.setShowsSuppressionButton(true);
			if let Some(checkbox) = alert.suppressionButton() {
				checkbox.setTitle(&NSString::from_str(&plain_label(label)));
				checkbox.setState(if *checked {
					NSControlStateValueOn
				} else {
					NSControlStateValueOff
				});
			}
		}
		let view = Weak::from(view);
		let count = labels.len();
		let (default, cancel) = (message.default, message.cancel);
		let held = Cell::new(Some(alert.clone()));
		let handler = RcBlock::new(move |response: NSModalResponse| {
			let Some(alert) = held.take() else { return };
			let checked = alert.showsSuppressionButton()
				&& alert
					.suppressionButton()
					.is_some_and(|checkbox| checkbox.state() == NSControlStateValueOn);
			let button = button_for(response, count, default, cancel);
			deliver(&view, id, DialogResult::Message { button, checked });
		});
		alert.beginSheetModalForWindow_completionHandler(window, Some(&handler));
	});
	id
}

/// Runs `show` with the view and its window from the main queue, after the
/// current app callback returned; dropped when the window closed meanwhile.
fn present(view: &StencilView, show: impl FnOnce(&StencilView, &NSWindow) + 'static) {
	let bound = MainThreadBound::new((Weak::from(view), show), view.mtm());
	DispatchQueue::main().exec_async(move || {
		let Some(mtm) = MainThreadMarker::new() else {
			return;
		};
		let (view, show) = bound.into_inner(mtm);
		if let Some(view) = view.load()
			&& view.is_attached()
			&& let Some(window) = view.window()
		{
			tracing::debug!("dialog presented");
			show(&view, &window);
		} else {
			tracing::debug!("dialog dropped, its window is gone");
		}
	});
}

/// Delivers a dialog's answer to its window's app, if the window is open.
fn deliver(view: &Weak<StencilView>, id: DialogId, result: DialogResult) {
	if let Some(view) = view.load() {
		tracing::debug!("dialog answered");
		view.dispatch(Event::Dialog { id, result });
	} else {
		tracing::debug!("dialog answer dropped, its window is gone");
	}
}

/// Writes `contents` to `path` on a background thread, then delivers
/// [`DialogResult::Written`] on the main thread.
fn write_file(view: Weak<StencilView>, id: DialogId, path: PathBuf, contents: Contents) {
	let Some(mtm) = MainThreadMarker::new() else {
		return;
	};
	let view = MainThreadBound::new(view, mtm);
	thread::Builder::new()
		.name("stencil-dialog-write".into())
		.spawn(move || {
			let span = tracing::debug_span!("dialog_write", bytes = contents.len()).entered();
			let result = std::fs::write(&path, &contents)
				.map(|()| true)
				.map_err(|error| error.to_string());
			if let Err(error) = &result {
				tracing::warn!(error = %error, "cannot write the saved file");
			}
			drop(span);
			DispatchQueue::main().exec_async(move || {
				if let Some(mtm) = MainThreadMarker::new() {
					deliver(&view.into_inner(mtm), id, DialogResult::Written(result));
				}
			});
		})
		.expect("cannot spawn the dialog write thread");
}

/// Sets the settings shared by open and save panels.
fn configure(
	panel: &NSSavePanel,
	title: Option<&str>,
	message: Option<&str>,
	button: Option<&str>,
	directory: Option<&Path>,
	show_hidden: bool,
) {
	if let Some(title) = title {
		panel.setTitle(Some(&NSString::from_str(title)));
	}
	if let Some(message) = message {
		panel.setMessage(Some(&NSString::from_str(message)));
	}
	if let Some(button) = button {
		panel.setPrompt(Some(&NSString::from_str(&plain_label(button))));
	}
	if let Some(url) = directory.and_then(NSURL::from_directory_path) {
		panel.setDirectoryURL(Some(&url));
	}
	panel.setShowsHiddenFiles(show_hidden);
}

/// The content types of `extensions`, in order; `None` when none is valid.
fn content_types(extensions: &[String]) -> Option<Retained<NSArray<UTType>>> {
	let types: Vec<_> = extensions
		.iter()
		.filter_map(|extension| UTType::typeWithFilenameExtension(&NSString::from_str(extension)))
		.collect();
	(!types.is_empty()).then(|| NSArray::from_retained_slice(&types))
}

/// Every filter's extensions in order without leading `*.` or `.`, blanks
/// and repeats (ignoring case); `None` when any is `*` or none remain.
fn extensions(filters: &[FileFilter]) -> Option<Vec<String>> {
	let mut out: Vec<String> = Vec::new();
	for extension in filters.iter().flat_map(|filter| &filter.extensions) {
		let extension = extension.trim();
		let extension = extension
			.strip_prefix("*.")
			.or_else(|| extension.strip_prefix('.'))
			.unwrap_or(extension);
		if extension == "*" {
			return None;
		}
		if !extension.is_empty() && !out.iter().any(|seen| seen.eq_ignore_ascii_case(extension)) {
			out.push(extension.to_owned());
		}
	}
	(!out.is_empty()).then_some(out)
}

/// `name` with the first of `extensions` appended when it has none.
fn with_extension(name: &str, extensions: Option<&[String]>) -> String {
	match extensions.and_then(<[String]>::first) {
		Some(extension) if !name.is_empty() && Path::new(name).extension().is_none() => {
			format!("{name}.{extension}")
		},
		_ => name.to_owned(),
	}
}

/// The alert style of `kind`: critical (caution badge) for warnings and
/// errors, like Electron.
const fn style(kind: MessageKind) -> NSAlertStyle {
	match kind {
		MessageKind::None => NSAlertStyle::Warning,
		MessageKind::Info | MessageKind::Question => NSAlertStyle::Informational,
		MessageKind::Warning | MessageKind::Error => NSAlertStyle::Critical,
	}
}

/// The chosen button of `count` for an alert's `response`; any other end of
/// the sheet (the window closing) picks `cancel`, else `default`.
fn button_for(
	response: NSModalResponse,
	count: usize,
	default: usize,
	cancel: Option<usize>,
) -> usize {
	usize::try_from(response - FIRST_BUTTON)
		.ok()
		.filter(|&index| index < count)
		.unwrap_or_else(|| cancel.unwrap_or(default))
}

/// `label` without Windows access-key marks (`&&` is a literal `&`).
fn plain_label(label: &str) -> String {
	let mut out = String::with_capacity(label.len());
	let mut chars = label.chars();
	while let Some(ch) = chars.next() {
		if ch != '&' {
			out.push(ch);
		} else if let Some(next) = chars.next() {
			out.push(next);
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	fn filter(extensions: &[&str]) -> FileFilter {
		FileFilter {
			name:       String::from("Files"),
			extensions: extensions
				.iter()
				.map(|&extension| extension.to_owned())
				.collect(),
		}
	}

	#[test]
	fn extensions_merge_filters_in_order_without_dots_or_repeats() {
		let filters = [filter(&["png", "*.JPG", " .gif "]), filter(&["jpg", "", "webp"])];
		assert_eq!(extensions(&filters).unwrap(), ["png", "JPG", "gif", "webp"]);
	}

	#[test]
	fn a_wildcard_or_no_extension_allows_any_file() {
		assert_eq!(extensions(&[filter(&["png"]), filter(&["*"])]), None);
		assert_eq!(extensions(&[filter(&["*.*"])]), None);
		assert_eq!(extensions(&[filter(&[])]), None);
		assert_eq!(extensions(&[]), None);
	}

	#[test]
	fn save_names_without_an_extension_get_the_first_filters() {
		let extensions = [String::from("jpg"), String::from("png")];
		assert_eq!(with_extension("photo", Some(&extensions)), "photo.jpg");
		assert_eq!(with_extension("photo.png", Some(&extensions)), "photo.png");
		assert_eq!(with_extension("photo", None), "photo");
	}

	#[test]
	fn unknown_alert_responses_fall_back_to_cancel_then_default() {
		assert_eq!(button_for(FIRST_BUTTON + 2, 3, 0, Some(1)), 2);
		assert_eq!(button_for(FIRST_BUTTON + 3, 3, 0, Some(1)), 1);
		assert_eq!(button_for(-1000, 3, 2, None), 2);
	}
}
