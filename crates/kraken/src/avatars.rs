//! Author avatars for the commit graph, fetched in the background.
//!
//! Each email resolves through, in order: the disk cache
//! (`<cache>/avatars-v1/<sha256>.rgba`, decoded pixels), a fresh disk
//! negative entry (`<sha256>.none`, at most a week old), GitHub's
//! `users.noreply.github.com` addresses (straight to the account avatar,
//! falling through when the account has none), Gravatar (`d=404`, so
//! unknown addresses fall through) and, when the
//! repository has a github.com remote, the GitHub commits API
//! (`author.avatar_url` of the author's newest commit). Images (PNG, JPEG)
//! are center-cropped to a square and resampled to [`SIZE`]×[`SIZE`]
//! premultiplied RGBA.
//!
//! Rate limits: definite misses are cached on disk; a GitHub rate-limit
//! answer turns the API off for the session; repositories the API cannot
//! see are skipped for the session; transport failures pause the network
//! for [`OFFLINE_PAUSE`]. Every email is requested at most once per
//! [`Avatars`], by [`FETCHERS`] threads. `GITHUB_TOKEN` / `GH_TOKEN` (when
//! set) authenticate API calls.

use std::{
	collections::{HashSet, VecDeque},
	fmt::Write as _,
	io::Cursor,
	path::{Path, PathBuf},
	sync::Arc,
	time::{Duration, Instant, SystemTime},
};

use parking_lot::{Condvar, Mutex};
use serde_json::Value;
use sha2::{Digest, Sha256};
use zune_jpeg::{
	JpegDecoder,
	zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

use crate::ai::http_agent;

/// Avatar edge length in pixels.
pub const SIZE: u32 = 64;

/// Concurrent fetch threads.
const FETCHERS: usize = 4;

/// How long a definite miss on disk suppresses refetching.
const MISS_TTL: Duration = Duration::from_hours(7 * 24);

/// How long a transport failure pauses network fetches.
const OFFLINE_PAUSE: Duration = Duration::from_secs(60);

/// Per-request deadline.
const TIMEOUT: Duration = Duration::from_secs(15);

/// The largest image or API response read, in bytes.
const MAX_BODY: u64 = 4 * 1024 * 1024;

/// Cache subdirectory (bump the version when the pixel format changes).
const CACHE_SUBDIR: &str = "avatars-v1";

/// A decoded avatar: `width × height` premultiplied RGBA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Avatar {
	/// Width in pixels.
	pub width:  u32,
	/// Height in pixels.
	pub height: u32,
	/// Premultiplied RGBA, row-major, `width * height * 4` bytes.
	pub rgba:   Vec<u8>,
}

/// One email to resolve.
struct Request {
	/// The email as the caller spelled it (the drain key).
	email:  String,
	/// The repository's GitHub `(owner, repo)`, if any.
	github: Option<(String, String)>,
}

/// Session-wide network knowledge shared by the fetchers.
#[derive(Default)]
struct Session {
	/// GitHub answered with a rate limit: no more API calls.
	github_blocked: bool,
	/// Repositories the API cannot see (private without a token, renamed).
	bad_repos:      HashSet<(String, String)>,
	/// Network paused until this instant after a transport failure.
	offline_until:  Option<Instant>,
}

/// State shared between [`Avatars`] and its fetchers.
struct Shared {
	/// Pending requests.
	queue:   Mutex<VecDeque<Request>>,
	/// Signals new requests or shutdown.
	ready:   Condvar,
	/// Set when [`Avatars`] drops.
	closed:  Mutex<bool>,
	/// Resolved avatars awaiting [`Avatars::drain`].
	done:    Mutex<Vec<(String, Avatar)>>,
	/// Network knowledge.
	session: Mutex<Session>,
	/// `<cache>/avatars-v1`, when caching.
	dir:     Option<PathBuf>,
	/// Runs after each resolved avatar.
	wake:    Box<dyn Fn() + Send + Sync>,
}

/// The background avatar fetcher.
pub struct Avatars {
	/// Shared with the fetch threads.
	shared:    Arc<Shared>,
	/// `(email, github)` pairs already requested.
	requested: HashSet<(String, Option<(String, String)>)>,
}

