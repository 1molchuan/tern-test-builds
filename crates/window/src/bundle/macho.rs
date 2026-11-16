//! The Mach-O load command `<app> bundle` rewrites: [`reidentify`] gives a
//! copy of an executable UUIDs of its own.
//!
//! macOS keys Local Network privacy (among other records) to the main
//! executable's UUID (Apple's TN3179) and takes two apps whose executables
//! share one for each other, so the app's helper, which runs a copy of the
//! app's executable, needs its own.

use sha2::{Digest as _, Sha256};

/// A 64-bit image's header magic, read little-endian (arm64, `x86_64`).
const MH_MAGIC_64: u32 = 0xfeed_facf;
/// A 32-bit image's header magic, read little-endian.
const MH_MAGIC: u32 = 0xfeed_face;
/// A universal file's header magic (big-endian), with 32-bit slice offsets.
const FAT_MAGIC: u32 = 0xcafe_babe;
/// A universal file's header magic (big-endian), with 64-bit slice offsets.
const FAT_MAGIC_64: u32 = 0xcafe_babf;
/// The load command holding an image's UUID (`uuid_command`: `cmd`,
/// `cmdsize`, then 16 bytes).
const LC_UUID: u32 = 0x1b;

/// Gives every image of Mach-O file `bytes` (a thin file, or each slice of
/// a universal one) a new UUID: the first 16 bytes of SHA-256 over its own
/// and `salt`, so the same input and salt always give the same file.
/// Returns how many images changed: none for a file that is no Mach-O or
/// whose images carry no UUID.
pub fn reidentify(bytes: &mut [u8], salt: &str) -> usize {
	let wide = match be32(bytes, 0) {
		Some(FAT_MAGIC) => false,
		Some(FAT_MAGIC_64) => true,
		_ => return image(bytes, salt),
	};
	let count = be32(bytes, 4).unwrap_or(0);
	let mut changed = 0;
	for slice in 0..count {
		let Some((offset, size)) = slice_range(bytes, wide, slice) else {
			break;
		};
		if let Some(slice) = offset
			.checked_add(size)
			.and_then(|end| bytes.get_mut(offset..end))
		{
			changed += image(slice, salt);
		}
	}
	changed
}

/// Slice `slice`'s offset and size in a universal file's header: 20-byte
/// `fat_arch` entries after the 8-byte header, or 32-byte `fat_arch_64`
/// ones when `wide`.
fn slice_range(bytes: &[u8], wide: bool, slice: u32) -> Option<(usize, usize)> {
	let slice = usize::try_from(slice).ok()?;
	if wide {
		let entry = 8 + slice.checked_mul(32)?;
		Some((
			usize::try_from(be64(bytes, entry + 8)?).ok()?,
			usize::try_from(be64(bytes, entry + 16)?).ok()?,
		))
	} else {
		let entry = 8 + slice.checked_mul(20)?;
		Some((
			usize::try_from(be32(bytes, entry + 8)?).ok()?,
			usize::try_from(be32(bytes, entry + 12)?).ok()?,
		))
	}
}

/// [`reidentify`] for one image: rewrites its `LC_UUID` commands. Returns
/// 1 when it changed one, else 0.
fn image(image: &mut [u8], salt: &str) -> usize {
	let mut at = match le32(image, 0) {
		Some(MH_MAGIC_64) => 32,
		Some(MH_MAGIC) => 28,
		_ => return 0,
	};
	let count = le32(image, 16).unwrap_or(0);
	let mut changed = 0;
	for _ in 0..count {
		let (Some(cmd), Some(size)) = (le32(image, at), le32(image, at + 4)) else {
			break;
		};
		let Ok(size) = usize::try_from(size) else {
			break;
		};
		if size < 8 {
			break;
		}
		if cmd == LC_UUID
			&& size >= 24
			&& let Some(uuid) = image
				.get_mut(at + 8..)
				.and_then(<[u8]>::first_chunk_mut::<16>)
		{
			let digest = Sha256::new()
				.chain_update(*uuid)
				.chain_update(salt)
				.finalize();
			uuid.copy_from_slice(&digest[..16]);
			changed = 1;
		}
		at += size;
	}
	changed
}

