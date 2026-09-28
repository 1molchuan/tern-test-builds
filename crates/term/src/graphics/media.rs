//! The image data side of the graphics protocol: base64, the transmission media
//! (direct payload, files, temporary files, POSIX shared memory), zlib
//! decompression and PNG decoding.
//!
//! Everything here is deliberately free of terminal state: the functions take
//! bytes and return bytes or an error code and message that go straight into a
//! reply.

use std::{
	io::{Read, Seek, SeekFrom},
	path::{Path, PathBuf},
};

use super::{
	MAX_DATA_SZ, MAX_IMAGE_DIMENSION, TEMP_FILE_MARKER, command::Transmission, reply::Code,
};

/// Decode standard base64 the way kitty's decoder does: as much data as can be
/// decoded is returned, and the first invalid character (or malformed padding)
/// truncates the result instead of failing. The boolean is `true` when the
/// input was a complete encoding; kitty ignores it.
pub fn base64_decode(src: &[u8]) -> (Vec<u8>, bool) {
	let mut out = Vec::with_capacity(src.len() / 4 * 3 + 3);
	let mut carry = 0u32;
	// How many characters of the current four character group have been read;
	// a group emits one byte after its second character, two after the third
	// and three after the fourth, exactly like libbase64.
	let mut group = 0u32;
	let mut i = 0;
	let mut valid = true;
	while i < src.len() {
		let c = decode_table(src[i]);
		if c >= 254 {
			let padding_is_valid = c == 254
				&& ((group == 3 && i + 1 == src.len())
					|| (group == 2 && src.get(i + 1) == Some(&b'=') && i + 2 == src.len()));
			if !padding_is_valid {
				valid = false;
			}
			break;
		}
		i += 1;
		match group {
			0 => carry = u32::from(c) << 2,
			1 => {
				out.push((carry | (u32::from(c) >> 4)) as u8);
				carry = (u32::from(c) & 0xf) << 4;
			},
			2 => {
				out.push((carry | (u32::from(c) >> 2)) as u8);
				carry = (u32::from(c) & 0x3) << 6;
			},
			_ => {
				out.push((carry | u32::from(c)) as u8);
				carry = 0;
			},
		}
		group = (group + 1) % 4;
	}
	(out, valid)
}

/// The 6-bit value of a base64 character, 254 for `=` and 255 for anything
/// else.
const fn decode_table(c: u8) -> u8 {
	let mut table = [255u8; 256];
	let mut i = 0;
	while i < 26 {
		table[b'A' as usize + i] = i as u8;
		table[b'a' as usize + i] = (i + 26) as u8;
		i += 1;
	}
	let mut i = 0;
	while i < 10 {
		table[b'0' as usize + i] = (i + 52) as u8;
		i += 1;
	}
	table[b'+' as usize] = 62;
	table[b'/' as usize] = 63;
	table[b'=' as usize] = 254;
	table[c as usize]
}

/// Decompress a zlib stream of exactly `expected` bytes, as kitty requires: a
/// stream that decompresses to anything else is an error.
pub fn inflate_zlib(data: &[u8], expected: usize) -> Result<Vec<u8>, (Code, String)> {
	match miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, expected) {
		Ok(out) => {
			if out.len() != expected {
				return Err((
					Code::EInval,
					"Image data size post inflation does not match expected size".to_string(),
				));
			}
			Ok(out)
		},
		Err(e) => {
			// kitty names the zlib error: too much output is Z_BUF_ERROR, any
			// other failure is reported as corrupt data.
			let name = match e.status {
				miniz_oxide::inflate::TINFLStatus::HasMoreOutput => "Z_BUF_ERROR",
				_ => "Z_DATA_ERROR",
			};
			Err((Code::EInval, format!("Failed to inflate image data with error: {name}")))
		},
	}
}