impl Avatars {
	/// Starts the fetchers; avatars are cached under
	/// `cache_dir/avatars-v1` (see [`crate::settings::cache_dir`]). `wake`
	/// runs on a fetch thread after each avatar is ready.
	///
	/// # Panics
	/// When the operating system cannot start a thread.
	pub fn new(cache_dir: Option<PathBuf>, wake: impl Fn() + Send + Sync + 'static) -> Self {
		let shared = Arc::new(Shared {
			queue:   Mutex::default(),
			ready:   Condvar::new(),
			closed:  Mutex::new(false),
			done:    Mutex::default(),
			session: Mutex::default(),
			dir:     cache_dir.map(|dir| dir.join(CACHE_SUBDIR)),
			wake:    Box::new(wake),
		});
		for index in 0..FETCHERS {
			let shared = Arc::clone(&shared);
			std::thread::Builder::new()
				.name(format!("kraken-avatar-{index}"))
				.spawn(move || fetch_loop(&shared))
				.expect("spawn an avatar thread");
		}
		Self { shared, requested: HashSet::new() }
	}

	/// Queues `email` unless already requested with the same `github`
	/// repository (`(owner, repo)` of a github.com remote, see
	/// [`github_repo`]). Blank emails are ignored.
	pub fn request(&mut self, email: &str, github: Option<(String, String)>) {
		if email.trim().is_empty() || !self.requested.insert((email.to_owned(), github.clone())) {
			return;
		}
		self
			.shared
			.queue
			.lock()
			.push_back(Request { email: email.to_owned(), github });
		self.shared.ready.notify_one();
	}

	/// Takes every avatar resolved since the last call, keyed by the email
	/// as requested.
	pub fn drain(&self) -> Vec<(String, Avatar)> {
		std::mem::take(&mut *self.shared.done.lock())
	}
}

impl Drop for Avatars {
	fn drop(&mut self) {
		*self.shared.closed.lock() = true;
		self.shared.queue.lock().clear();
		self.shared.ready.notify_all();
	}
}

/// A fetch thread: resolves requests until [`Avatars`] drops.
fn fetch_loop(shared: &Shared) {
	// One agent per thread keeps connections to the few avatar hosts alive.
	let agent = http_agent(TIMEOUT);
	loop {
		let request = {
			let mut queue = shared.queue.lock();
			loop {
				if *shared.closed.lock() {
					return;
				}
				if let Some(request) = queue.pop_front() {
					break request;
				}
				shared.ready.wait(&mut queue);
			}
		};
		if let Some(avatar) = resolve(shared, &agent, &request) {
			shared.done.lock().push((request.email, avatar));
			(shared.wake)();
		}
	}
}

/// How a network lookup ended.
enum Lookup {
	/// Found the image bytes.
	Found(Vec<u8>),
	/// Definitely no avatar here.
	Missing,
	/// Unknown (transport error, rate limit, server error): try again another
	/// session.
	Failed,
}

/// Resolves one request: disk cache, then the network.
fn resolve(shared: &Shared, agent: &ureq::Agent, request: &Request) -> Option<Avatar> {
	let email = normalize(&request.email);
	let key = sha256_hex(&email);
	let miss_key = request
		.github
		.as_ref()
		.map_or_else(|| key.clone(), |(owner, repo)| sha256_hex(&format!("{email}\n{owner}/{repo}")));
	if let Some(dir) = &shared.dir {
		if let Some(avatar) = load_cached(dir, &key) {
			return Some(avatar);
		}
		if fresh_miss(&dir.join(format!("{miss_key}.none"))) {
			return None;
		}
	}
	if shared
		.session
		.lock()
		.offline_until
		.is_some_and(|until| Instant::now() < until)
	{
		return None;
	}
	let mut lookup = Lookup::Missing;
	for url in image_urls(&email, &key) {
		lookup = lookup_image(shared, agent, &url);
		if !matches!(lookup, Lookup::Missing) {
			break;
		}
	}
	let lookup = match lookup {
		Lookup::Missing => match &request.github {
			Some(github) => lookup_github(shared, agent, &email, github),
			None => Lookup::Missing,
		},
		other => other,
	};
	match lookup {
		Lookup::Found(bytes) => {
			let avatar = decode(&bytes)?;
			if let Some(dir) = &shared.dir {
				store_cached(dir, &key, &avatar);
			}
			Some(avatar)
		},
		Lookup::Missing => {
			if let Some(dir) = &shared.dir {
				let _ = std::fs::create_dir_all(dir)
					.and_then(|()| std::fs::write(dir.join(format!("{miss_key}.none")), b""));
			}
			None
		},
		Lookup::Failed => None,
	}
}

