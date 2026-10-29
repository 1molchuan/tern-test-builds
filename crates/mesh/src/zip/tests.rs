use super::*;

/// How [`Builder`] stores an entry.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Method {
	/// Method 0.
	Stored,
	/// Method 8, raw deflate.
	Deflated,
}

/// Writes ZIP archives the way different tools do.
#[derive(Default)]
pub struct Builder {
	/// Local headers and data so far.
	out:        Vec<u8>,
	/// Central directory headers so far.
	central:    Vec<u8>,
	/// Entries written.
	count:      u64,
	/// Sizes and offsets in ZIP64 extra fields and a ZIP64 end record.
	zip64:      bool,
	/// Sizes and CRC in a data descriptor after the data.
	descriptor: bool,
}

impl Builder {
	/// An empty archive.
	pub fn new() -> Self {
		Self::default()
	}

	/// Writes ZIP64 structures from now on.
	pub fn zip64(mut self) -> Self {
		self.zip64 = true;
		self
	}

	/// Writes data descriptors from now on.
	pub fn descriptor(mut self) -> Self {
		self.descriptor = true;
		self
	}

	/// Adds a stored entry.
	pub fn stored(self, name: &str, data: &[u8]) -> Self {
		self.entry(name.as_bytes(), data, Method::Stored, UTF8)
	}

	/// Adds a deflated entry.
	pub fn deflated(self, name: &str, data: &[u8]) -> Self {
		self.entry(name.as_bytes(), data, Method::Deflated, UTF8)
	}

	/// Adds an entry named by raw bytes with general purpose `flags`.
	pub fn entry(mut self, name: &[u8], data: &[u8], method: Method, flags: u16) -> Self {
		let crc = crc32(data);
		let payload = match method {
			Method::Stored => data.to_vec(),
			Method::Deflated => miniz_oxide::deflate::compress_to_vec(data, 6),
		};
		let flags = flags | if self.descriptor { 8 } else { 0 };
		let code = if method == Method::Stored {
			STORED
		} else {
			DEFLATED
		};
		let offset = self.out.len() as u64;
		let (size, compressed) = (data.len() as u64, payload.len() as u64);
		let short = |value: u64| if self.zip64 { MASK32 } else { value as u32 };
		let local_extra: Vec<u8> = if self.zip64 {
			[
				&1u16.to_le_bytes()[..],
				&16u16.to_le_bytes(),
				&size.to_le_bytes(),
				&compressed.to_le_bytes(),
			]
			.concat()
		} else {
			Vec::new()
		};
		let out = &mut self.out;
		out.extend_from_slice(&LOCAL.to_le_bytes());
		out.extend_from_slice(&45u16.to_le_bytes());
		out.extend_from_slice(&flags.to_le_bytes());
		out.extend_from_slice(&code.to_le_bytes());
		out.extend_from_slice(&[0, 0, 0x21, 0]);
		if self.descriptor {
			out.extend_from_slice(&[0; 12]);
		} else {
			out.extend_from_slice(&crc.to_le_bytes());
			out.extend_from_slice(&short(compressed).to_le_bytes());
			out.extend_from_slice(&short(size).to_le_bytes());
		}
		out.extend_from_slice(&(name.len() as u16).to_le_bytes());
		out.extend_from_slice(&(local_extra.len() as u16).to_le_bytes());
		out.extend_from_slice(name);
		out.extend_from_slice(&local_extra);
		out.extend_from_slice(&payload);
		if self.descriptor {
			out.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
			out.extend_from_slice(&crc.to_le_bytes());
			if self.zip64 {
				out.extend_from_slice(&compressed.to_le_bytes());
				out.extend_from_slice(&size.to_le_bytes());
			} else {
				out.extend_from_slice(&(compressed as u32).to_le_bytes());
				out.extend_from_slice(&(size as u32).to_le_bytes());
			}
		}
		let central_extra: Vec<u8> = if self.zip64 {
			[
				&1u16.to_le_bytes()[..],
				&24u16.to_le_bytes(),
				&size.to_le_bytes(),
				&compressed.to_le_bytes(),
				&offset.to_le_bytes(),
			]
			.concat()
		} else {
			Vec::new()
		};
		let central = &mut self.central;
		central.extend_from_slice(&CENTRAL.to_le_bytes());
		central.extend_from_slice(&0x031eu16.to_le_bytes());
		central.extend_from_slice(&45u16.to_le_bytes());
		central.extend_from_slice(&flags.to_le_bytes());
		central.extend_from_slice(&code.to_le_bytes());
		central.extend_from_slice(&[0, 0, 0x21, 0]);
		central.extend_from_slice(&crc.to_le_bytes());
		central.extend_from_slice(&short(compressed).to_le_bytes());
		central.extend_from_slice(&short(size).to_le_bytes());
		central.extend_from_slice(&(name.len() as u16).to_le_bytes());
		central.extend_from_slice(&(central_extra.len() as u16).to_le_bytes());
		// Comment length, disk number, internal and external attributes.
		central.extend_from_slice(&[0; 10]);
		central.extend_from_slice(&short(offset).to_le_bytes());
		central.extend_from_slice(name);
		central.extend_from_slice(&central_extra);
		self.count += 1;
		self
	}