/// Decode a PNG image into RGBA8 pixels, expanding palette, gray and 16-bit
/// images just as kitty's libpng setup does. Returns the pixels, the width and
/// the height.
pub fn decode_png(data: &[u8]) -> Result<(Vec<u8>, u32, u32), (Code, String)> {
	use png::{Decoder, Transformations};
	let mut decoder = Decoder::new(std::io::Cursor::new(data));
	decoder.set_transformations(
		Transformations::EXPAND | Transformations::ALPHA | Transformations::STRIP_16,
	);
	decoder.set_limits(png::Limits { bytes: MAX_DATA_SZ });
	let mut reader = decoder.read_info().map_err(png_error)?;
	let (width, height) = {
		let info = reader.info();
		(info.width, info.height)
	};
	if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
		return Err((Code::ENoMem, "PNG image is too large".to_string()));
	}
	let Some(size) = reader.output_buffer_size() else {
		return Err((Code::EBadPng, "PNG image has no output buffer".to_string()));
	};
	let mut buf = vec![0u8; size];
	let info = reader.next_frame(&mut buf).map_err(png_error)?;
	buf.truncate(info.buffer_size());
	let pixels =
		to_rgba8(&buf, info.width, info.height, info.color_type, info.bit_depth, info.line_size)
			.ok_or_else(|| {
				(
					Code::EBadPng,
					format!("Unsupported PNG output: {:?} {:?}", info.color_type, info.bit_depth),
				)
			})?;
	Ok((pixels, info.width, info.height))
}

/// Render whatever the PNG decoder produced into tightly packed RGBA8.
fn to_rgba8(
	data: &[u8],
	width: u32,
	height: u32,
	color: png::ColorType,
	depth: png::BitDepth,
	line_size: usize,
) -> Option<Vec<u8>> {
	use png::{BitDepth, ColorType};
	if depth != BitDepth::Eight {
		return None;
	}
	let channels: usize = match color {
		ColorType::Rgba => 4,
		ColorType::Rgb => 3,
		ColorType::GrayscaleAlpha => 2,
		ColorType::Grayscale => 1,
		ColorType::Indexed => return None,
	};
	let (w, h) = (width as usize, height as usize);
	if line_size < w * channels || data.len() < line_size * h {
		return None;
	}
	let mut out = Vec::with_capacity(w * h * 4);
	for row in data.chunks_exact(line_size).take(h) {
		for px in row[..w * channels].chunks_exact(channels) {
			match channels {
				4 => out.extend_from_slice(px),
				3 => {
					out.extend_from_slice(px);
					out.push(255);
				},
				2 => {
					out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
				},
				_ => out.extend_from_slice(&[px[0], px[0], px[0], 255]),
			}
		}
	}
	Some(out)
}

/// Turn a PNG decode failure into the reply kitty sends for it.
fn png_error(e: png::DecodingError) -> (Code, String) {
	(Code::EBadPng, e.to_string())
}

/// Read the data of a file, temporary file or shared memory object medium.
///
/// `name` is the payload of the command interpreted as a path. `size` and
/// `offset` are the `S` and `O` keys: zero must be passed for "not given", in
/// which case the whole file from `offset` on is read.
///
/// Errors are the code and message to put into the reply.
pub fn read_medium(
	kind: Transmission,
	name: &str,
	offset: u32,
	size: u32,
) -> Result<Vec<u8>, (Code, String)> {
	match kind {
		Transmission::Shm => read_shm(name, offset, size),
		Transmission::File | Transmission::TempFile => {
			let data = read_file(name, offset, size);
			// A temporary file is deleted whether or not it could be read, as
			// long as it is where temporary files belong and carries the marker
			// that says the client meant it to be temporary.
			if kind == Transmission::TempFile
				&& name.contains(TEMP_FILE_MARKER)
				&& is_path_in_temp_dir(Path::new(name))
			{
				let _ = std::fs::remove_file(name);
			}
			data
		},
		Transmission::Direct => unreachable!("direct payloads are not read from a medium"),
	}
}