/// Trimmed, lowercase.
fn normalize(email: &str) -> String {
	email.trim().to_lowercase()
}

/// Lowercase hex SHA-256 of `text`.
fn sha256_hex(text: &str) -> String {
	Sha256::digest(text.as_bytes())
		.iter()
		.fold(String::with_capacity(64), |mut hex, byte| {
			let _ = write!(hex, "{byte:02x}");
			hex
		})
}

/// The image URLs tried in order for `email` (hashed `key`): the GitHub
/// account avatar for `users.noreply.github.com` addresses, then Gravatar.
fn image_urls(email: &str, key: &str) -> Vec<String> {
	let mut urls = noreply_urls(email);
	urls.push(format!("https://www.gravatar.com/avatar/{key}?d=404&s={SIZE}"));
	urls
}

/// The GitHub account avatar of a `users.noreply.github.com` address
/// (`12345+login@…` by account id, legacy `login@…` by login), else none.
pub fn noreply_urls(email: &str) -> Vec<String> {
	let Some(user) = email.strip_suffix("@users.noreply.github.com") else {
		return Vec::new();
	};
	if let Some((id, login)) = user.split_once('+')
		&& !id.is_empty()
		&& !login.is_empty()
		&& id.bytes().all(|b| b.is_ascii_digit())
	{
		return vec![format!("https://avatars.githubusercontent.com/u/{id}?s={SIZE}")];
	}
	if !user.is_empty() && !user.contains('+') {
		return vec![format!("https://avatars.githubusercontent.com/{user}?s={SIZE}")];
	}
	Vec::new()
}

/// Downloads an image: 2xx → found, 404/410 → missing, else failed.
fn lookup_image(shared: &Shared, agent: &ureq::Agent, url: &str) -> Lookup {
	match get(shared, agent, url, &[]) {
		Some((status, body)) if (200..300).contains(&status) => Lookup::Found(body),
		Some((404 | 410, _)) => Lookup::Missing,
		_ => Lookup::Failed,
	}
}

/// Asks the GitHub commits API for `email`'s account avatar in `github`.
fn lookup_github(
	shared: &Shared,
	agent: &ureq::Agent,
	email: &str,
	github: &(String, String),
) -> Lookup {
	{
		let session = shared.session.lock();
		if session.github_blocked {
			return Lookup::Failed;
		}
		if session.bad_repos.contains(github) {
			return Lookup::Missing;
		}
	}
	let (owner, repo) = github;
	let url = format!(
		"https://api.github.com/repos/{owner}/{repo}/commits?per_page=1&author={}",
		percent_encode(email)
	);
	let token = github_token().map(|token| format!("Bearer {token}"));
	let mut headers = vec![("Accept", "application/vnd.github+json")];
	if let Some(token) = &token {
		headers.push(("Authorization", token));
	}
	let Some((status, body)) = get(shared, agent, &url, &headers) else {
		return Lookup::Failed;
	};
	match status {
		200..=299 => {
			let Some(avatar) = serde_json::from_slice::<Value>(&body)
				.ok()
				.and_then(|commits| {
					commits
						.pointer("/0/author/avatar_url")?
						.as_str()
						.map(str::to_owned)
				})
				.filter(|url| !url.trim().is_empty())
			else {
				return Lookup::Missing;
			};
			let separator = if avatar.contains('?') { '&' } else { '?' };
			lookup_image(shared, agent, &format!("{avatar}{separator}s={SIZE}"))
		},
		403 | 429 => {
			shared.session.lock().github_blocked = true;
			Lookup::Failed
		},
		404 | 409 | 422 | 451 => {
			shared.session.lock().bad_repos.insert(github.clone());
			Lookup::Missing
		},
		_ => Lookup::Failed,
	}
}

