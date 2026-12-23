//! Spawning the flying `project>file +a -r` diff stats of agent edits.

use std::f64::consts::FRAC_PI_4;

use crate::{agents::FileEdit, state::EditPop};

/// The `SplitMix64` generator: a tiny seeded PRNG, so headless runs spawn
/// the same pops.
#[derive(Clone, Debug)]
pub struct SplitMix64 {
	/// Generator state.
	state: u64,
}

impl SplitMix64 {
	/// A generator seeded with `seed`.
	pub const fn new(seed: u64) -> Self {
		Self { state: seed }
	}

	/// The next 64 random bits.
	pub const fn next_u64(&mut self) -> u64 {
		self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.state;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}

	/// A uniform value in `low..=high` (53-bit resolution).
	pub fn range(&mut self, low: f64, high: f64) -> f64 {
		// The top 53 bits over 2⁵³ - 1 cover 0…1 inclusive, like Swift's
		// closed-range `random(in:)`.
		let unit = (self.next_u64() >> 11) as f64 / ((1_u64 << 53) - 1) as f64;
		low + (high - low) * unit
	}
}

/// Launches one [`EditPop`] per edited file.
///
/// Spawns are staggered, with a random launch angle in the 45°–135° cone and
/// an apex 0.5–0.75 × the pet square above the launch point. The live list
/// is capped so an edit storm can't wallpaper the window.
#[derive(Clone, Debug)]
pub struct EditPopSpawner {
	/// Angle and rise randomness.
	rng: SplitMix64,
}

impl EditPopSpawner {
	/// Highest launch angle, radians.
	pub const MAX_ANGLE: f64 = 3.0 * FRAC_PI_4;
	/// Longest file name shown in full, characters.
	pub const MAX_FILE_CHARS: usize = 24;
	/// Live pops kept at most (the oldest go first).
	pub const MAX_LIVE: usize = 12;
	/// Highest default apex.
	pub const MAX_RISE: f64 = 0.75;
	/// Lowest launch angle, radians (π/2 is straight up).
	pub const MIN_ANGLE: f64 = FRAC_PI_4;
	/// Lowest default apex, fraction of the pet square.
	pub const MIN_RISE: f64 = 0.5;
	/// Spawn delay between consecutive files of one edit, seconds.
	pub const STAGGER: f64 = 0.28;

	/// A spawner whose randomness is seeded with `seed`.
	pub const fn new(seed: u64) -> Self {
		Self { rng: SplitMix64::new(seed) }
	}

	/// `project>file` label for an edited `path`: the last component of
	/// `cwd` plus the file name (`/work/pi` + `/work/pi/a/b.ts` → `pi>b.ts`).
	/// No (or an empty) cwd → just the file name. File names over 24
	/// characters keep their last 23 behind `…` (the extension is the
	/// informative part).
	pub fn label(path: &str, cwd: Option<&str>) -> String {
		let mut file = last_path_component(path).to_owned();
		let chars = file.chars().count();
		if chars > Self::MAX_FILE_CHARS {
			let tail: String = file
				.chars()
				.skip(chars - (Self::MAX_FILE_CHARS - 1))
				.collect();
			file = format!("…{tail}");
		}
		match cwd.filter(|cwd| !cwd.is_empty()).map(last_path_component) {
			Some(project) if !project.is_empty() => format!("{project}>{file}"),
			_ => file,
		}
	}

	/// Appends one pop per `edits` entry to `pops` at `now` and trims `pops`
	/// to [`Self::MAX_LIVE`].
	pub fn spawn(
		&mut self,
		pops: &mut Vec<EditPop>,
		now: f64,
		edits: &[FileEdit],
		cwd: Option<&str>,
	) {
		for (index, edit) in edits.iter().enumerate() {
			// Index fits: callers pass at most a handful of files.
			let spawned_at = now + index as f64 * Self::STAGGER;
			let angle = self.rng.range(Self::MIN_ANGLE, Self::MAX_ANGLE);
			let rise = self.rng.range(Self::MIN_RISE, Self::MAX_RISE);
			pops.push(EditPop {
				label: Self::label(&edit.path, cwd),
				added: edit.added,
				removed: edit.removed,
				spawned_at,
				flight_time: EditPop::DEFAULT_FLIGHT,
				angle,
				rise,
			});
		}
		if pops.len() > Self::MAX_LIVE {
			pops.drain(..pops.len() - Self::MAX_LIVE);
		}
	}