/// Read the data of a regular file.
fn read_file(name: &str, offset: u32, size: u32) -> Result<Vec<u8>, (Code, String)> {
	let path = Path::new(name);
	// Check without opening so that a FIFO or device file cannot block us.
	let meta = std::fs::metadata(path).map_err(|e| open_error(&e))?;
	if !meta.is_file() {
		return Err((Code::EPerm, "Permission denied to read image file".to_string()));
	}
	if !readable_path(path) {
		return Err((Code::EPerm, "Permission denied to read image file".to_string()));
	}
	let mut file = std::fs::File::open(path).map_err(|e| open_error(&e))?;
	let mut data = Vec::new();
	if offset != 0 {
		file
			.seek(SeekFrom::Start(u64::from(offset)))
			.map_err(|e| read_error(&e))?;
	}
	if size == 0 {
		file.read_to_end(&mut data).map_err(|e| read_error(&e))?;
	} else {
		file
			.take(u64::from(size))
			.read_to_end(&mut data)
			.map_err(|e| read_error(&e))?;
	}
	Ok(data)
}

/// The error reply for a file that could not be opened or inspected.
fn open_error(e: &std::io::Error) -> (Code, String) {
	(
		Code::EBadF,
		format!("Failed to open file for graphics transmission with error: {}", os_error(e)),
	)
}

/// The error reply for a file that could not be read.
fn read_error(e: &std::io::Error) -> (Code, String) {
	(
		Code::EBadF,
		format!("Failed to read file for graphics transmission with error: {}", os_error(e)),
	)
}

fn os_error(e: &std::io::Error) -> String {
	match e.raw_os_error() {
		#[cfg(unix)]
		Some(errno) => format!("[{errno}] {}", strerror(errno)),
		#[cfg(not(unix))]
		Some(errno) => format!("[{errno}] {e}"),
		None => e.to_string(),
	}
}

/// The system's description of an errno, like C's `strerror`.
#[cfg(unix)]
fn strerror(errno: i32) -> String {
	// SAFETY: strerror returns a pointer to a static NUL terminated string for
	// any integer, and we only read it until the NUL.
	unsafe { std::ffi::CStr::from_ptr(libc::strerror(errno)) }
		.to_string_lossy()
		.into_owned()
}

/// but the process, system and device filesystems are refused (except
/// `/dev/shm`, where shared memory objects live).
fn readable_path(path: &Path) -> bool {
	let Ok(real) = std::fs::canonicalize(path) else {
		return false;
	};
	let mut parts = real.components().filter_map(|c| match c {
		std::path::Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
		_ => None,
	});
	match parts.next().as_deref() {
		Some("sys" | "proc") => false,
		Some("dev") => parts.next().as_deref() == Some("shm"),
		_ => true,
	}
}

/// Whether a path is inside one of the platform's temporary directories, which
/// gates deletion of the temporary file medium.
fn is_path_in_temp_dir(path: &Path) -> bool {
	let Ok(real) = std::fs::canonicalize(path) else {
		return false;
	};
	let mut candidates: Vec<PathBuf> = vec![PathBuf::from("/tmp"), PathBuf::from("/dev/shm")];
	candidates.push(std::env::temp_dir());
	if let Some(dir) = std::env::var_os("TMPDIR") {
		candidates.push(PathBuf::from(dir));
	}
	candidates
		.into_iter()
		.filter_map(|c| std::fs::canonicalize(c).ok())
		.any(|c| real.starts_with(c))
}

/// Read a POSIX shared memory object and unlink it, as kitty does.
#[cfg(unix)]
fn read_shm(name: &str, offset: u32, size: u32) -> Result<Vec<u8>, (Code, String)> {
	use std::os::fd::FromRawFd;
	let cname = std::ffi::CString::new(name).map_err(|_| {
		(
			Code::EBadF,
			"Failed to open file for graphics transmission with error: [22] Invalid argument"
				.to_string(),
		)
	})?;
	// SAFETY: shm_open only reads the NUL terminated name we pass it and returns
	// a file descriptor we own.
	let fd = unsafe { libc::shm_open(cname.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC, 0) };
	if fd == -1 {
		let e = std::io::Error::last_os_error();
		return Err(open_error(&e));
	}
	// SAFETY: fd is a fresh, valid descriptor that nothing else owns.
	let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
	let result = (|| {
		let mut data = Vec::new();
		if offset != 0 {
			file
				.seek(SeekFrom::Start(u64::from(offset)))
				.map_err(|e| read_error(&e))?;
		}
		if size == 0 {
			file.read_to_end(&mut data).map_err(|e| read_error(&e))?;
		} else {
			file
				.take(u64::from(size))
				.read_to_end(&mut data)
				.map_err(|e| read_error(&e))?;
		}
		Ok(data)
	})();
	// SAFETY: shm_unlink only reads the NUL terminated name.
	unsafe { libc::shm_unlink(cname.as_ptr()) };
	result
}

