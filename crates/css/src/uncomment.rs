//! Compile-time comment stripping for stylesheets embedded in shipping
//! builds (`sheet!` in stencil-ui).

use crate::parse::{is_ident_byte, skip_comment, skip_string};

/// The length of `css` without its comments: the `N` [`uncomment`] takes.
#[must_use]
pub const fn uncommented_len(css: &str) -> usize {
	strip::<0>(css).len
}

/// `css` without its comments, as `N` bytes of UTF-8.
///
/// A comment leaves behind the line breaks it spanned, so rules and parse
/// errors keep their source lines, or a space where dropping it would fuse
/// the identifiers or numbers on either side (`1px/**/solid`). Strings and
/// escapes are copied verbatim; an unquoted `url()` is ordinary text.
///
/// # Panics
///
/// When `N` is not [`uncommented_len`]`(css)`; at compile time in a const.
///
/// # Example
///
/// ```
/// use stencil_css::{uncomment, uncommented_len};
///
/// const SRC: &str = "/* card */\n.card { border: 1px/**/solid; content: \"/* kept */\" }";
/// const CSS: [u8; uncommented_len(SRC)] = uncomment(SRC);
/// assert_eq!(&CSS, b"\n.card { border: 1px solid; content: \"/* kept */\" }");
/// ```
#[must_use]
pub const fn uncomment<const N: usize>(css: &str) -> [u8; N] {
	let out = strip::<N>(css);
	assert!(out.len == N, "N is not uncommented_len(css)");
	out.bytes
}

/// Comment-free output: the first `N` bytes stored, all of them counted.
struct Out<const N: usize> {
	/// The bytes that fit.
	bytes: [u8; N],
	/// Bytes written, stored or not.
	len:   usize,
	/// The last byte written (a space before the first).
	last:  u8,
}

impl<const N: usize> Out<N> {
	/// Appends `b`.
	const fn push(&mut self, b: u8) {
		if self.len < N {
			self.bytes[self.len] = b;
		}
		self.len += 1;
		self.last = b;
	}
}

/// Writes `css` without its comments, as [`uncomment`] documents.
const fn strip<const N: usize>(css: &str) -> Out<N> {
	let src = css.as_bytes();
	let mut out = Out { bytes: [0; N], len: 0, last: b' ' };
	let mut i = 0;
	while i < src.len() {
		if src[i] == b'/' && i + 1 < src.len() && src[i + 1] == b'*' {
			let end = skip_comment(src, i);
			let mut lines = false;
			while i < end {
				if matches!(src[i], b'\n' | b'\r' | b'\x0C') {
					out.push(src[i]);
					lines = true;
				}
				i += 1;
			}
			if !lines && is_ident_byte(out.last) && end < src.len() && is_ident_byte(src[end]) {
				out.push(b' ');
			}
			continue;
		}
		let end = match src[i] {
			b'"' | b'\'' => skip_string(src, i),
			b'\\' => i + 2,
			_ => i + 1,
		};
		while i < end && i < src.len() {
			out.push(src[i]);
			i += 1;
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::strip;
	use crate::parse_stylesheet;

	/// `src` uncommented at run time.
	fn uncommented(src: &str) -> String {
		let out = strip::<256>(src);
		assert!(out.len <= 256, "test input too long");
		String::from_utf8(out.bytes[..out.len].to_vec()).unwrap()
	}

	#[test]
	fn drops_comments_outside_strings_and_escapes() {
		for (src, want) in [
			("a{}/* x */", "a{}"),
			("/**/.a/* x */.b{}", ".a.b{}"),
			("a{border:1px/**/solid}", "a{border:1px solid}"),
			("a{--x:1/**/2}", "a{--x:1 2}"),
			("a{content:\"/* s */\"}", "a{content:\"/* s */\"}"),
			("a{content:'it\\'s /* s */'}", "a{content:'it\\'s /* s */'}"),
			(".a\\\"b{}/* x */.c{content:\"/*\"}", ".a\\\"b{}.c{content:\"/*\"}"),
			("a{}/* never closed", "a{}"),
			("/* ü */.ü{}", ".ü{}"),
		] {
			assert_eq!(uncommented(src), want, "{src:?}");
		}
	}

	#[test]
	#[ignore = "throwaway smoke"]
	fn smoke_dump_real_sheets() {
		let out_dir = std::path::Path::new("/tmp/uncommented");
		std::fs::create_dir_all(out_dir).unwrap();
		let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
		let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(root)
			.unwrap()
			.flatten()
			.filter_map(|c| std::fs::read_dir(c.path().join("styles")).ok())
			.flat_map(|d| d.flatten().map(|e| e.path()))
			.filter(|p| p.extension().is_some_and(|e| e == "css"))
			.collect();
		files.push(std::path::PathBuf::from(format!("{root}/ui/src/style/ua.css")));
		let mut list = String::new();
		for f in files {
			let src = std::fs::read_to_string(&f).unwrap();
			let out = strip::<{ 1 << 17 }>(&src);
			assert!(out.len <= 1 << 17);
			let text = std::str::from_utf8(&out.bytes[..out.len]).unwrap();
			assert_eq!(text.lines().count(), src.lines().count(), "{f:?}");
			let crate_name = f.parent().unwrap().parent().unwrap().file_name().unwrap();
			let name = format!("{}-{}", crate_name.to_str().unwrap(), f.file_name().unwrap().to_str().unwrap());
			std::fs::write(out_dir.join(&name), text).unwrap();
			list.push_str(&format!("{}\t{}\n", f.display(), out_dir.join(&name).display()));
		}
		std::fs::write(out_dir.join("pairs.tsv"), list).unwrap();
	}

	#[test]
	fn rules_keep_their_lines() {
		let src = "/* one\n * two\r\n */ .a { color: red; } /* x */\n/**/.b {\n\tcolor: blue; /*\n*/ }\n";
		let lines = |css: &str| {
			let (sheet, errors) = parse_stylesheet(css, "t.css");
			assert!(errors.is_empty(), "{errors:?}");
			sheet.rules.iter().map(|r| r.line).collect::<Vec<_>>()
		};
		assert_eq!(lines(&uncommented(src)), lines(src));
	}
}