/// `GET url` with `headers`: `(status, body)`, or `None` on a transport
/// failure (which pauses the network for [`OFFLINE_PAUSE`]).
fn get(
	shared: &Shared,
	agent: &ureq::Agent,
	url: &str,
	headers: &[(&str, &str)],
) -> Option<(u16, Vec<u8>)> {
	let mut request = agent.get(url);
	for (name, value) in headers {
		request = request.header(*name, *value);
	}
	let result = request.call().and_then(|mut response| {
		let status = response.status().as_u16();
		let body = response
			.body_mut()
			.with_config()
			.limit(MAX_BODY)
			.read_to_vec()?;
		Ok((status, body))
	});
	result
		.inspect_err(|_| {
			shared.session.lock().offline_until = Some(Instant::now() + OFFLINE_PAUSE);
		})
		.ok()
}

/// `GITHUB_TOKEN` or `GH_TOKEN`, when set.
fn github_token() -> Option<String> {
	["GITHUB_TOKEN", "GH_TOKEN"]
		.iter()
		.filter_map(|name| std::env::var(name).ok())
		.map(|token| token.trim().to_owned())
		.find(|token| !token.is_empty())
}

/// Percent-encodes a query value (`@` and `+` in emails).
fn percent_encode(value: &str) -> String {
	let mut encoded = String::with_capacity(value.len());
	for byte in value.bytes() {
		if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
			encoded.push(char::from(byte));
		} else {
			let _ = write!(encoded, "%{byte:02X}");
		}
	}
	encoded
}

/// `(owner, repo)` of a github.com remote URL: `https://github.com/o/r.git`,
/// `ssh://git@github.com/o/r`, scp-style `git@github.com:o/r.git`; `None`
/// for other hosts or malformed paths.
pub fn github_repo(url: &str) -> Option<(String, String)> {
	let url = url.trim();
	let (authority, path) = match url.split_once("://") {
		Some((_, rest)) => rest.split_once('/')?,
		None => url.split_once(':')?,
	};
	let host = authority
		.rsplit_once('@')
		.map_or(authority, |(_, host)| host);
	let host = host.split_once(':').map_or(host, |(host, _)| host);
	if !["github.com", "www.github.com", "ssh.github.com"]
		.iter()
		.any(|known| host.eq_ignore_ascii_case(known))
	{
		return None;
	}
	let path = path.trim_matches('/');
	let path = path.strip_suffix(".git").unwrap_or(path);
	let (owner, repo) = path.split_once('/')?;
	let valid = |part: &str| !part.is_empty() && !part.contains(['/', '?', '#', ' ']);
	(valid(owner) && valid(repo)).then(|| (owner.to_owned(), repo.to_owned()))
}

/// The cached avatar `dir/<key>.rgba`, if present and well-formed.
fn load_cached(dir: &Path, key: &str) -> Option<Avatar> {
	let rgba = std::fs::read(dir.join(format!("{key}.rgba"))).ok()?;
	(rgba.len() == (SIZE * SIZE * 4) as usize).then_some(Avatar { width: SIZE, height: SIZE, rgba })
}

/// Writes `avatar` to `dir/<key>.rgba` atomically; failures only cost a
/// refetch.
fn store_cached(dir: &Path, key: &str, avatar: &Avatar) {
	let tmp = dir.join(format!("{key}.rgba.tmp"));
	let _ = std::fs::create_dir_all(dir)
		.and_then(|()| std::fs::write(&tmp, &avatar.rgba))
		.and_then(|()| std::fs::rename(&tmp, dir.join(format!("{key}.rgba"))));
}

/// Whether the miss marker at `path` exists and is younger than
/// [`MISS_TTL`].
fn fresh_miss(path: &Path) -> bool {
	std::fs::metadata(path)
		.and_then(|meta| meta.modified())
		.ok()
		.and_then(|modified| SystemTime::now().duration_since(modified).ok())
		.is_some_and(|age| age < MISS_TTL)
}

/// Decodes a PNG or JPEG into a [`SIZE`]×[`SIZE`] premultiplied avatar
/// (center-cropped to a square).
pub fn decode(bytes: &[u8]) -> Option<Avatar> {
	let (width, height, rgba) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
		decode_png(bytes)?
	} else if bytes.starts_with(&[0xff, 0xd8]) {
		decode_jpeg(bytes)?
	} else {
		return None;
	};
	if width == 0 || height == 0 || rgba.len() != width * height * 4 {
		return None;
	}
	let side = width.min(height);
	let (x0, y0) = ((width - side) / 2, (height - side) / 2);
	let mut square = Vec::with_capacity(side * side * 4);
	for row in y0..y0 + side {
		let start = (row * width + x0) * 4;
		square.extend(
			rgba[start..start + side * 4]
				.as_chunks::<4>()
				.0
				.iter()
				.flat_map(|&pixel| premultiply(pixel)),
		);
	}
	let size = SIZE as usize;
	Some(Avatar { width: SIZE, height: SIZE, rgba: resize(&square, side, size) })
}

