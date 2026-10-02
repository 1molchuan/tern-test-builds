//! The user's number conventions as the system formats numbers: the
//! decimal and digit-group separators of the effective numeric locale
//! (macOS/iOS `CFLocaleCopyCurrent`, the regional settings on Windows
//! `GetLocaleInfoEx(LOCALE_NAME_USER_DEFAULT)`, `LC_ALL`/`LC_NUMERIC`/
//! `LANG` on Linux through `newlocale`, which leaves the process locale
//! alone). The web has none.

/// A locale's number separators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberFormat {
	/// Between the integer and the fraction (`.`, `,`).
	pub decimal: char,
	/// Between digit groups (`,`, `.`, U+00A0, U+202F, `'`); `None` when
	/// the locale writes none.
	pub group:   Option<char>,
}

impl NumberFormat {
	/// The format of separator texts (their first characters).
	#[cfg_attr(
		not(any(target_vendor = "apple", windows, target_os = "linux", test)),
		expect(dead_code, reason = "no system query on this target")
	)]
	fn of(decimal: &str, group: &str) -> Option<Self> {
		let decimal = decimal.chars().next()?;
		Some(Self { decimal, group: group.chars().next() })
	}
}

/// The user's number format, or `None` where the system can't tell.
pub fn number_format() -> Option<NumberFormat> {
	let format = imp::number_format();
	if format.is_none() {
		tracing::debug!("no system number format");
	}
	format
}

#[cfg(target_vendor = "apple")]
mod imp {
	use std::ffi::c_void;

	use super::NumberFormat;

	type CFTypeRef = *const c_void;
	type CFStringRef = *const c_void;
	type CFIndex = isize;

	#[link(name = "CoreFoundation", kind = "framework")]
	unsafe extern "C" {
		static kCFLocaleDecimalSeparator: CFStringRef;
		static kCFLocaleGroupingSeparator: CFStringRef;
		fn CFLocaleCopyCurrent() -> CFTypeRef;
		fn CFLocaleGetValue(locale: CFTypeRef, key: CFStringRef) -> CFTypeRef;
		fn CFStringGetLength(string: CFStringRef) -> CFIndex;
		fn CFStringGetCharacterAtIndex(string: CFStringRef, index: CFIndex) -> u16;
		fn CFRelease(object: CFTypeRef);
	}

	/// The text of a `CFString` (UTF-16, lossily).
	fn text(string: CFStringRef) -> String {
		if string.is_null() {
			return String::new();
		}
		// SAFETY: `string` is a live CFString owned by the locale.
		let len = unsafe { CFStringGetLength(string) };
		let units: Vec<u16> = (0..len)
			.map(|i| {
				// SAFETY: `i` is within the live string.
				unsafe { CFStringGetCharacterAtIndex(string, i) }
			})
			.collect();
		String::from_utf16_lossy(&units)
	}

	pub(super) fn number_format() -> Option<NumberFormat> {
		// SAFETY: plain CoreFoundation calls; the copied locale is released
		// after its values (which it owns) are read.
		unsafe {
			let locale = CFLocaleCopyCurrent();
			if locale.is_null() {
				return None;
			}
			let decimal = text(CFLocaleGetValue(locale, kCFLocaleDecimalSeparator));
			let group = text(CFLocaleGetValue(locale, kCFLocaleGroupingSeparator));
			CFRelease(locale);
			NumberFormat::of(&decimal, &group)
		}
	}
}

#[cfg(windows)]
mod imp {
	use windows_sys::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SDECIMAL, LOCALE_STHOUSAND};

	use super::NumberFormat;

	/// Units of the answer buffer (separators are at most four).
	const UNITS: usize = 16;

	/// The user default locale's `kind` text.
	fn info(kind: u32) -> String {
		let mut buf = [0u16; UNITS];
		// SAFETY: a null name is LOCALE_NAME_USER_DEFAULT; `buf` holds
		// UNITS units.
		let n = unsafe { GetLocaleInfoEx(std::ptr::null(), kind, buf.as_mut_ptr(), UNITS as i32) };
		// The count includes the terminating NUL; 0 is a failure.
		let n = usize::try_from(n).unwrap_or(0).saturating_sub(1).min(UNITS);
		String::from_utf16_lossy(&buf[..n])
	}

	pub(super) fn number_format() -> Option<NumberFormat> {
		NumberFormat::of(&info(LOCALE_SDECIMAL), &info(LOCALE_STHOUSAND))
	}
}

#[cfg(target_os = "linux")]
mod imp {
	use std::ffi::CStr;

	use super::NumberFormat;

	/// `item`'s text in `locale`.
	fn info(locale: libc::locale_t, item: libc::nl_item) -> String {
		// SAFETY: `locale` is live; the result is a NUL-terminated string
		// valid until the locale is freed.
		let p = unsafe { libc::nl_langinfo_l(item, locale) };
		if p.is_null() {
			return String::new();
		}
		// SAFETY: as above.
		unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
	}

	pub(super) fn number_format() -> Option<NumberFormat> {
		// SAFETY: `""` takes the category from the environment; a null
		// base makes a new object, freed below.
		let locale =
			unsafe { libc::newlocale(libc::LC_NUMERIC_MASK, c"".as_ptr(), std::ptr::null_mut()) };
		if locale.is_null() {
			tracing::warn!("newlocale failed; no numeric locale");
			return None;
		}
		let format = NumberFormat::of(&info(locale, libc::RADIXCHAR), &info(locale, libc::THOUSEP));
		// SAFETY: made by newlocale above and no longer used.
		unsafe { libc::freelocale(locale) };
		format
	}
}

#[cfg(not(any(target_vendor = "apple", windows, target_os = "linux")))]
mod imp {
	use super::NumberFormat;

	pub(super) const fn number_format() -> Option<NumberFormat> {
		None
	}
}

#[cfg(test)]
mod tests {
	use super::NumberFormat;

	#[test]
	fn separators_take_their_first_character() {
		assert_eq!(
			NumberFormat::of(",", "\u{a0}"),
			Some(NumberFormat { decimal: ',', group: Some('\u{a0}') })
		);
		assert_eq!(NumberFormat::of(".", ""), Some(NumberFormat { decimal: '.', group: None }));
		assert_eq!(NumberFormat::of("", ","), None);
	}
}
