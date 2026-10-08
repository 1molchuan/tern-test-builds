//! The 16-bit PCM WAV files [`Sound`](crate::Sound)s carry, read for the
//! hosts that feed raw samples to the system (Windows, Linux).

/// Interleaved 16-bit PCM samples borrowed from a WAV file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pcm<'a> {
	/// Interleaved channels (1 mono, 2 stereo).
	pub channels:    u16,
	/// Frames per second.
	pub sample_rate: u32,
	/// The `data` chunk: little-endian `i16` samples, channels interleaved.
	pub data:        &'a [u8],
}

/// Why bytes are not a playable WAV file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WavError {
	/// No `RIFF`…`WAVE` header.
	#[error("not a WAV file")]
	NotWav,
	/// A chunk runs past the end of the file, or `fmt ` / `data` is missing.
	#[error("truncated WAV file")]
	Truncated,
	/// Not uncompressed 16-bit PCM with 1 or 2 channels.
	#[error("unsupported WAV encoding (16-bit PCM, mono or stereo only)")]
	Unsupported,
}

impl<'a> Pcm<'a> {
	/// Reads a RIFF/WAVE file's `fmt ` and `data` chunks, skipping any
	/// others.
	///
	/// # Errors
	/// [`WavError`] when `bytes` is not mono or stereo 16-bit PCM WAV.
	pub fn parse(bytes: &'a [u8]) -> Result<Self, WavError> {
		if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
			return Err(WavError::NotWav);
		}
		let mut format = None;
		let mut data = None;
		let mut at = 12;
		while at + 8 <= bytes.len() {
			let id = &bytes[at..at + 4];
			let len = u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]]);
			let start = at + 8;
			let end = start.checked_add(len as usize).ok_or(WavError::Truncated)?;
			let body = bytes.get(start..end).ok_or(WavError::Truncated)?;
			match id {
				b"fmt " => format = Some(body),
				b"data" => data = Some(body),
				_ => {},
			}
			// Chunks are padded to an even length.
			at = end + (len as usize & 1);
		}
		let (format, data) = format.zip(data).ok_or(WavError::Truncated)?;
		if format.len() < 16 {
			return Err(WavError::Truncated);
		}
		let u16_at = |i: usize| u16::from_le_bytes([format[i], format[i + 1]]);
		let tag = u16_at(0);
		let channels = u16_at(2);
		let sample_rate = u32::from_le_bytes([format[4], format[5], format[6], format[7]]);
		let bits = u16_at(14);
		if tag != 1 || bits != 16 || !(1..=2).contains(&channels) || sample_rate == 0 {
			return Err(WavError::Unsupported);
		}
		// A trailing odd byte is no whole sample.
		let data = &data[..data.len() & !1];
		Ok(Self { channels, sample_rate, data })
	}

	/// The samples scaled by `volume` (`0.0..=1.0`), ready for a device
	/// that has no per-stream volume.
	pub fn scaled(&self, volume: f32) -> Vec<i16> {
		let volume = volume.clamp(0.0, 1.0);
		self
			.data
			.as_chunks::<2>()
			.0
			.iter()
			.map(|pair| {
				let sample = f32::from(i16::from_le_bytes([pair[0], pair[1]]));
				(sample * volume).round() as i16
			})
			.collect()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A WAV file with `extra` chunks before `data`.
	fn wav(channels: u16, bits: u16, tag: u16, samples: &[i16], extra: &[u8]) -> Vec<u8> {
		let mut fmt = Vec::new();
		fmt.extend(tag.to_le_bytes());
		fmt.extend(channels.to_le_bytes());
		fmt.extend(22_050_u32.to_le_bytes());
		fmt.extend((22_050_u32 * u32::from(channels) * 2).to_le_bytes());
		fmt.extend((channels * 2).to_le_bytes());
		fmt.extend(bits.to_le_bytes());
		let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
		let mut body = b"WAVE".to_vec();
		body.extend(b"fmt ");
		body.extend((fmt.len() as u32).to_le_bytes());
		body.extend(&fmt);
		body.extend(extra);
		body.extend(b"data");
		body.extend((data.len() as u32).to_le_bytes());
		body.extend(&data);
		let mut out = b"RIFF".to_vec();
		out.extend((body.len() as u32).to_le_bytes());
		out.extend(body);
		out
	}

	#[test]
	fn reads_pcm_past_other_chunks_and_scales_it() {
		// An odd-length filler chunk is padded to an even length.
		let filler = [b"FLLR".as_slice(), &3_u32.to_le_bytes(), &[0, 0, 0, 0]].concat();
		let bytes = wav(1, 16, 1, &[1000, -2000, i16::MAX], &filler);
		let pcm = Pcm::parse(&bytes).unwrap();
		assert_eq!((pcm.channels, pcm.sample_rate, pcm.data.len()), (1, 22_050, 6));
		assert_eq!(pcm.scaled(0.5), [500, -1000, 16384]);
		assert_eq!(pcm.scaled(2.0), [1000, -2000, i16::MAX], "volume clamps to 1");
	}

	#[test]
	fn rejects_what_no_backend_plays() {
		assert_eq!(Pcm::parse(b"OggS...."), Err(WavError::NotWav));
		assert_eq!(Pcm::parse(&wav(1, 24, 1, &[0], &[])), Err(WavError::Unsupported));
		assert_eq!(Pcm::parse(&wav(1, 16, 3, &[0], &[])), Err(WavError::Unsupported));
		assert_eq!(Pcm::parse(&wav(6, 16, 1, &[0], &[])), Err(WavError::Unsupported));
		let mut cut = wav(1, 16, 1, &[1, 2, 3], &[]);
		cut.truncate(cut.len() - 4);
		assert_eq!(Pcm::parse(&cut), Err(WavError::Truncated));
	}
}