/// Shared memory objects do not exist on this platform.
#[cfg(not(unix))]
fn read_shm(_name: &str, _offset: u32, _size: u32) -> Result<Vec<u8>, (Code, String)> {
	Err((Code::ENotSup, "POSIX shared memory is not supported on this platform".to_string()))
}

/// Create a POSIX shared memory object holding `data`, for tests.
#[cfg(all(test, unix))]
pub fn write_shm(name: &str, data: &[u8]) -> std::io::Result<()> {
	use std::{
		io::Write as _,
		os::{fd::FromRawFd, unix::fs::PermissionsExt as _},
	};
	let cname = std::ffi::CString::new(name).expect("valid shm name");
	// SAFETY: shm_open only reads the NUL terminated name; the descriptor it
	// returns is only used through File.
	let fd = unsafe {
		libc::shm_open(cname.as_ptr(), libc::O_RDWR | libc::O_CREAT | libc::O_CLOEXEC, 0o600)
	};
	if fd == -1 {
		return Err(std::io::Error::last_os_error());
	}
	// SAFETY: fd is a fresh, valid descriptor that nothing else owns.
	let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
	file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
	file.write_all(data)?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn base64_round_trips() {
		assert_eq!(base64_decode(b"YWJjZA=="), (b"abcd".to_vec(), true));
		assert_eq!(base64_decode(b"YWJj"), (b"abc".to_vec(), true));
		assert_eq!(base64_decode(b"YWJjZA"), (b"abcd".to_vec(), true));
		assert_eq!(base64_decode(b""), (Vec::new(), true));
		assert_eq!(base64_decode(b"YQ=="), (b"a".to_vec(), true));
		assert_eq!(base64_decode(b"YWI="), (b"ab".to_vec(), true));
	}

	#[test]
	fn base64_tolerates_the_same_garbage_kitty_does() {
		// An invalid character stops the decoding, keeping what came before it.
		assert_eq!(base64_decode(b"YWJj!!ZA=="), (b"abc".to_vec(), false));
		// Padding in the wrong place stops it as well.
		assert_eq!(base64_decode(b"Y=Jj"), (Vec::new(), false));
		assert_eq!(base64_decode(b"="), (Vec::new(), false));
		assert_eq!(base64_decode(b"YWI=x"), (b"ab".to_vec(), false));
		assert_eq!(base64_decode(b"YWJj="), (b"abc".to_vec(), false));
		// Whitespace is not part of the alphabet.
		assert_eq!(base64_decode(b"YWJj ZA=="), (b"abc".to_vec(), false));
	}

	#[test]
	fn inflate_requires_the_exact_size() {
		let raw: Vec<u8> = (0..600u32).map(|i| i as u8).collect();
		let deflated = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
		assert_eq!(inflate_zlib(&deflated, 600).unwrap(), raw);
		// More data than expected: zlib runs out of output room.
		let err = inflate_zlib(&deflated, 599).unwrap_err();
		assert_eq!(err.0, Code::EInval);
		assert_eq!(err.1, "Failed to inflate image data with error: Z_BUF_ERROR");
		// Less data than expected: the stream ends with room to spare.
		let err = inflate_zlib(&deflated, 601).unwrap_err();
		assert_eq!(err.0, Code::EInval);
		assert_eq!(err.1, "Image data size post inflation does not match expected size");
		let err = inflate_zlib(b"not zlib at all", 10).unwrap_err();
		assert_eq!(err.0, Code::EInval);
		assert_eq!(err.1, "Failed to inflate image data with error: Z_DATA_ERROR");
	}

	#[test]
	fn png_errors_use_the_kitty_code() {
		let (code, _) = decode_png(b"definitely not a png").unwrap_err();
		assert_eq!(code, Code::EBadPng);
	}

	#[test]
	fn sensitive_paths_are_refused() {
		assert!(!readable_path(Path::new("/proc/self/environ")));
		assert!(!readable_path(Path::new("/sys/kernel")));
		assert!(!readable_path(Path::new("/dev/null")));
		let tmp = std::env::temp_dir().join("stencil-graphics-test-file");
		std::fs::write(&tmp, b"x").unwrap();
		assert!(readable_path(&tmp));
		let _ = std::fs::remove_file(&tmp);
	}

	#[test]
	fn temp_dirs_are_recognized() {
		let path = std::env::temp_dir().join("tty-graphics-protocol-test");
		std::fs::write(&path, b"x").unwrap();
		assert!(is_path_in_temp_dir(&path));
		let _ = std::fs::remove_file(&path);
		assert!(!is_path_in_temp_dir(Path::new("/etc/passwd")));
	}

	#[test]
	fn non_regular_files_are_refused() {
		let dir = std::env::temp_dir();
		let (code, msg) = read_medium(Transmission::File, dir.to_str().unwrap(), 0, 0).unwrap_err();
		assert_eq!(code, Code::EPerm);
		assert_eq!(msg, "Permission denied to read image file");
		let (code, _) = read_medium(Transmission::File, "/definitely/not/here", 0, 0).unwrap_err();
		assert_eq!(code, Code::EBadF);
	}

	#[test]
	fn files_are_read_with_offset_and_size() {
		let path = std::env::temp_dir().join("stencil-graphics-offset-test");
		std::fs::write(&path, b"0123456789").unwrap();
		let name = path.to_str().unwrap();
		assert_eq!(read_medium(Transmission::File, name, 0, 0).unwrap(), b"0123456789");
		assert_eq!(read_medium(Transmission::File, name, 3, 4).unwrap(), b"3456");
		assert_eq!(read_medium(Transmission::File, name, 8, 0).unwrap(), b"89");
		assert_eq!(read_medium(Transmission::File, name, 20, 4).unwrap(), b"");
		let _ = std::fs::remove_file(&path);
	}

	#[test]
	fn temp_files_are_deleted_only_when_they_look_like_them() {
		let named = std::env::temp_dir().join("tty-graphics-protocol-delete-me");
		std::fs::write(&named, b"payload").unwrap();
		assert_eq!(
			read_medium(Transmission::TempFile, named.to_str().unwrap(), 0, 0).unwrap(),
			b"payload"
		);
		assert!(!named.exists(), "a temporary file carrying the marker must be deleted");

		let unnamed = std::env::temp_dir().join("stencil-graphics-keep-me");
		std::fs::write(&unnamed, b"payload").unwrap();
		assert_eq!(
			read_medium(Transmission::TempFile, unnamed.to_str().unwrap(), 0, 0).unwrap(),
			b"payload"
		);
		assert!(unnamed.exists(), "a file without the marker must be kept");
		let _ = std::fs::remove_file(&unnamed);
	}

	#[cfg(unix)]
	#[test]
	fn shm_objects_are_read_and_unlinked() {
		let name = format!("/stencil-graphics-test-{}", std::process::id());
		// Some systems (macOS under a sandbox, for instance) refuse to create
		// shared memory objects at all; the failure path is checked regardless.
		if write_shm(&name, b"shared memory payload").is_ok() {
			assert_eq!(read_medium(Transmission::Shm, &name, 0, 0).unwrap(), b"shared memory payload");
			// The object was unlinked, so a second read fails.
			assert_eq!(read_medium(Transmission::Shm, &name, 0, 0).unwrap_err().0, Code::EBadF);
		}
		assert_eq!(
			read_medium(Transmission::Shm, "/stencil-graphics-not-here", 0, 0)
				.unwrap_err()
				.0,
			Code::EBadF
		);
	}
}