/// PNG → `(width, height, straight RGBA8)`.
fn decode_png(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
	let mut decoder = png::Decoder::new(Cursor::new(bytes));
	decoder.set_transformations(png::Transformations::normalize_to_color8());
	let mut reader = decoder.read_info().ok()?;
	let mut buffer = vec![0; reader.output_buffer_size()?];
	let info = reader.next_frame(&mut buffer).ok()?;
	let (width, height) = (info.width as usize, info.height as usize);
	let pixels = &buffer[..info.buffer_size()];
	let rgba = match info.color_type {
		png::ColorType::Rgba => pixels.to_vec(),
		png::ColorType::Rgb => pixels
			.as_chunks::<3>()
			.0
			.iter()
			.flat_map(|&[r, g, b]| [r, g, b, 255])
			.collect(),
		png::ColorType::GrayscaleAlpha => pixels
			.as_chunks::<2>()
			.0
			.iter()
			.flat_map(|&[l, a]| [l, l, l, a])
			.collect(),
		png::ColorType::Grayscale => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
		png::ColorType::Indexed => return None,
	};
	Some((width, height, rgba))
}

/// JPEG → `(width, height, straight RGBA8)`.
///
/// The decoder emits the file's own color space and this module converts
/// it: zune-jpeg's NEON color conversion is instantiated in this crate,
/// and the dev profile's Cranelift backend aborts on its intrinsics.
fn decode_jpeg(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
	let mut decoder = JpegDecoder::new(ZCursor::new(bytes));
	decoder.decode_headers().ok()?;
	let space = decoder.input_colorspace()?;
	if !matches!(
		space,
		ColorSpace::YCbCr | ColorSpace::Luma | ColorSpace::RGB | ColorSpace::CMYK | ColorSpace::YCCK
	) {
		return None;
	}
	decoder.set_options(DecoderOptions::default().jpeg_set_out_colorspace(space));
	let samples = decoder.decode().ok()?;
	let info = decoder.info()?;
	let rgba = match space {
		ColorSpace::Luma => samples.iter().flat_map(|&l| [l, l, l, 255]).collect(),
		ColorSpace::RGB => samples
			.as_chunks::<3>()
			.0
			.iter()
			.flat_map(|&[r, g, b]| [r, g, b, 255])
			.collect(),
		ColorSpace::YCbCr => samples
			.as_chunks::<3>()
			.0
			.iter()
			.flat_map(|&[y, cb, cr]| ycbcr_to_rgba(y, cb, cr))
			.collect(),
		ColorSpace::CMYK => samples
			.as_chunks::<4>()
			.0
			.iter()
			.flat_map(|&[c, m, y, k]| [scale(c, k), scale(m, k), scale(y, k), 255])
			.collect(),
		_ => samples
			.as_chunks::<4>()
			.0
			.iter()
			.flat_map(|&[y, cb, cr, k]| {
				let [r, g, b, _] = ycbcr_to_rgba(y, cb, cr);
				[scale(255 - r, k), scale(255 - g, k), scale(255 - b, k), 255]
			})
			.collect(),
	};
	Some((usize::from(info.width), usize::from(info.height), rgba))
}

/// JFIF (full-range BT.601) YCbCr → opaque RGBA.
fn ycbcr_to_rgba(y: u8, cb: u8, cr: u8) -> [u8; 4] {
	let (y, cb, cr) = (f32::from(y), f32::from(cb) - 128.0, f32::from(cr) - 128.0);
	[
		to_u8(1.402f32.mul_add(cr, y)),
		to_u8(0.714_136f32.mul_add(-cr, 0.344_136f32.mul_add(-cb, y))),
		to_u8(1.772f32.mul_add(cb, y)),
		255,
	]
}

/// `value * factor / 255`, rounded (Adobe CMYK/YCCK ink scaling).
#[expect(clippy::cast_possible_truncation, reason = "the quotient is at most 255")]
const fn scale(value: u8, factor: u8) -> u8 {
	((value as u16 * factor as u16 + 127) / 255) as u8
}