/// The little-endian `u32` at `at`.
fn le32(bytes: &[u8], at: usize) -> Option<u32> {
	bytes
		.get(at..)?
		.first_chunk()
		.copied()
		.map(u32::from_le_bytes)
}

/// The big-endian `u32` at `at`.
fn be32(bytes: &[u8], at: usize) -> Option<u32> {
	bytes
		.get(at..)?
		.first_chunk()
		.copied()
		.map(u32::from_be_bytes)
}

/// The big-endian `u64` at `at`.
fn be64(bytes: &[u8], at: usize) -> Option<u64> {
	bytes
		.get(at..)?
		.first_chunk()
		.copied()
		.map(u64::from_be_bytes)
}

#[cfg(test)]
mod tests {
	use super::{FAT_MAGIC, LC_UUID, MH_MAGIC_64, reidentify};

	/// A 64-bit image: its header, an `LC_SEGMENT_64`-sized command that is
	/// not the UUID's, then `LC_UUID` holding `uuid`.
	fn image(uuid: [u8; 16]) -> Vec<u8> {
		let mut bytes = Vec::new();
		bytes.extend(MH_MAGIC_64.to_le_bytes());
		bytes.extend([0; 12]);
		bytes.extend(2u32.to_le_bytes());
		bytes.extend((72u32 + 24).to_le_bytes());
		bytes.extend([0; 8]);
		bytes.extend(0x19u32.to_le_bytes());
		bytes.extend(72u32.to_le_bytes());
		bytes.extend([0xaa; 64]);
		bytes.extend(LC_UUID.to_le_bytes());
		bytes.extend(24u32.to_le_bytes());
		bytes.extend(uuid);
		bytes
	}

	/// The UUID of [`image`]-shaped `bytes`.
	fn uuid_of(bytes: &[u8]) -> &[u8] {
		&bytes[32 + 72 + 8..32 + 72 + 24]
	}

	#[test]
	fn a_copy_gets_a_stable_uuid_of_its_own_and_nothing_else_changes() {
		let original = image([7; 16]);
		let mut copy = original.clone();
		assert_eq!(reidentify(&mut copy, "so.stencil.example.tray"), 1);
		assert_ne!(uuid_of(&copy), uuid_of(&original));
		assert_eq!(copy[..32 + 72 + 8], original[..32 + 72 + 8], "only the UUID changes");
		let mut again = original.clone();
		reidentify(&mut again, "so.stencil.example.tray");
		assert_eq!(again, copy, "the same salt gives the same UUID");
		let mut other = original;
		reidentify(&mut other, "so.stencil.other.tray");
		assert_ne!(uuid_of(&other), uuid_of(&copy));
	}

	#[test]
	fn every_slice_of_a_universal_file_changes_and_other_files_are_left_alone() {
		let (arm, intel) = (image([1; 16]), image([2; 16]));
		let mut fat = Vec::new();
		fat.extend(FAT_MAGIC.to_be_bytes());
		fat.extend(2u32.to_be_bytes());
		let first = 8 + 2 * 20;
		for (offset, slice) in [(first, &arm), (first + arm.len(), &intel)] {
			fat.extend([0; 8]);
			fat.extend(u32::try_from(offset).expect("small").to_be_bytes());
			fat.extend(u32::try_from(slice.len()).expect("small").to_be_bytes());
			fat.extend([0; 4]);
		}
		fat.extend(&arm);
		fat.extend(&intel);
		assert_eq!(reidentify(&mut fat, "salt"), 2);
		assert_ne!(uuid_of(&fat[first..]), uuid_of(&arm));
		assert_ne!(uuid_of(&fat[first + arm.len()..]), uuid_of(&intel));
		let mut text = b"the loader".to_vec();
		assert_eq!(reidentify(&mut text, "salt"), 0);
		assert_eq!(text, b"the loader");
		let mut cut = image([3; 16]);
		cut.truncate(40);
		assert_eq!(reidentify(&mut cut, "salt"), 0, "a cut file is not read past its end");
	}
}