	/// Drops the pops whose flight and fade have ended by `now`.
	pub fn prune(pops: &mut Vec<EditPop>, now: f64) {
		pops.retain(|pop| now - pop.spawned_at < pop.flight_time + EditPop::FADE_DURATION);
	}
}

/// The last component of `path` as `NSString.lastPathComponent` sees it:
/// trailing slashes ignored, `/` for the root.
fn last_path_component(path: &str) -> &str {
	let trimmed = path.trim_end_matches('/');
	if trimmed.is_empty() {
		return if path.is_empty() { "" } else { "/" };
	}
	trimmed.rsplit('/').next().unwrap_or(trimmed)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn stat(path: &str, added: u32, removed: u32) -> FileEdit {
		FileEdit { path: path.to_owned(), added, removed }
	}

	#[test]
	fn labels_join_project_and_file_and_keep_long_tails() {
		assert_eq!(EditPopSpawner::label("/work/pi/a/b.ts", Some("/work/pi")), "pi>b.ts");
		assert_eq!(EditPopSpawner::label("/work/pi/a/b.ts", None), "b.ts");
		assert_eq!(EditPopSpawner::label("/work/pi/a/b.ts", Some("")), "b.ts");
		assert_eq!(EditPopSpawner::label("b.ts", Some("/work/pi/")), "pi>b.ts");
		let long = "a_very_long_component_name.test.ts";
		let label = EditPopSpawner::label(long, None);
		assert_eq!(label.chars().count(), 24);
		assert_eq!(label, "…_component_name.test.ts");
		assert_eq!(EditPopSpawner::label(&long[10..], None), &long[10..]);
	}

	#[test]
	fn spawns_staggered_pops_in_the_cone_and_caps_the_list() {
		let mut spawner = EditPopSpawner::new(7);
		let mut pops = Vec::new();
		let edits: Vec<_> = (0..5).map(|i| stat(&format!("/p/f{i}.rs"), i, 0)).collect();
		spawner.spawn(&mut pops, 10.0, &edits, Some("/p"));
		assert_eq!(pops.len(), 5);
		for (i, pop) in pops.iter().enumerate() {
			assert!((pop.spawned_at - (10.0 + i as f64 * 0.28)).abs() < 1e-9);
			assert!((FRAC_PI_4..=3.0 * FRAC_PI_4).contains(&pop.angle));
			assert!((0.5..=0.75).contains(&pop.rise));
			assert_eq!(pop.flight_time, EditPop::DEFAULT_FLIGHT);
		}
		assert_eq!(pops[3].label, "p>f3.rs");
		assert_eq!(pops[3].added, 3);

		let storm: Vec<_> = edits[..4].iter().chain(&edits[..4]).cloned().collect();
		spawner.spawn(&mut pops, 11.0, &storm, None);
		assert_eq!(pops.len(), 12);
		assert_eq!(pops[0].label, "p>f1.rs", "the oldest pop went first");
	}

	#[test]
	fn same_seed_spawns_the_same_pops() {
		let edits = [stat("a.rs", 1, 1), stat("b.rs", 2, 2)];
		let mut a = Vec::new();
		let mut b = Vec::new();
		EditPopSpawner::new(42).spawn(&mut a, 0.0, &edits, None);
		EditPopSpawner::new(42).spawn(&mut b, 0.0, &edits, None);
		assert_eq!(a, b);
		assert_ne!(a[0].angle, a[1].angle);
	}

	#[test]
	fn prune_drops_pops_after_flight_and_fade() {
		let mut pops = Vec::new();
		EditPopSpawner::new(1).spawn(&mut pops, 0.0, &[stat("a", 1, 0), stat("b", 1, 0)], None);
		let life = EditPop::DEFAULT_FLIGHT + EditPop::FADE_DURATION;
		EditPopSpawner::prune(&mut pops, life - 0.01);
		assert_eq!(pops.len(), 2);
		EditPopSpawner::prune(&mut pops, life);
		assert_eq!(pops.len(), 1);
		assert_eq!(pops[0].label, "b");
	}
}
