//! Website data stores and their cookies ([`WebStore`]): pages of the
//! default store keep their data in `WebKit`'s default `WKWebsiteDataStore`;
//! each profile name keeps its cookies and storage in a persistent store of
//! its own (`dataStoreForIdentifier:`, macOS 14 and later, with a stable id
//! derived from the name), or in a non-persistent store shared by its views
//! for the process's life on older systems; a private page gets a fresh
//! non-persistent store of its own. [`erase`] empties a store
//! (`removeDataOfTypes:modifiedSince:completionHandler:`).

use std::{cell::RefCell, collections::HashMap};

use block2::RcBlock;
use objc2::{AnyThread, ClassType, MainThreadMarker, rc::Retained, sel};
#[cfg(feature = "webview-drive")]
use objc2::{Message, runtime::AnyObject};
use objc2_foundation::{NSDate, NSString, NSUUID};
#[cfg(feature = "webview-drive")]
use objc2_foundation::{
	NSArray, NSDictionary, NSHTTPCookie, NSHTTPCookieDomain, NSHTTPCookieExpires, NSHTTPCookieName,
	NSHTTPCookiePath, NSHTTPCookiePropertyKey, NSHTTPCookieSameSiteLax, NSHTTPCookieSameSitePolicy,
	NSHTTPCookieSameSiteStrict, NSHTTPCookieSecure, NSHTTPCookieValue,
};
use objc2_web_kit::WKWebsiteDataStore;
#[cfg(feature = "webview-drive")]
use objc2_web_kit::WKHTTPCookieStore;
use stencil_encoding::hex;

#[cfg(feature = "webview-drive")]
use super::webview::Target;
use crate::WebStore;
#[cfg(feature = "webview-drive")]
use crate::{WebAnswer, WebCookie, WebViewEvent};

thread_local! {
	/// The stores handed out, by profile name.
	static STORES: RefCell<HashMap<String, Retained<WKWebsiteDataStore>>> = RefCell::new(HashMap::new());
}

/// The website data store a new view keeping its data in `store` uses: the
/// one its pages share ([`shared`]), or for a private page a fresh
/// non-persistent one of its own.
pub fn for_view(store: WebStore<'_>, mtm: MainThreadMarker) -> Retained<WKWebsiteDataStore> {
	shared(store, mtm).unwrap_or_else(|| {
		// SAFETY: a plain class constructor on the main thread.
		unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) }
	})
}

/// The website data store every page of `store` shares: the default one or
/// profile `name`'s ([`store`]); `None` for a private one (each private
/// page has its own).
pub fn shared(store: WebStore<'_>, mtm: MainThreadMarker) -> Option<Retained<WKWebsiteDataStore>> {
	match store {
		// SAFETY: a plain class getter on the main thread.
		WebStore::Default => Some(unsafe { WKWebsiteDataStore::defaultDataStore(mtm) }),
		WebStore::Named(name) => Some(self::store(name, mtm)),
		WebStore::Private => None,
	}
}

/// Erases every cookie, storage and cache entry of `data`, then runs
/// `then` on the main thread.
pub fn erase(data: &WKWebsiteDataStore, mtm: MainThreadMarker, then: impl Fn() + 'static) {
	let done = RcBlock::new(move || {
		tracing::debug!("website data erased");
		then();
	});
	// SAFETY: plain class and property reads on the main thread; WebKit
	// copies the block and calls it on the main thread.
	unsafe {
		let all = WKWebsiteDataStore::allWebsiteDataTypes(mtm);
		data.removeDataOfTypes_modifiedSince_completionHandler(&all, &NSDate::distantPast(), &done);
	}
}

/// The website data store of profile `name`.
fn store(name: &str, mtm: MainThreadMarker) -> Retained<WKWebsiteDataStore> {
	STORES.with_borrow_mut(|stores| {
		stores
			.entry(name.to_owned())
			.or_insert_with(|| {
				let persistent = WKWebsiteDataStore::class()
					.metaclass()
					.responds_to(sel!(dataStoreForIdentifier:));
				// (`NSUUID::from_bytes` fails objc2's message verification.)
				let id = NSUUID::initWithUUIDString(
					NSUUID::alloc(),
					&NSString::from_str(&uuid_text(profile_id(name))),
				);
				if persistent && let Some(id) = id {
					tracing::debug!(persistent = true, "website data store opened");
					// SAFETY: the selector exists (checked above); a valid UUID.
					unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&id, mtm) }
				} else {
					tracing::debug!(persistent = false, "website data store opened");
					// SAFETY: a plain class constructor on the main thread.
					unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) }
				}
			})
			.clone()
	})
}

