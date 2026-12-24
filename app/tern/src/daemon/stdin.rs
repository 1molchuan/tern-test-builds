//! Text a command reads from its standard input.
//!
//! Elsewhere that is UTF-8. On Windows `cmd` pipes the bytes of the console's
//! code page, and PowerShell those of its `$OutputEncoding`, a byte order
//! mark in front.

use std::io;

use encoding_rs::Encoding;

/// All of `from` as text.
///
/// # Errors
/// When it cannot be read, or is text in no encoding known here.
pub(super) fn read_text(mut from: impl io::Read) -> io::Result<String> {
	if !cfg!(windows) {
		return io::read_to_string(from);
	}
	let mut bytes = Vec::new();
	from.read_to_end(&mut bytes)?;
	decode(&bytes, code_page())
}

/// `bytes` as text: by their byte order mark, which goes; else UTF-8; else
/// Windows' code page `page`. Never a guess: bytes that are none of these are
/// refused rather than half read.
fn decode(bytes: &[u8], page: Option<u32>) -> io::Result<String> {
	let read = |encoding: &'static Encoding, bytes| {
		encoding
			.decode_without_bom_handling_and_without_replacement(bytes)
			.map(String::from)
	};
	let text = if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
		read(encoding_rs::UTF_8, rest)
	} else if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
		read(encoding_rs::UTF_16LE, rest)
	} else {
		read(encoding_rs::UTF_8, bytes).or_else(|| read(page.and_then(encoding_of)?, bytes))
	};
	text.ok_or_else(|| {
		let why = match page {
			Some(page) => format!("standard input is neither UTF-8 nor text in code page {page}"),
			None => String::from("stream did not contain valid UTF-8"),
		};
		io::Error::new(io::ErrorKind::InvalidData, why)
	})
}

/// The encoding of Windows' code page `page`; `None` for UTF-8's own, tried
/// already, and those nobody but old consoles uses (437, 850).
const fn encoding_of(page: u32) -> Option<&'static Encoding> {
	Some(match page {
		866 => encoding_rs::IBM866,
		874 => encoding_rs::WINDOWS_874,
		932 => encoding_rs::SHIFT_JIS,
		936 => encoding_rs::GBK,
		949 => encoding_rs::EUC_KR,
		950 => encoding_rs::BIG5,
		1250 => encoding_rs::WINDOWS_1250,
		1251 => encoding_rs::WINDOWS_1251,
		1252 => encoding_rs::WINDOWS_1252,
		1253 => encoding_rs::WINDOWS_1253,
		1254 => encoding_rs::WINDOWS_1254,
		1255 => encoding_rs::WINDOWS_1255,
		1256 => encoding_rs::WINDOWS_1256,
		1257 => encoding_rs::WINDOWS_1257,
		1258 => encoding_rs::WINDOWS_1258,
		54936 => encoding_rs::GB18030,
		_ => return None,
	})
}

/// The code page of the console's input, else the system's.
#[cfg(windows)]
fn code_page() -> Option<u32> {
	use windows_sys::Win32::{Globalization::GetACP, System::Console::GetConsoleCP};

	// SAFETY: it takes no arguments, and answers 0 without a console.
	let page = unsafe { GetConsoleCP() };
	if page != 0 {
		return Some(page);
	}
	// SAFETY: it takes no arguments and cannot fail.
	Some(unsafe { GetACP() })
}

#[cfg(not(windows))]
const fn code_page() -> Option<u32> {
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	const TEXT: &str = "检查“登录”\r\n第二行 $HOME %PATH%\r\n";

	#[test]
	fn what_windows_shells_pipe_reads_as_it_was_written() {
		let (gbk, ..) = encoding_rs::GBK.encode(TEXT);
		assert!(std::str::from_utf8(&gbk).is_err());
		let utf16: Vec<u8> = "\u{feff}"
			.encode_utf16()
			.chain(TEXT.encode_utf16())
			.flat_map(u16::to_le_bytes)
			.collect();
		let marked = format!("\u{feff}{TEXT}");
		for (bytes, page) in [
			(&gbk[..], Some(936)),
			(&gbk, Some(54936)),
			(TEXT.as_bytes(), Some(936)),
			(TEXT.as_bytes(), None),
			(marked.as_bytes(), Some(936)),
			(&utf16, Some(936)),
			(&utf16, None),
		] {
			assert_eq!(decode(bytes, page).unwrap(), TEXT, "{page:?}");
		}
		assert_eq!(decode(b"\xB0\xA1", Some(949)).unwrap(), "가");
		assert_eq!(decode(b"", Some(936)).unwrap(), "");
	}

	#[test]
	fn what_no_encoding_explains_is_refused_whole() {
		let (gbk, ..) = encoding_rs::GBK.encode(TEXT);
		for (bytes, page) in [
			(&gbk[..], None),
			(&gbk, Some(65001)),
			// Nothing here reads that one: no guess at another.
			(&gbk, Some(437)),
			// Cut off in the middle of a character.
			(b"\xD6\xD0\xCE", Some(936)),
			(b"\xFF\xFE\x2D", Some(936)),
			(b"\xEF\xBB\xBF\xD6\xD0", Some(936)),
		] {
			let error = decode(bytes, page).unwrap_err();
			assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{bytes:?} {page:?}");
		}
	}

	#[cfg(not(windows))]
	#[test]
	fn elsewhere_standard_input_is_utf_8_as_ever() {
		let marked = format!("\u{feff}{TEXT}");
		assert_eq!(read_text(marked.as_bytes()).unwrap(), marked);
		let error = read_text(&b"\xD6\xD0"[..]).unwrap_err();
		assert_eq!(error.to_string(), "stream did not contain valid UTF-8");
	}
}