	/// The archive: entries, central directory, end records and `comment`.
	pub fn finish(self, comment: &[u8]) -> Vec<u8> {
		let mut out = self.out;
		let offset = out.len() as u64;
		out.extend_from_slice(&self.central);
		let size = self.central.len() as u64;
		if self.zip64 {
			let record = out.len() as u64;
			out.extend_from_slice(&END64.to_le_bytes());
			out.extend_from_slice(&44u64.to_le_bytes());
			out.extend_from_slice(&[0x1e, 3, 45, 0]);
			out.extend_from_slice(&[0; 8]);
			out.extend_from_slice(&self.count.to_le_bytes());
			out.extend_from_slice(&self.count.to_le_bytes());
			out.extend_from_slice(&size.to_le_bytes());
			out.extend_from_slice(&offset.to_le_bytes());
			out.extend_from_slice(&LOCATOR64.to_le_bytes());
			out.extend_from_slice(&0u32.to_le_bytes());
			out.extend_from_slice(&record.to_le_bytes());
			out.extend_from_slice(&1u32.to_le_bytes());
		}
		let count = if self.zip64 {
			0xffff
		} else {
			self.count as u16
		};
		let short = |value: u64| if self.zip64 { MASK32 } else { value as u32 };
		out.extend_from_slice(&END.to_le_bytes());
		out.extend_from_slice(&[0; 4]);
		out.extend_from_slice(&count.to_le_bytes());
		out.extend_from_slice(&count.to_le_bytes());
		out.extend_from_slice(&short(size).to_le_bytes());
		out.extend_from_slice(&short(offset).to_le_bytes());
		out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
		out.extend_from_slice(comment);
		out
	}
}

/// Every entry's name and bytes.
fn contents(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
	let archive = Archive::open(bytes).unwrap();
	archive
		.entries()
		.iter()
		.map(|entry| (entry.name.clone(), archive.read(entry).unwrap().into_owned()))
		.collect()
}

/// Text long and repetitive enough that deflate shrinks it.
fn text() -> Vec<u8> {
	b"#usda 1.0\ndef Mesh \"m\" {}\n".repeat(40)
}

#[test]
fn stored_entries_borrow_the_archive() {
	let zip = Builder::new()
		.stored("scene.usda", b"#usda 1.0\n")
		.stored("textures/wood.png", b"\x89PNG")
		.finish(b"");
	let archive = Archive::open(&zip).unwrap();
	let entry = archive.find("textures/wood.png").unwrap();
	assert!(matches!(archive.read(entry).unwrap(), Cow::Borrowed(b"\x89PNG")));
	assert_eq!(archive.first().unwrap().name, "scene.usda");
	assert_eq!(contents(&zip)[0], (String::from("scene.usda"), b"#usda 1.0\n".to_vec()));
}