/// The data store id of profile `name`: the same for a name in every run
/// (FNV-1a, 128 bits, as an RFC 9562 version 8 UUID).
fn profile_id(name: &str) -> [u8; 16] {
	/// The 128-bit FNV offset basis.
	const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
	/// The 128-bit FNV prime.
	const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
	let hash = "stencil.webview.profile:"
		.bytes()
		.chain(name.bytes())
		.fold(OFFSET, |hash, byte| (hash ^ u128::from(byte)).wrapping_mul(PRIME));
	let mut id = hash.to_be_bytes();
	id[6] = (id[6] & 0x0f) | 0x80;
	id[8] = (id[8] & 0x3f) | 0x80;
	id
}

/// `id` in the UUID text form (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
fn uuid_text(id: [u8; 16]) -> String {
	let d = hex::encode(&id);
	format!("{}-{}-{}-{}-{}", &d[..8], &d[8..12], &d[12..16], &d[16..20], &d[20..])
}

/// Every cookie of `cookies`, answered to `target` as call `call`.
#[cfg(feature = "webview-drive")]
pub fn all(cookies: &WKHTTPCookieStore, target: Target, call: u64) {
	let done = RcBlock::new(move |list: std::ptr::NonNull<NSArray<NSHTTPCookie>>| {
		// SAFETY: WebKit hands a valid array for the call's duration.
		let list = unsafe { list.as_ref() };
		tracing::debug!(count = list.len(), "cookies read");
		let result = Ok(WebAnswer::Cookies(list.iter().map(|c| cookie(&c)).collect()));
		target.report(WebViewEvent::Answer { call, result });
	});
	// SAFETY: WebKit copies the block and calls it on the main thread.
	unsafe { cookies.getAllCookies(&done) };
}

/// Stores `cookie`, answered to `target` as call `call`; an invalid cookie
/// answers at once.
#[cfg(feature = "webview-drive")]
pub fn set(
	cookies: &WKHTTPCookieStore,
	cookie: &WebCookie,
	target: Target,
	call: u64,
) -> Option<Result<WebAnswer, String>> {
	let Some(native) = native(cookie) else {
		tracing::debug!("a cookie was not valid");
		return Some(Err(format!(
			"the cookie {:?} of {:?} is not valid",
			cookie.name, cookie.domain
		)));
	};
	let done = RcBlock::new(move || {
		tracing::debug!("cookie stored");
		target.report(WebViewEvent::Answer { call, result: Ok(WebAnswer::Done) });
	});
	// SAFETY: WebKit copies the block and calls it on the main thread.
	unsafe { cookies.setCookie_completionHandler(&native, Some(&done)) };
	None
}

/// Deletes the cookie called `name` of `domain` and `path` (none is no
/// error), answered to `target` as call `call`.
#[cfg(feature = "webview-drive")]
pub fn delete(
	cookies: &WKHTTPCookieStore,
	name: String,
	domain: String,
	path: String,
	target: Target,
	call: u64,
) {
	let store = cookies.retain();
	let found = RcBlock::new(move |list: std::ptr::NonNull<NSArray<NSHTTPCookie>>| {
		// SAFETY: WebKit hands a valid array for the call's duration.
		let list = unsafe { list.as_ref() };
		let matching = list.iter().find(|c| {
			c.name().to_string() == name
				&& c.domain().to_string() == domain
				&& c.path().to_string() == path
		});
		let target = target.clone();
		let deleted = matching.is_some();
		let done = RcBlock::new(move || {
			tracing::debug!(deleted, "cookie delete finished");
			target.report(WebViewEvent::Answer { call, result: Ok(WebAnswer::Done) });
		});
		match matching {
			// SAFETY: WebKit copies the block and calls it on the main thread.
			Some(found) => unsafe { store.deleteCookie_completionHandler(&found, Some(&done)) },
			None => done.call(()),
		}
	});
	// SAFETY: WebKit copies the block and calls it on the main thread.
	unsafe { cookies.getAllCookies(&found) };
}

