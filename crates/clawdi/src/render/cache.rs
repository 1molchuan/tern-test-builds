//! A two-generation cache bounded by value cost (bytes) rather than entry
//! count.
//!
//! Lookups promote entries from the cold to the hot generation; when an
//! insert would push the hot generation past its budget, the hot generation
//! becomes the cold one and the old cold entries drop. That bounds the cache
//! at roughly twice the budget while keeping the recent working set.

use std::{collections::HashMap, hash::Hash};

/// Two-generation, cost-bounded cache.
#[derive(Clone, Debug)]
pub struct GenerationalCache<K, V> {
	hot:        HashMap<K, V>,
	cold:       HashMap<K, V>,
	hot_cost:   usize,
	hot_budget: usize,
	cost:       fn(&V) -> usize,
}

impl<K: Hash + Eq + Clone, V> GenerationalCache<K, V> {
	/// An empty cache whose hot generation holds up to `hot_budget` cost.
	pub fn new(hot_budget: usize, cost: fn(&V) -> usize) -> Self {
		Self { hot: HashMap::new(), cold: HashMap::new(), hot_cost: 0, hot_budget, cost }
	}

	/// The value under `key`, promoting a cold entry to the hot generation.
	pub fn get(&mut self, key: &K) -> Option<&V> {
		if !self.hot.contains_key(key) {
			let value = self.cold.remove(key)?;
			self.insert(key.clone(), value);
		}
		self.hot.get(key)
	}

	/// Stores `value` under `key` in the hot generation, rotating
	/// generations first when it would overflow the budget (an overwrite
	/// never rotates).
	pub fn insert(&mut self, key: K, value: V) {
		let added = (self.cost)(&value);
		if let Some(old) = self.hot.get(&key) {
			self.hot_cost -= (self.cost)(old);
		} else if self.hot_cost + added > self.hot_budget && !self.hot.is_empty() {
			self.cold = std::mem::take(&mut self.hot);
			self.hot_cost = 0;
		}
		self.cold.remove(&key);
		self.hot.insert(key, value);
		self.hot_cost += added;
	}

	/// Drops `key` from both generations.
	pub fn remove(&mut self, key: &K) {
		if let Some(old) = self.hot.remove(key) {
			self.hot_cost -= (self.cost)(&old);
		}
		self.cold.remove(key);
	}

	/// Drops everything.
	pub fn clear(&mut self) {
		self.hot.clear();
		self.cold.clear();
		self.hot_cost = 0;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn unit<V>(_: &V) -> usize {
		1
	}

	#[test]
	fn retains_last_two_generations_after_rotation() {
		let mut cache = GenerationalCache::new(4, unit::<String>);
		for key in 1..=12 {
			cache.insert(key, format!("value-{key}"));
		}
		for key in 5..=12 {
			let mut probe = cache.clone();
			assert_eq!(probe.get(&key), Some(&format!("value-{key}")), "recent key {key}");
		}
		for key in 1..=4 {
			let mut probe = cache.clone();
			assert_eq!(probe.get(&key), None, "key {key} should have aged out");
		}
	}

	#[test]
	fn promotion_keeps_read_entry_alive_across_many_rotations() {
		let mut cache = GenerationalCache::new(4, unit::<String>);
		cache.insert(0, "anchor".to_owned());
		for key in 1..=32 {
			assert_eq!(cache.get(&0).map(String::as_str), Some("anchor"), "before inserting {key}");
			cache.insert(key, format!("value-{key}"));
		}
		assert_eq!(cache.clone().get(&0).map(String::as_str), Some("anchor"));
		assert_eq!(cache.clone().get(&1), None, "an unpromoted early key should still age out");
	}

	#[test]
	fn overwrite_updates_without_rotating_at_capacity() {
		let mut cache = GenerationalCache::new(2, unit::<&str>);
		cache.insert(1, "one");
		cache.insert(2, "two");
		cache.insert(1, "ONE");
		assert_eq!(cache.get(&1), Some(&"ONE"));
		cache.insert(3, "three");
		cache.insert(4, "four");
		assert_eq!(cache.clone().get(&1), Some(&"ONE"));
		assert_eq!(cache.clone().get(&2), Some(&"two"), "an overwrite must not consume a generation");
		assert_eq!(cache.clone().get(&3), Some(&"three"));
		assert_eq!(cache.clone().get(&4), Some(&"four"));
	}

	#[test]
	fn rotates_by_cost_not_count() {
		let mut cache = GenerationalCache::new(10, |v: &usize| *v);
		cache.insert("a", 4);
		cache.insert("b", 4);
		cache.insert("c", 4); // 8 + 4 > 10: a/b rotate to cold
		cache.insert("d", 8); // 4 + 8 > 10: c rotates to cold, a/b drop
		for key in ["c", "d"] {
			assert!(cache.clone().get(&key).is_some(), "{key} should still be cached");
		}
		for key in ["a", "b"] {
			assert!(cache.clone().get(&key).is_none(), "{key} should be evicted");
		}
	}

	#[test]
	fn remove_drops_hot_and_cold_entries() {
		let mut hot = GenerationalCache::new(2, unit::<&str>);
		hot.insert(1, "one");
		hot.remove(&1);
		assert_eq!(hot.get(&1), None);

		let mut cold = GenerationalCache::new(2, unit::<&str>);
		cold.insert(1, "one");
		cold.insert(2, "two");
		cold.insert(3, "three");
		cold.remove(&1);
		assert_eq!(cold.get(&1), None);
		assert_eq!(cold.get(&2), Some(&"two"), "other cold entries stay available");
	}
}
