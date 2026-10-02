//! App-level events: files and URLs the system asks the app to open
//! (`application:openURLs:`) and launches forwarded by
//! [`single_instance`](crate::single_instance). Each goes to the key window,
//! else the first open window; events arriving before the first window
//! opens wait for it.

use std::cell::RefCell;

use dispatch2::DispatchQueue;
use objc2::runtime::AnyObject;
use objc2_foundation::{MainThreadMarker, NSArray, NSDictionary, NSURL, NSUserDefaults, ns_string};

use super::window;
use crate::{Event, instance};

thread_local! {
	/// Events that arrived while no window was open.
	static PENDING: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

/// Prepares app-level events before the event loop starts: keeps AppKit
/// from turning command-line arguments into open requests (the app reads
/// its own arguments; `NSTreatUnknownArgumentsAsOpen` must be the string
/// `NO`), and has forwarded launches delivered on the main queue.
pub fn install() {
	let no: &AnyObject = ns_string!("NO");
	let defaults = NSDictionary::from_slices(&[ns_string!("NSTreatUnknownArgumentsAsOpen")], &[no]);
	// SAFETY: string keys to property-list values, as `registerDefaults:`
	// expects.
	unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&defaults) };
	instance::set_waker(Box::new(|| DispatchQueue::main().exec_async(forward_launches)));
}

/// Delivers the launches forwarded by later instances.
fn forward_launches() {
	let Some(mtm) = MainThreadMarker::new() else {
		return;
	};
	tracing::debug!("forwarded launch delivered");
	for launch in instance::take() {
		deliver(mtm, Event::SecondInstance { args: launch.args, cwd: launch.cwd });
	}
}

/// `application:openURLs:`: the file URLs as one [`Event::OpenFiles`], then
/// each other URL as an [`Event::OpenUrl`].
pub fn open_urls(mtm: MainThreadMarker, urls: &NSArray<NSURL>) {
	let mut files = Vec::new();
	let mut others = Vec::new();
	for url in urls {
		if url.isFileURL() {
			files.extend(url.filePathURL().and_then(|url| url.to_file_path()));
		} else if let Some(text) = url.absoluteString() {
			others.push(text.to_string());
		}
	}
	tracing::debug!(files = files.len(), urls = others.len(), "open request");
	if !files.is_empty() {
		deliver(mtm, Event::OpenFiles(files));
	}
	for url in others {
		deliver(mtm, Event::OpenUrl(url));
	}
}

/// Delivers `event` to the key (or first) window, or keeps it until a
/// window opens.
fn deliver(mtm: MainThreadMarker, event: Event) {
	match window::front_view(mtm) {
		Some(view) => {
			view.dispatch(event);
		},
		None => PENDING.with(|pending| pending.borrow_mut().push(event)),
	}
}

/// Delivers the events that arrived before a window was open (called once
/// the first window opened).
pub fn flush(mtm: MainThreadMarker) {
	let pending = PENDING.with(|pending| pending.take());
	for event in pending {
		deliver(mtm, event);
	}
}