/// `cookie` as a [`WebCookie`].
#[cfg(feature = "webview-drive")]
fn cookie(cookie: &NSHTTPCookie) -> WebCookie {
	let same_site = cookie.sameSitePolicy().map(|policy| {
		let policy = policy.to_string();
		let mut chars = policy.chars();
		chars
			.next()
			.map_or_default(|first| first.to_uppercase().chain(chars).collect())
	});
	WebCookie {
		name: cookie.name().to_string(),
		value: cookie.value().to_string(),
		domain: cookie.domain().to_string(),
		path: cookie.path().to_string(),
		expires: cookie
			.expiresDate()
			.map(|date| date.timeIntervalSince1970()),
		http_only: cookie.isHTTPOnly(),
		secure: cookie.isSecure(),
		same_site,
	}
}

/// `cookie` as an `NSHTTPCookie`, when Foundation takes it.
#[cfg(feature = "webview-drive")]
fn native(cookie: &WebCookie) -> Option<Retained<NSHTTPCookie>> {
	/// `true` as cookie properties spell it.
	const YES: &str = "TRUE";
	let text = |s: &str| -> Retained<AnyObject> {
		Retained::into_super(Retained::into_super(NSString::from_str(s)))
	};
	// SAFETY: immutable Foundation constants.
	let mut keys: Vec<&NSHTTPCookiePropertyKey> =
		unsafe { vec![NSHTTPCookieName, NSHTTPCookieValue, NSHTTPCookieDomain, NSHTTPCookiePath] };
	let mut values =
		vec![text(&cookie.name), text(&cookie.value), text(&cookie.domain), text(&cookie.path)];
	if let Some(expires) = cookie.expires {
		// SAFETY: an immutable Foundation constant.
		keys.push(unsafe { NSHTTPCookieExpires });
		values.push(Retained::into_super(Retained::into_super(
			NSDate::dateWithTimeIntervalSince1970(expires),
		)));
	}
	if cookie.secure {
		// SAFETY: an immutable Foundation constant.
		keys.push(unsafe { NSHTTPCookieSecure });
		values.push(text(YES));
	}
	let http_only = NSString::from_str("HttpOnly");
	if cookie.http_only {
		// CFNetwork's `HttpOnly` property; Foundation names no constant.
		keys.push(&http_only);
		values.push(text(YES));
	}
	if let Some(policy) = &cookie.same_site {
		// SAFETY: immutable Foundation constants.
		let policy = unsafe {
			match policy.to_ascii_lowercase().as_str() {
				"lax" => Some(NSHTTPCookieSameSiteLax),
				"strict" => Some(NSHTTPCookieSameSiteStrict),
				_ => None,
			}
		};
		if let Some(policy) = policy {
			// SAFETY: an immutable Foundation constant.
			keys.push(unsafe { NSHTTPCookieSameSitePolicy });
			values.push(text(&policy.to_string()));
		}
	}
	let values: Vec<&AnyObject> = values.iter().map(|v| &**v).collect();
	let properties = NSDictionary::from_slices(&keys, &values);
	// SAFETY: a dictionary of cookie property keys to strings and a date.
	unsafe { NSHTTPCookie::cookieWithProperties(&properties) }
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn profile_ids_are_stable_distinct_version_8_uuids() {
		let agent = profile_id("agent");
		assert_eq!(agent, profile_id("agent"));
		assert_ne!(agent, profile_id("agent2"));
		assert_eq!(agent[6] >> 4, 8, "version 8");
		assert_eq!(agent[8] >> 6, 0b10, "RFC 9562 variant");
		// The id names the profile's data on disk: it must never change.
		assert_eq!(uuid_text(agent), uuid_text(profile_id("agent")));
		assert_eq!(uuid_text([0xab; 16]), "abababab-abab-abab-abab-abababababab");
	}
}