#[test]
fn deflated_entries_inflate() {
	let zip = Builder::new()
		.deflated("scene.usda", &text())
		.stored("e", b"")
		.finish(b"");
	assert!(zip.len() < text().len());
	assert_eq!(contents(&zip), [
		(String::from("scene.usda"), text()),
		(String::from("e"), Vec::new())
	]);
}

#[test]
fn data_descriptors_and_comments() {
	let zip = Builder::new()
		.descriptor()
		.stored("a.usda", b"#usda 1.0\n")
		.deflated("b.txt", &text())
		.finish(b"made by a tool PK\x05\x06 with a fake signature");
	assert_eq!(contents(&zip), [
		(String::from("a.usda"), b"#usda 1.0\n".to_vec()),
		(String::from("b.txt"), text())
	]);
}

#[test]
fn zip64_sizes_offsets_and_end_record() {
	let zip = Builder::new()
		.zip64()
		.stored("a.usdc", b"PXR-USDC")
		.descriptor()
		.deflated("b.txt", &text())
		.finish(b"");
	assert_eq!(contents(&zip), [
		(String::from("a.usdc"), b"PXR-USDC".to_vec()),
		(String::from("b.txt"), text())
	]);
}

#[test]
fn prepended_bytes_shift_offsets() {
	let mut zip = b"#!/bin/sh\nexit 0\n".to_vec();
	zip.extend(Builder::new().stored("a.usda", b"#usda 1.0\n").finish(b""));
	assert_eq!(contents(&zip)[0].1, b"#usda 1.0\n");
	let mut zip64 = b"stub".to_vec();
	zip64.extend(
		Builder::new()
			.zip64()
			.stored("a.usda", b"#usda 1.0\n")
			.finish(b""),
	);
	assert_eq!(contents(&zip64)[0].1, b"#usda 1.0\n");
}

#[test]
fn names_normalize_and_directories_drop() {
	let zip = Builder::new()
		.stored("dir/", b"")
		.stored("./dir\\x.png", b"x")
		.entry(b"caf\x82.png", b"c", Method::Stored, 0)
		.finish(b"");
	let archive = Archive::open(&zip).unwrap();
	let names: Vec<&str> = archive.entries().iter().map(|e| e.name.as_str()).collect();
	assert_eq!(names, ["dir/x.png", "café.png"]);
	assert!(archive.find("dir/x.png").is_some());
	assert!(archive.find("DIR/X.PNG").is_some());
	assert!(archive.find("dir/y.png").is_none());
}

#[test]
fn unicode_path_extra_field_names_the_entry() {
	let raw = b"caf?.png";
	let mut field = vec![1];
	field.extend_from_slice(&crc32(raw).to_le_bytes());
	field.extend_from_slice("café.png".as_bytes());
	let mut extra = UNICODE_PATH.to_le_bytes().to_vec();
	extra.extend_from_slice(&(field.len() as u16).to_le_bytes());
	extra.extend_from_slice(&field);
	let mut zip = Builder::new()
		.entry(raw, b"c", Method::Stored, 0)
		.finish(b"");
	// Splice the extra field into the central header (after its name).
	let central = zip
		.array_windows()
		.position(|&w| w == CENTRAL.to_le_bytes())
		.unwrap();
	zip[central + 30..central + 32].copy_from_slice(&(extra.len() as u16).to_le_bytes());
	let name_end = central + CENTRAL_LEN + raw.len();
	zip.splice(name_end..name_end, extra.iter().copied());
	let end = zip.len() - END_LEN;
	let size = u32::from_le_bytes(zip[end + 12..end + 16].try_into().unwrap());
	zip[end + 12..end + 16].copy_from_slice(&(size + extra.len() as u32).to_le_bytes());
	let archive = Archive::open(&zip).unwrap();
	assert_eq!(archive.entries()[0].name, "café.png");
}