/// Straight RGBA → premultiplied (rounded).
const fn premultiply([r, g, b, a]: [u8; 4]) -> [u8; 4] {
	[scale(r, a), scale(g, a), scale(b, a), a]
}

/// Resamples a `src`×`src` premultiplied RGBA square to `dst`×`dst`: area
/// averaging when shrinking, bilinear when enlarging (separable passes).
fn resize(pixels: &[u8], src: usize, dst: usize) -> Vec<u8> {
	if src == dst {
		return pixels.to_vec();
	}
	let taps = weights(src, dst);
	// Horizontal pass: src rows × dst columns.
	let mut rows = vec![0.0f32; src * dst * 4];
	for y in 0..src {
		for (x, row_taps) in taps.iter().enumerate() {
			let out = &mut rows[(y * dst + x) * 4..][..4];
			for &(sx, w) in row_taps {
				let px = &pixels[(y * src + sx) * 4..][..4];
				for c in 0..4 {
					out[c] += f32::from(px[c]) * w;
				}
			}
		}
	}
	// Vertical pass: dst rows × dst columns.
	let mut result = Vec::with_capacity(dst * dst * 4);
	for column_taps in &taps {
		for x in 0..dst {
			let mut acc = [0.0f32; 4];
			for &(sy, w) in column_taps {
				let px = &rows[(sy * dst + x) * 4..][..4];
				for c in 0..4 {
					acc[c] += px[c] * w;
				}
			}
			let alpha = to_u8(acc[3]);
			result.extend([
				to_u8(acc[0]).min(alpha),
				to_u8(acc[1]).min(alpha),
				to_u8(acc[2]).min(alpha),
				alpha,
			]);
		}
	}
	result
}

/// Rounds and clamps a channel value.
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "clamped to 0..=255 first"
)]
const fn to_u8(value: f32) -> u8 {
	value.round().clamp(0.0, 255.0) as u8
}