#[test]
fn first_is_the_lowest_offset() {
	let mut zip = Builder::new()
		.stored("a.usda", b"a")
		.stored("b.png", b"b")
		.finish(b"");
	// Swap the two central headers: directory order no longer matches.
	let start = zip
		.array_windows()
		.position(|&w| w == CENTRAL.to_le_bytes())
		.unwrap();
	let len = CENTRAL_LEN + "a.usda".len();
	let first: Vec<u8> = zip[start..start + len].to_vec();
	let end = zip.len() - END_LEN;
	let second: Vec<u8> = zip[start + len..end].to_vec();
	zip.splice(start..end, second.into_iter().chain(first));
	let archive = Archive::open(&zip).unwrap();
	assert_eq!(archive.entries()[0].name, "b.png");
	assert_eq!(archive.first().unwrap().name, "a.usda");
}

#[test]
fn corruption_is_malformed() {
	let zip = Builder::new().stored("a.usda", b"#usda 1.0\n").finish(b"");
	let malformed = |bytes: &[u8]| match Archive::open(bytes) {
		Err(Error::Malformed(_)) => true,
		Err(_) => false,
		Ok(archive) => archive
			.entries()
			.iter()
			.any(|entry| matches!(archive.read(entry), Err(Error::Malformed(_)))),
	};
	assert!(malformed(b""));
	assert!(malformed(b"PK\x03\x04 not really"));
	assert!(malformed(&zip[..zip.len() - 1]));
	assert!(malformed(&zip[20..]));
	let mut crc = zip.clone();
	crc[LOCAL_LEN + "a.usda".len()] ^= 1;
	assert!(malformed(&crc));
	let mut directory = zip.clone();
	let at = directory
		.array_windows()
		.position(|&w| w == CENTRAL.to_le_bytes())
		.unwrap();
	directory[at] = b'X';
	assert!(malformed(&directory));
	let mut offset = zip.clone();
	offset[at + 42..at + 46].copy_from_slice(&1000u32.to_le_bytes());
	assert!(malformed(&offset));
	let mut size = zip;
	size[at + 20..at + 24].copy_from_slice(&999u32.to_le_bytes());
	size[at + 24..at + 28].copy_from_slice(&999u32.to_le_bytes());
	assert!(malformed(&size));
}

#[test]
fn deflate_lies_are_malformed() {
	let zip = Builder::new().deflated("a.txt", &text()).finish(b"");
	let at = zip
		.array_windows()
		.position(|&w| w == CENTRAL.to_le_bytes())
		.unwrap();
	for claimed in [1u32, 0x7fff_ffff] {
		let mut lie = zip.clone();
		lie[at + 24..at + 28].copy_from_slice(&claimed.to_le_bytes());
		let archive = Archive::open(&lie).unwrap();
		assert!(matches!(archive.read(&archive.entries()[0]), Err(Error::Malformed(_))));
	}
	let mut garbage = zip;
	garbage[LOCAL_LEN + "a.txt".len()] = 0xff;
	let archive = Archive::open(&garbage).unwrap();
	assert!(archive.read(&archive.entries()[0]).is_err());
}

#[test]
fn encrypted_and_unknown_methods_are_unsupported() {
	let encrypted = Builder::new()
		.entry(b"a", b"x", Method::Stored, 1)
		.finish(b"");
	let archive = Archive::open(&encrypted).unwrap();
	assert!(matches!(archive.read(&archive.entries()[0]), Err(Error::Unsupported(_))));
	let mut lzma = Builder::new().stored("a", b"x").finish(b"");
	let at = lzma
		.array_windows()
		.position(|&w| w == CENTRAL.to_le_bytes())
		.unwrap();
	lzma[at + 10] = 14;
	let archive = Archive::open(&lzma).unwrap();
	assert!(matches!(archive.read(&archive.entries()[0]), Err(Error::Unsupported(_))));
}