/// For each of `dst` output samples, the `(source index, weight)` taps
/// (weights sum to 1): box coverage when shrinking, bilinear when enlarging.
#[expect(
	clippy::cast_precision_loss,
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "image dimensions are small; floor/ceil of non-negative in-range values"
)]
fn weights(src: usize, dst: usize) -> Vec<Vec<(usize, f32)>> {
	let scale = src as f32 / dst as f32;
	(0..dst)
		.map(|i| {
			if scale >= 1.0 {
				let (start, end) = (i as f32 * scale, (i + 1) as f32 * scale);
				let first = start.floor() as usize;
				let last = (end.ceil() as usize).min(src);
				(first..last)
					.map(|s| {
						let cover = (end.min((s + 1) as f32) - start.max(s as f32)).max(0.0);
						(s, cover / scale)
					})
					.filter(|&(_, w)| w > 0.0)
					.collect()
			} else {
				let center = ((i as f32 + 0.5) * scale - 0.5).clamp(0.0, (src - 1) as f32);
				let left = center.floor() as usize;
				let right = (left + 1).min(src - 1);
				let t = center - left as f32;
				if right == left {
					vec![(left, 1.0)]
				} else {
					vec![(left, 1.0 - t), (right, t)]
				}
			}
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use std::sync::mpsc;

	use super::*;

	/// A 16×16 JPEG filled with rgb(200, 40, 40) (PIL, quality 90).
	const JPEG: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xdb\x00C\x00\x03\x02\x02\x03\x02\x02\x03\x03\x03\x03\x04\x03\x03\x04\x05\x08\x05\x05\x04\x04\x05\x0a\x07\x07\x06\x08\x0c\x0a\x0c\x0c\x0b\x0a\x0b\x0b\x0d\x0e\x12\x10\x0d\x0e\x11\x0e\x0b\x0b\x10\x16\x10\x11\x13\x14\x15\x15\x15\x0c\x0f\x17\x18\x16\x14\x18\x12\x14\x15\x14\xff\xdb\x00C\x01\x03\x04\x04\x05\x04\x05\x09\x05\x05\x09\x14\x0d\x0b\x0d\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\x14\xff\xc0\x00\x11\x08\x00\x10\x00\x10\x03\x01\x22\x00\x02\x11\x01\x03\x11\x01\xff\xc4\x00\x15\x00\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x07\xff\xc4\x00\x14\x10\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xff\xc4\x00\x15\x01\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x07\x08\xff\xc4\x00\x14\x11\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xff\xda\x00\x0c\x03\x01\x00\x02\x11\x03\x11\x00?\x00\x8a\x007Z\xaf\xff\xd9";

	/// A unique scratch directory under the system temp dir, removed on drop.
	struct TempDir(PathBuf);

	impl TempDir {
		/// Creates `kraken-avatars-<tag>-<pid>-<nanos>`.
		fn new(tag: &str) -> Self {
			let nanos = jiff::Timestamp::now().as_nanosecond();
			let dir = std::env::temp_dir()
				.join(format!("kraken-avatars-{tag}-{}-{nanos}", std::process::id()));
			std::fs::create_dir_all(&dir).unwrap();
			Self(dir)
		}
	}

	impl Drop for TempDir {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}

	/// Encodes straight RGBA as a PNG.
	fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
		let mut bytes = Vec::new();
		let mut encoder = png::Encoder::new(&mut bytes, width, height);
		encoder.set_color(png::ColorType::Rgba);
		encoder.set_depth(png::BitDepth::Eight);
		let mut writer = encoder.write_header().unwrap();
		writer.write_image_data(rgba).unwrap();
		writer.finish().unwrap();
		bytes
	}

	/// The premultiplied pixel at `(x, y)`.
	fn pixel(avatar: &Avatar, x: usize, y: usize) -> [u8; 4] {
		let i = (y * avatar.width as usize + x) * 4;
		avatar.rgba[i..i + 4].try_into().unwrap()
	}

	/// An owned `(owner, repo)`.
	fn pair(owner: &str, repo: &str) -> (String, String) {
		(owner.to_owned(), repo.to_owned())
	}

	#[test]
	fn github_repo_parses_https_ssh_and_scp_remotes() {
		assert_eq!(
			github_repo("https://github.com/rust-lang/rust.git"),
			Some(pair("rust-lang", "rust"))
		);
		assert_eq!(github_repo("https://user:tok@github.com/o/r/"), Some(pair("o", "r")));
		assert_eq!(github_repo("git@github.com:o/r.git"), Some(pair("o", "r")));
		assert_eq!(github_repo("ssh://git@github.com/o/r"), Some(pair("o", "r")));
		assert_eq!(github_repo("ssh://git@ssh.github.com:443/o/r.git"), Some(pair("o", "r")));
		assert_eq!(github_repo(" GitHub.com:o/r "), Some(pair("o", "r")));
		assert_eq!(github_repo("https://gitlab.com/o/r.git"), None);
		assert_eq!(github_repo("git@bitbucket.org:o/r.git"), None);
		assert_eq!(github_repo("https://github.com/o"), None);
		assert_eq!(github_repo("https://github.com/o/r/tree/main"), None);
		assert_eq!(github_repo("/local/path/repo"), None);
	}

	#[test]
	fn noreply_accounts_come_before_gravatar() {
		let gravatar = "https://www.gravatar.com/avatar/k?d=404&s=64";
		assert_eq!(image_urls("123+ada@users.noreply.github.com", "k"), [
			"https://avatars.githubusercontent.com/u/123?s=64",
			gravatar
		]);
		assert_eq!(image_urls("ada@users.noreply.github.com", "k"), [
			"https://avatars.githubusercontent.com/ada?s=64",
			gravatar
		]);
		assert_eq!(image_urls("ada@example.com", "k"), [gravatar]);
		// Malformed noreply addresses have no account to ask.
		for odd in [
			"+ada@users.noreply.github.com",
			"12x+ada@users.noreply.github.com",
			"123+@users.noreply.github.com",
		] {
			assert!(noreply_urls(odd).is_empty(), "{odd}");
		}
		assert_eq!(
			sha256_hex(&normalize("  MyEmailAddress@example.com ")),
			"84059b07d4be67b806386c0aad8070a23f18836bbaae342275dc0a83414c32ee"
		);
		assert_eq!(percent_encode("a+b@c.d"), "a%2Bb%40c.d");
	}

	#[test]
	fn png_is_cropped_downscaled_and_premultiplied() {
		// 160×128: a 16px transparent frame left/right (cropped away), then a
		// square that is opaque red on its left half and half-transparent
		// white on its right half.
		let (width, height) = (160usize, 128usize);
		let mut rgba = Vec::with_capacity(width * height * 4);
		for _y in 0..height {
			for x in 0..width {
				rgba.extend_from_slice(match x {
					0..16 | 144.. => &[0, 0, 255, 255],
					16..80 => &[255, 0, 0, 255],
					_ => &[255, 255, 255, 128],
				});
			}
		}
		let avatar = decode(&png(160, 128, &rgba)).unwrap();
		assert_eq!((avatar.width, avatar.height, avatar.rgba.len()), (64, 64, 64 * 64 * 4));
		assert_eq!(pixel(&avatar, 0, 0), [255, 0, 0, 255], "blue frame cropped away");
		assert_eq!(pixel(&avatar, 31, 40), [255, 0, 0, 255]);
		assert_eq!(pixel(&avatar, 63, 63), [128, 128, 128, 128], "premultiplied");
		let (pixels, _) = avatar.rgba.as_chunks::<4>();
		assert!(
			pixels
				.iter()
				.all(|&[r, g, b, a]| r <= a && g <= a && b <= a)
		);
	}

	#[test]
	fn small_png_is_upscaled_bilinearly() {
		let rgba = [[0, 0, 0, 255], [255, 255, 255, 255]].repeat(2).concat();
		let avatar = decode(&png(2, 2, &rgba)).unwrap();
		assert_eq!(avatar.width, 64);
		assert_eq!(pixel(&avatar, 0, 0), [0, 0, 0, 255]);
		assert_eq!(pixel(&avatar, 63, 0), [255, 255, 255, 255]);
		let middle = pixel(&avatar, 32, 10)[0];
		assert!((100..=160).contains(&middle), "blended edge, got {middle}");
	}

	#[test]
	fn jpeg_decodes_to_opaque_pixels() {
		let avatar = decode(JPEG).unwrap();
		assert_eq!((avatar.width, avatar.height), (64, 64));
		let [r, g, b, a] = pixel(&avatar, 20, 20);
		assert_eq!(a, 255);
		assert!(r.abs_diff(200) <= 4 && g.abs_diff(40) <= 4 && b.abs_diff(40) <= 4, "{r} {g} {b}");
		assert_eq!(decode(b"GIF89a"), None);
		assert_eq!(decode(&JPEG[..40]), None);
	}

	#[test]
	fn cached_avatars_resolve_from_disk_without_network() {
		let temp = TempDir::new("cache");
		let dir = temp.0.join(CACHE_SUBDIR);
		let key = sha256_hex(&normalize("Cached@Example.com"));
		let stored =
			Avatar { width: SIZE, height: SIZE, rgba: vec![7; (SIZE * SIZE * 4) as usize] };
		store_cached(&dir, &key, &stored);
		// A miss marker makes a second email resolve to nothing, also offline.
		std::fs::write(dir.join(format!("{}.none", sha256_hex("missing@example.com"))), b"").unwrap();

		let (sender, woken) = mpsc::channel();
		let mut avatars = Avatars::new(Some(temp.0.clone()), move || {
			let _ = sender.send(());
		});
		avatars.request("missing@example.com", None);
		avatars.request(" Cached@Example.com", None);
		avatars.request(" Cached@Example.com", None);
		woken.recv_timeout(Duration::from_secs(5)).unwrap();
		assert_eq!(avatars.drain(), vec![(String::from(" Cached@Example.com"), stored)]);
		assert!(woken.recv_timeout(Duration::from_millis(200)).is_err(), "deduplicated");
		assert!(avatars.drain().is_empty());
	}

	#[test]
	fn cache_rejects_malformed_files_and_stale_misses() {
		let temp = TempDir::new("malformed");
		std::fs::write(temp.0.join("k.rgba"), [1, 2, 3]).unwrap();
		assert_eq!(load_cached(&temp.0, "k"), None);
		assert!(!fresh_miss(&temp.0.join("absent.none")));
		let marker = temp.0.join("old.none");
		std::fs::write(&marker, b"").unwrap();
		assert!(fresh_miss(&marker));
		let old = SystemTime::now() - MISS_TTL - Duration::from_secs(60);
		std::fs::File::options()
			.write(true)
			.open(&marker)
			.unwrap()
			.set_modified(old)
			.unwrap();
		assert!(!fresh_miss(&marker));
	}
}
