//! What the models agents offer cost and can do.
//!
//! [`read`] hands over the [`Catalog`]: the public directory at
//! [`MODELS_URL`], cached under `cache/`. It blocks on the disk and the
//! network, so call it on a background thread and share the catalog from
//! there (it takes a few megabytes). [`Catalog::get`] then answers from
//! memory for one entry of an agent's model list:
//!
//! ```no_run
//! # use stencil_acp::{Dirs, acp, models::{self, Catalog}};
//! # fn example(dirs: &Dirs, options: &[acp::SessionConfigSelectOption]) {
//! let mut catalog = Catalog::default();
//! models::read(dirs, "Tern/1.0", |newer| catalog = newer);
//! for option in options {
//! 	let info = catalog.get("claude", option);
//! }
//! # }
//! ```
//!
//! What the agent itself says about a model wins over the directory, and an
//! empty catalog still answers with that. Models are matched exactly, by
//! provider and id or name, after undoing the spellings each agent is known
//! to use; a model that isn't found has no answer rather than a similar
//! model's.
//!
//! Prices are the provider's list prices for its API. Whether they apply is
//! for the caller to decide: a subscription doesn't bill by the token, and a
//! gateway the user configured may charge something else.

use std::{
	collections::BTreeMap,
	fs, io,
	path::PathBuf,
	sync::Arc,
	time::{Duration, SystemTime},
};

use serde::Deserialize;
use serde_json::Value;

use crate::{Dirs, acp, ext::legacy, registry};

/// Where the public model directory lives.
pub const MODELS_URL: &str = "https://models.dev/api.json";

/// How old the cached directory may get before it is fetched again: it is
/// megabytes, and prices change rarely.
pub const STALE: Duration = Duration::from_hours(24);

/// The largest directory read.
const LIMIT: u64 = 64 * 1024 * 1024;

/// How long fetching the directory may take.
const TIMEOUT: Duration = Duration::from_mins(2);

/// Claude models that Claude Code runs with [`CLAUDE_WINDOW`] unless they
/// are named with `[1m]`; it runs newer ones with their full window.
const CLAUDE_OPT_IN: [&str; 2] = ["claude-opus-4-6", "claude-sonnet-4-6"];

/// The context window of [`CLAUDE_OPT_IN`] models without `[1m]`.
const CLAUDE_WINDOW: u64 = 200_000;

/// Mistral Vibe's names for models, and the directory's ids.
const VIBE_ALIASES: &[(&str, &str)] = &[
	("mistral-large-4-0", "mistral-large-4"),
	("mistral-medium-3.5", "mistral-medium-2604"),
	("mistral-medium-3-5", "mistral-medium-2604"),
];

/// Antigravity's names for models ([`spell`]ed), and the directory's ids.
const AGY_ALIASES: &[(&str, &str)] = &[("gemini-3-1-pro", "gemini-3-1-pro-preview")];

/// The thinking levels Antigravity ends model ids with.
const AGY_LEVELS: [&str; 6] = ["-minimal", "-low", "-medium", "-high", "-xhigh", "-max"];

/// Prices in US dollars per million tokens; zero when the provider doesn't
/// bill them (a free model, or one a plan includes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
	/// Input that isn't cached.
	pub input:  f64,
	/// Output, reasoning included.
	pub output: f64,
	/// Input read from the cache, if known.
	pub cached: Option<f64>,
}

/// The price of requests with a long prompt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tier {
	/// It applies to prompts of more tokens than this.
	pub above: u64,
	/// What they cost.
	pub price: Price,
}

/// What is known about a model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelInfo {
	/// Its price, for prompts no tier applies to.
	pub price:      Option<Price>,
	/// Its known prices for longer prompts, by rising size.
	pub tiers:      Vec<Tier>,
	/// How many of a Copilot plan's premium requests a prompt takes (`0.33`).
	pub multiplier: Option<f64>,
	/// Its context window in tokens. Codex's models have none: Codex runs
	/// them with a window well under the model's own and says which only once
	/// a session runs (its usage updates).
	pub context:    Option<u64>,
	/// The most tokens it writes in one response.
	pub output:     Option<u64>,
	/// Whether it sees images.
	pub images:     Option<bool>,
	/// Whether it can reason.
	pub reasons:    Option<bool>,
	/// Its reasoning levels, lowest first; empty when they aren't known.
	/// Codex and Antigravity offer others than the directory lists, so
	/// theirs are only known when the agent says them.
	pub levels:     Arc<[Box<str>]>,
}

/// An entry of an agent's model list, as [`Catalog::get`] takes it: a
/// `model` config option's value, a legacy model, or just an id or a name.
#[derive(Clone, Copy, Debug)]
pub struct Listed<'a> {
	/// Its id, or its name when that is all there is.
	pub id:          &'a str,
	/// What the agent calls it.
	pub name:        Option<&'a str>,
	/// What the agent says about it. Claude Code's aliases (`opus`) name
	/// their version only here or in the name.
	pub description: Option<&'a str>,
	/// The agent's `_meta` on it.
	pub meta:        Option<&'a acp::Meta>,
}

impl<'a> From<&'a str> for Listed<'a> {
	fn from(id: &'a str) -> Self {
		Self { id, name: None, description: None, meta: None }
	}
}

impl<'a> From<&'a acp::SessionConfigSelectOption> for Listed<'a> {
	fn from(option: &'a acp::SessionConfigSelectOption) -> Self {
		Self {
			id:          &option.value.0,
			name:        Some(&option.name),
			description: option.description.as_deref(),
			meta:        option.meta.as_ref(),
		}
	}
}

impl<'a> From<&'a legacy::Model> for Listed<'a> {
	fn from(model: &'a legacy::Model) -> Self {
		Self {
			id:          &model.id,
			name:        Some(&model.name),
			description: model.description.as_deref(),
			meta:        None,
		}
	}
}

/// The public directory's models by provider; the default one is empty.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
	/// Sorted by provider id.
	providers: Vec<(Box<str>, Vec<Entry>)>,
}

/// One model of a provider.
#[derive(Clone, Debug)]
struct Entry {
	id:   Box<str>,
	name: Box<str>,
	info: ModelInfo,
}

impl Catalog {
	/// What is known about `model`, an entry of the model list of the agent
	/// with id `agent` (`claude`, `codex`, `copilot`, `agy`, `vibe`,
	/// `opencode`); `None` when nothing is. Of other agents only what they say
	/// themselves is known.
	pub fn get<'a>(&self, agent: &str, model: impl Into<Listed<'a>>) -> Option<ModelInfo> {
		let model = model.into();
		let mut info = match agent {
			"claude" => self.claude(&model),
			"codex" => self.codex(model.id),
			"copilot" => self
				.entry("github-copilot", model.id)
				.or_else(|| self.named("github-copilot", |name| name.eq_ignore_ascii_case(model.id)))
				.map(|entry| entry.info.clone()),
			"agy" => self.antigravity(model.id),
			"vibe" => self.vibe(&model),
			"opencode" => model.id.split_once('/').and_then(|(provider, id)| {
				self
					.entry(provider, id)
					.or_else(|| self.named(provider, |name| name.eq_ignore_ascii_case(id)))
					.map(|entry| entry.info.clone())
			}),
			_ => None,
		}
		.unwrap_or_default();
		if agent == "claude"
			&& let Some(said) = model.description.and_then(said_price)
			&& info
				.price
				.is_none_or(|known| (Price { cached: known.cached, ..said }) != known)
		{
			info.price = Some(said);
			info.tiers.clear();
		}
		if let Some(meta) = model.meta {
			info.multiplier = meta.get("copilotUsage").and_then(multiplier);
			if let Some(levels) = said_levels(meta) {
				info.levels = levels;
			}
		}
		(info != ModelInfo::default()).then_some(info)
	}

	/// The models of `provider`, sorted by id.
	fn provider(&self, provider: &str) -> &[Entry] {
		self
			.providers
			.binary_search_by(|(id, _)| (**id).cmp(provider))
			.map_or(&[], |at| &self.providers[at].1)
	}

	/// The model of `provider` with exactly this id.
	fn entry(&self, provider: &str, id: &str) -> Option<&Entry> {
		let models = self.provider(provider);
		let at = models.binary_search_by(|entry| (*entry.id).cmp(id)).ok()?;
		Some(&models[at])
	}

	/// The model of `provider` whose name `is` the wanted one; `None` when
	/// models that differ share it.
	fn named(&self, provider: &str, is: impl Fn(&str) -> bool) -> Option<&Entry> {
		let mut found = self
			.provider(provider)
			.iter()
			.filter(|entry| is(&entry.name));
		let first = found.next()?;
		found.all(|other| other.info == first.info).then_some(first)
	}

	/// A model of Claude Code.
	fn claude(&self, model: &Listed<'_>) -> Option<ModelInfo> {
		let (id, million) = claude_id(model)?;
		let entry = self.entry("anthropic", &id).or_else(|| {
			// A snapshot the directory doesn't list by its date.
			let (id, date) = id.rsplit_once('-')?;
			(date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()))
				.then(|| self.entry("anthropic", id))?
		})?;
		let mut info = entry.info.clone();
		if !million && CLAUDE_OPT_IN.contains(&&*entry.id) {
			info.context = Some(CLAUDE_WINDOW);
		}
		Some(info)
	}

	/// A model of Codex, which drops `GPT-` from names (`6.2 Sol`) and, in its
	/// legacy list, ends ids with the effort (`gpt-6.2-sol[high]`).
	fn codex(&self, id: &str) -> Option<ModelInfo> {
		let id = id
			.strip_suffix(']')
			.and_then(|id| id.split_once('['))
			.map_or(id, |(id, _)| id);
		let entry = self.entry("openai", id).or_else(|| {
			let wanted = without_gpt(id);
			self.named("openai", |name| {
				let name = without_gpt(name);
				name.len() == wanted.len()
					&& name.bytes().zip(wanted.bytes()).all(|(a, b)| {
						a.eq_ignore_ascii_case(&b)
							|| (matches!(a, b' ' | b'-') && matches!(b, b' ' | b'-'))
					})
			})
		})?;
		Some(ModelInfo { context: None, levels: Arc::default(), ..entry.info.clone() })
	}

	/// A model of Antigravity: Gemini, or Claude on Google's Vertex. The
	/// thinking level may end its id (`gemini-4-neon-high`) or its name
	/// (`Gemini 4 Neon (High)`).
	fn antigravity(&self, id: &str) -> Option<ModelInfo> {
		let spelled = spell(id);
		let find = |id: &str| {
			let id = alias(AGY_ALIASES, id);
			["google", "google-vertex-anthropic"]
				.iter()
				.flat_map(|provider| self.provider(provider))
				.find(|entry| spells(&entry.id, id))
		};
		let entry = find(&spelled).or_else(|| {
			find(
				AGY_LEVELS
					.iter()
					.find_map(|level| spelled.strip_suffix(level))?,
			)
		})?;
		Some(ModelInfo { levels: Arc::default(), ..entry.info.clone() })
	}

	/// A model of Mistral Vibe. The user can call a model anything; its
	/// description is the id the API gets.
	fn vibe(&self, model: &Listed<'_>) -> Option<ModelInfo> {
		let id = model.description.unwrap_or(model.id);
		self
			.entry("mistral", alias(VIBE_ALIASES, id))
			.or_else(|| self.named("mistral", |name| name.eq_ignore_ascii_case(id)))
			.map(|entry| entry.info.clone())
	}

	/// Reads the directory, keeping what [`ModelInfo`] needs.
	fn parse(bytes: &[u8]) -> Result<Self, serde_json::Error> {
		let raw: BTreeMap<Box<str>, RawProvider> = serde_json::from_slice(bytes)?;
		// The few distinct lists of levels, shared by the models that have them.
		let mut levels: Vec<Arc<[Box<str>]>> = vec![Arc::default()];
		let providers = raw
			.into_iter()
			.map(|(provider, raw)| {
				let mut models = Vec::with_capacity(raw.models.len());
				for (id, model) in raw.models {
					model.entries(id, &mut levels, &mut models);
				}
				// A model listed itself comes before a mode that spells its id.
				models.sort_by(|a, b| a.id.cmp(&b.id));
				models.dedup_by(|b, a| a.id == b.id);
				(provider, models)
			})
			.collect();
		Ok(Self { providers })
	}
}

/// Hands `found` the cached catalog, if there is one, however old; then, when
/// that is missing, broken or [`STALE`], a freshly fetched one.
///
/// A failed fetch is logged and leaves the cache as it is, for the next call
/// to try again.
///
/// Blocks: `found` runs on this thread.
pub fn read(dirs: &Dirs, user_agent: &str, found: impl FnMut(Catalog)) {
	read_with(dirs, found, || {
		registry::get(&registry::http_agent_within(user_agent, TIMEOUT), MODELS_URL, LIMIT)
	});
}

/// [`read`], with the directory's bytes from `fetch`.
fn read_with(
	dirs: &Dirs,
	mut found: impl FnMut(Catalog),
	fetch: impl FnOnce() -> Result<Vec<u8>, String>,
) {
	let _span = tracing::debug_span!("models_read").entered();
	let stale = match load(dirs) {
		Some((catalog, at)) => {
			found(catalog);
			SystemTime::now()
				.duration_since(at)
				.is_ok_and(|age| age >= STALE)
		},
		None => true,
	};
	if !stale {
		return;
	}
	let fetched = fetch().and_then(|bytes| {
		let catalog = Catalog::parse(&bytes).map_err(|e| e.to_string())?;
		Ok((bytes, catalog))
	});
	match fetched {
		Ok((bytes, catalog)) => {
			if let Err(error) = registry::write_atomic(&path(dirs), &bytes) {
				tracing::warn!(%error, "cannot cache the model directory");
			}
			tracing::info!(providers = catalog.providers.len(), "model directory fetched");
			found(catalog);
		},
		Err(error) => tracing::warn!(%error, "cannot fetch the model directory"),
	}
}

/// The cached catalog and when it was fetched; `None` when there is none or
/// it can't be read.
fn load(dirs: &Dirs) -> Option<(Catalog, SystemTime)> {
	let path = path(dirs);
	let bytes = match fs::read(&path) {
		Ok(bytes) => bytes,
		Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
		Err(e) => {
			tracing::warn!(path = %path.display(), error = %e, "cannot read the cached model directory");
			return None;
		},
	};
	let catalog = Catalog::parse(&bytes)
		.inspect_err(|e| {
			tracing::warn!(path = %path.display(), error = %e, "cached model directory is malformed");
		})
		.ok()?;
	let fetched = fs::metadata(&path)
		.and_then(|meta| meta.modified())
		.unwrap_or(SystemTime::UNIX_EPOCH);
	Some((catalog, fetched))
}

/// The cached directory.
fn path(dirs: &Dirs) -> PathBuf {
	dirs.cache.join("models.json")
}

/// The directory's id of a model Claude Code lists, and whether it is named
/// with the 1M context window. An alias (`opus`, `haiku[1m]`, `default`)
/// moves from version to version with Claude Code's releases, so it only
/// counts with the version its name or description gives.
fn claude_id(model: &Listed<'_>) -> Option<(String, bool)> {
	let (id, hinted) = million(model.id);
	if id.starts_with("claude-") {
		return Some((id.to_owned(), hinted));
	}
	let (id, said) = claude_named(id, None).or_else(|| {
		let family = (id != "default").then_some(id);
		[model.name, model.description]
			.into_iter()
			.flatten()
			.find_map(|text| match million(text) {
				// The default model, when no other row of the list is it.
				(resolved, said)
					if family.is_none()
						&& resolved.starts_with("claude-")
						&& !resolved.contains(' ') =>
				{
					Some((resolved.to_owned(), said))
				},
				_ => claude_named(text, family),
			})
	})?;
	Some((id, hinted || said))
}

/// `id` without `[1m]`, and whether it had it.
fn million(id: &str) -> (&str, bool) {
	id.strip_suffix("[1m]").map_or((id, false), |id| (id, true))
}

/// The id of the Claude model `text` starts with (`Opus 5.5`, `Opus 4.6 with
/// 1M context · Most capable`, `Use the default model (currently Opus 5.5)`),
/// and whether it says it has the 1M context window. With `family`, only a
/// model of that one.
fn claude_named(text: &str, family: Option<&str>) -> Option<(String, bool)> {
	let text = text
		.split_once("(currently ")
		.map_or(text, |(_, model)| model);
	let (name, rest) = text
		.strip_prefix("Claude ")
		.unwrap_or(text)
		.split_once(' ')?;
	let end = rest
		.find(|c: char| !c.is_ascii_digit() && c != '.')
		.unwrap_or(rest.len());
	let (version, tail) = rest.split_at(end);
	if version.is_empty() || family.is_some_and(|family| !family.eq_ignore_ascii_case(name)) {
		return None;
	}
	let million = tail.starts_with(" with 1M context") || tail.starts_with(" (1M context)");
	(million || tail.is_empty() || tail.starts_with(" ·") || tail.starts_with(')')).then(|| {
		(format!("claude-{}-{}", name.to_ascii_lowercase(), version.replace('.', "-")), million)
	})
}

/// The price in one of Claude Code's descriptions (`Opus 5.5 · Best for
/// everyday, complex tasks · $4/$20 per Mtok`), which it gives accounts that
/// pay by the token.
fn said_price(description: &str) -> Option<Price> {
	let (text, _) = description.split_once(" per Mtok")?;
	let (input, output) = text.rsplit(' ').next()?.split_once('/')?;
	let dollars = |text: &str| text.strip_prefix('$')?.parse().ok();
	Some(Price { input: dollars(input)?, output: dollars(output)?, cached: None })
}

/// Copilot's `copilotUsage` (`"0.33x"`).
fn multiplier(usage: &Value) -> Option<f64> {
	usage.as_str()?.strip_suffix('x')?.parse().ok()
}

/// The reasoning levels an agent lists on a model: Vibe's `thinking_levels`,
/// or the Claude and Codex adapters' `jetbrains.air.reasoningEfforts`.
fn said_levels(meta: &acp::Meta) -> Option<Arc<[Box<str>]>> {
	let levels = meta.get("thinking_levels").or_else(|| {
		meta
			.get("jetbrains")?
			.get("air")?
			.get("reasoningEfforts")?
			.get("values")
	})?;
	let levels: Arc<[Box<str>]> = levels
		.as_array()?
		.iter()
		.filter_map(|level| level.as_str().map(Into::into))
		.collect();
	(!levels.is_empty()).then_some(levels)
}

/// `name` without the `GPT-` it starts with.
const fn without_gpt(name: &str) -> &str {
	match name.split_at_checked(4) {
		Some((gpt, rest)) if gpt.eq_ignore_ascii_case("gpt-") => rest,
		_ => name,
	}
}

/// The directory's id for `id`, by `aliases` or as it is.
fn alias<'a>(aliases: &[(&str, &'a str)], id: &'a str) -> &'a str {
	aliases
		.iter()
		.find(|(name, _)| *name == id)
		.map_or(id, |(_, id)| id)
}

/// `name` as an id: lowercase ASCII letters and digits, other runs a single
/// `-` (`Gemini 3.1 Pro (High)` is `gemini-3-1-pro-high`).
fn spell(name: &str) -> String {
	let mut id = String::with_capacity(name.len());
	for c in name.chars() {
		if c.is_ascii_alphanumeric() {
			id.push(c.to_ascii_lowercase());
		} else if !id.is_empty() && !id.ends_with('-') {
			id.push('-');
		}
	}
	if id.ends_with('-') {
		id.pop();
	}
	id
}

/// Whether `id`, without the version Vertex puts behind an `@`, is
/// `spelled` but for its punctuation.
fn spells(id: &str, spelled: &str) -> bool {
	let id = id.split_once('@').map_or(id, |(id, _)| id);
	id.len() == spelled.len()
		&& id
			.bytes()
			.zip(spelled.bytes())
			.all(|(a, b)| a == b || (b == b'-' && !a.is_ascii_alphanumeric()))
}

/// A provider in the directory (unknown fields are ignored, here and below).
#[derive(Deserialize)]
struct RawProvider {
	#[serde(default)]
	models: BTreeMap<Box<str>, RawModel>,
}

/// A model in the directory.
#[derive(Deserialize)]
struct RawModel {
	name:              Box<str>,
	reasoning:         Option<bool>,
	#[serde(default)]
	reasoning_options: Vec<RawReasoning>,
	modalities:        Option<RawModalities>,
	#[serde(default)]
	limit:             RawLimit,
	cost:              Option<RawCost>,
	experimental:      Option<RawExperimental>,
}

/// One way to set how a model reasons; `effort` ones have named levels.
#[derive(Deserialize)]
struct RawReasoning {
	#[serde(rename = "type")]
	kind:   Box<str>,
	#[serde(default)]
	values: Vec<Box<str>>,
}

#[derive(Deserialize)]
struct RawModalities {
	#[serde(default)]
	input: Vec<Box<str>>,
}

/// Limits in tokens; 0 when a model has none.
#[derive(Default, Deserialize)]
struct RawLimit {
	#[serde(default)]
	context: u64,
	#[serde(default)]
	output:  u64,
}

#[derive(Deserialize)]
struct RawCost {
	#[serde(flatten)]
	price: RawPrice,
	#[serde(default)]
	tiers: Vec<RawTier>,
}

#[derive(Clone, Copy, Deserialize)]
struct RawPrice {
	input:      f64,
	output:     f64,
	cache_read: Option<f64>,
}

#[derive(Deserialize)]
struct RawTier {
	#[serde(flatten)]
	price: RawPrice,
	tier:  RawTierSize,
}

#[derive(Deserialize)]
struct RawTierSize {
	#[serde(rename = "type")]
	kind: Box<str>,
	size: u64,
}

#[derive(Deserialize)]
struct RawExperimental {
	#[serde(default)]
	modes: BTreeMap<Box<str>, RawMode>,
}

/// Another way to run a model, such as `fast`. `OpenCode` lists it as a model
/// of its own, `{id}-{mode}`.
#[derive(Deserialize)]
struct RawMode {
	cost: Option<RawCost>,
}

impl From<RawPrice> for Price {
	fn from(raw: RawPrice) -> Self {
		Self { input: raw.input, output: raw.output, cached: raw.cache_read }
	}
}

impl RawCost {
	fn tiers(&self) -> Vec<Tier> {
		let mut tiers: Vec<Tier> = self
			.tiers
			.iter()
			.filter(|tier| &*tier.tier.kind == "context")
			.map(|tier| Tier { above: tier.tier.size, price: tier.price.into() })
			.collect();
		tiers.sort_by_key(|tier| tier.above);
		tiers
	}
}

impl RawModel {
	/// Adds the model with `id`, and its modes with a price of their own, to
	/// `into`; its list of levels is the one of `known` like it, added when
	/// new.
	fn entries(self, id: Box<str>, known: &mut Vec<Arc<[Box<str>]>>, into: &mut Vec<Entry>) {
		let levels = self
			.reasoning_options
			.into_iter()
			.find(|option| &*option.kind == "effort")
			.map_or_default(|option| option.values);
		let levels = known
			.iter()
			.find(|known| ***known == *levels)
			.cloned()
			.unwrap_or_else(|| {
				let levels: Arc<[Box<str>]> = levels.into();
				known.push(levels.clone());
				levels
			});
		let info = ModelInfo {
			price: self.cost.as_ref().map(|cost| cost.price.into()),
			tiers: self.cost.as_ref().map_or_default(RawCost::tiers),
			multiplier: None,
			context: (self.limit.context > 0).then_some(self.limit.context),
			output: (self.limit.output > 0).then_some(self.limit.output),
			images: self
				.modalities
				.map(|modalities| modalities.input.iter().any(|kind| &**kind == "image")),
			reasons: self.reasoning,
			levels,
		};
		for (mode, raw) in self.experimental.into_iter().flat_map(|e| e.modes) {
			let Some(cost) = raw.cost else {
				continue;
			};
			into.push(Entry {
				id:   format!("{id}-{mode}").into(),
				name: format!("{} {mode}", self.name).into(),
				info: ModelInfo { price: Some(cost.price.into()), tiers: cost.tiers(), ..info.clone() },
			});
		}
		into.push(Entry { id, name: self.name, info });
	}
}

#[cfg(test)]
mod tests {
	use std::fs::File;

	use serde_json::json;

	use super::*;

	/// Entries of <https://models.dev/api.json> of 2026-12-26 as they were,
	/// all but a few models left out.
	const DIRECTORY: &[u8] = include_bytes!("../tests/models-dev.json");

	fn catalog() -> Catalog {
		Catalog::parse(DIRECTORY).expect("the directory")
	}

	fn option(value: Value) -> acp::SessionConfigSelectOption {
		serde_json::from_value(value).expect("an option")
	}

	/// Input, output and cached price.
	fn price(info: Option<ModelInfo>) -> Option<(f64, f64, Option<f64>)> {
		let price = info?.price?;
		Some((price.input, price.output, price.cached))
	}

	#[test]
	fn a_listed_model_has_its_providers_facts() {
		let catalog = catalog();
		let levels = |info: &ModelInfo| {
			info
				.levels
				.iter()
				.map(ToString::to_string)
				.collect::<Vec<_>>()
		};

		let haiku = catalog.get("claude", "claude-haiku-5-5").expect("Haiku");
		assert_eq!(haiku.price, Some(Price { input: 0.1, output: 0.5, cached: Some(0.01) }));
		assert_eq!(haiku.tiers, [Tier {
			above: 100_000,
			price: Price { input: 0.5, output: 2.5, cached: Some(0.05) },
		}]);
		assert_eq!((haiku.context, haiku.output), (Some(1_000_000), Some(128_000)));
		assert_eq!((haiku.images, haiku.reasons), (Some(true), Some(true)));
		assert_eq!(levels(&haiku), ["low", "medium", "high", "xhigh", "max"]);

		// The same model costs what the provider it runs on takes.
		assert_eq!(
			price(catalog.get("opencode", "deepseek/deepseek-v4-pro")),
			Some((0.66, 1.98, Some(0.022)))
		);
		assert_eq!(
			price(catalog.get("opencode", "opencode/deepseek-v4-pro")),
			Some((1.74, 3.48, Some(0.145)))
		);
		assert_eq!(price(catalog.get("copilot", "claude-opus-5.5")), Some((4.0, 20.0, Some(0.2))));
		// OpenCode's name for the fast mode, which costs more.
		assert_eq!(
			price(catalog.get("opencode", "openai/gpt-6.2-sol-fast")),
			Some((4.0, 20.0, Some(0.2)))
		);
	}

	#[test]
	fn claudes_aliases_go_by_the_version_the_agent_names() {
		let catalog = catalog();
		// The rows of the Claude adapter 0.119.2 over Claude Code 2.1.321.
		let opus = option(json!({ "value": "opus", "name": "Opus 5.5",
			"description": "Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok" }));
		assert_eq!(price(catalog.get("claude", &opus)), Some((4.0, 20.0, Some(0.2))));
		let default = option(json!({ "value": "default", "name": "Default (recommended)",
			"description": "Opus 5.5" }));
		assert_eq!(catalog.get("claude", &default), catalog.get("claude", "claude-opus-5-5"));
		let haiku = option(json!({ "value": "haiku[1m]", "name": "Haiku",
			"description": "Haiku 5.5 with 1M context · Fastest for quick answers" }));
		assert_eq!(catalog.get("claude", &haiku), catalog.get("claude", "claude-haiku-5-5"));
		// A dated snapshot is the model it is of.
		assert_eq!(
			catalog.get("claude", "claude-opus-5-5-20261101"),
			catalog.get("claude", "claude-opus-5-5")
		);

		// 4.6 runs with 200K unless asked for more.
		let window = |id: &str| catalog.get("claude", id).and_then(|info| info.context);
		assert_eq!(window("claude-opus-4-6"), Some(200_000));
		assert_eq!(window("claude-opus-4-6[1m]"), Some(1_000_000));

		// Without a version, or with another family's, it could be any model.
		assert_eq!(catalog.get("claude", "opus"), None);
		let mapped = option(json!({ "value": "opus", "name": "Sonnet 5.5" }));
		assert_eq!(catalog.get("claude", &mapped), None);
	}

	#[test]
	fn the_other_agents_spellings_are_undone() {
		let catalog = catalog();
		let sol = catalog.get("codex", "gpt-6.2-sol").expect("Sol");
		assert_eq!(price(Some(sol.clone())), Some((2.0, 10.0, Some(0.1))));
		// Codex runs it with less than the model's window, and offers levels
		// (`ultra`) the directory doesn't list.
		assert_eq!((sol.context, sol.levels.len()), (None, 0));
		assert_eq!(catalog.get("codex", "6.2 Sol"), Some(sol.clone()));
		assert_eq!(catalog.get("codex", "gpt-6.2-sol[high]"), Some(sol));

		let neon = catalog.get("agy", "gemini-4-neon");
		assert_eq!(price(neon.clone()), Some((3.0, 15.0, Some(0.15))));
		assert_eq!(catalog.get("agy", "gemini-4-neon-xhigh"), neon);
		assert_eq!(catalog.get("agy", "Gemini 4 Neon (XHigh)"), neon);
		assert_eq!(price(catalog.get("agy", "Gemini 3.1 Pro (Low)")), Some((2.0, 12.0, Some(0.2))));
		assert_eq!(price(catalog.get("agy", "Claude Opus 5.5 (High)")), Some((4.0, 20.0, Some(0.2))));

		// Vibe's id is the user's to choose; the description is the API's.
		let large = option(json!({ "value": "work", "name": "Mistral Large 4",
			"description": "mistral-large-4-0",
			"_meta": { "thinking_levels": ["low", "high"] } }));
		let large = catalog.get("vibe", &large).expect("Large");
		assert_eq!(price(Some(large.clone())), Some((0.7, 2.1, Some(0.07))));
		assert_eq!(large.levels, ["low", "high"].map(Box::from).into());
		let local = option(json!({ "value": "mistral-large-4-0", "name": "Local",
			"description": "my-finetune" }));
		assert_eq!(catalog.get("vibe", &local), None);
	}

	#[test]
	fn a_similar_model_is_not_an_answer() {
		let catalog = catalog();
		for (agent, model) in [
			("claude", "claude-opus-5-7"),
			("claude", "claude-opus-5"),
			("claude", "Opus 5.55"),
			("codex", "gpt-6.2"),
			("codex", "gpt-6.2-sol-mini"),
			("codex", "openai/gpt-6.2-sol"),
			("copilot", "claude-opus-5"),
			("copilot", "auto"),
			("agy", "Orchestrator (Neon)"),
			("agy", "gemini-4-neon-lite"),
			("vibe", "mistral-large-5-0"),
			// A gateway of the user's, whose prices are its own.
			("opencode", "axonhub-ds/deepseek-v4-pro"),
			("opencode", "deepseek-v4-pro"),
			("someone-elses", "claude-opus-5-5"),
		] {
			assert_eq!(catalog.get(agent, model), None, "{agent} {model}");
		}
	}

	#[test]
	fn what_the_agent_says_wins_and_needs_no_directory() {
		let empty = Catalog::default();
		let sonnet = option(json!({ "value": "claude-sonnet-5.5", "name": "Claude Sonnet 5.5",
			"_meta": { "copilotUsage": "0.33x", "copilotEnablement": "enabled" } }));
		assert_eq!(
			empty
				.get("copilot", &sonnet)
				.and_then(|info| info.multiplier),
			Some(0.33)
		);
		let opus = option(json!({ "value": "opus", "name": "Opus 5.5",
			"description": "Opus 5.5 · $3/$15 per Mtok",
			"_meta": { "jetbrains": { "air": { "reasoningEfforts": {
				"values": ["low", "max"], "recommended": "low" } } } } }));
		assert_eq!(price(empty.get("claude", &opus)), Some((3.0, 15.0, None)));
		// A price the directory hasn't caught up with takes its cached price
		// along; the rest of it still holds.
		let opus = catalog().get("claude", &opus).expect("Opus");
		assert_eq!(price(Some(opus.clone())), Some((3.0, 15.0, None)));
		assert_eq!(opus.context, Some(1_000_000));
		assert_eq!(opus.levels, ["low", "max"].map(Box::from).into());
	}

	/// What [`read_with`] hands over for a cache of `cached` bytes and age,
	/// with `fetched` online: whether each catalog knows Haiku 5.5. Then how
	/// often it fetched, and the cache it left.
	fn read_cache(
		cached: Option<(&[u8], Duration)>,
		fetched: Result<&[u8], &str>,
	) -> (Vec<bool>, usize, Option<Vec<u8>>) {
		let dir = tempfile::tempdir().expect("a directory");
		let dirs = Dirs { agents: dir.path().join("agents"), cache: dir.path().join("cache") };
		if let Some((bytes, age)) = cached {
			registry::write_atomic(&path(&dirs), bytes).expect("the cache");
			File::options()
				.write(true)
				.open(path(&dirs))
				.and_then(|file| file.set_modified(SystemTime::now() - age))
				.expect("its age");
		}
		let (mut found, mut fetches) = (Vec::new(), 0);
		read_with(
			&dirs,
			|catalog| found.push(catalog.get("claude", "claude-haiku-5-5").is_some()),
			|| {
				fetches += 1;
				fetched.map(<[u8]>::to_vec).map_err(ToOwned::to_owned)
			},
		);
		(found, fetches, fs::read(path(&dirs)).ok())
	}

	#[test]
	fn a_stale_cache_serves_until_a_newer_directory_is_in() {
		const OLD: &[u8] = br#"{"anthropic":{"models":{}}}"#;
		let (hour, week) = (Duration::from_hours(1), Duration::from_hours(24 * 7));
		let new = || Some(DIRECTORY.to_vec());
		let old = || Some(OLD.to_vec());

		assert_eq!(read_cache(None, Ok(DIRECTORY)), (vec![true], 1, new()));
		assert_eq!(read_cache(Some((OLD, hour)), Ok(DIRECTORY)), (vec![false], 0, old()));
		assert_eq!(read_cache(Some((OLD, week)), Ok(DIRECTORY)), (vec![false, true], 1, new()));
		// Offline, or answered by something else: the old one stays.
		assert_eq!(read_cache(Some((OLD, week)), Err("offline")), (vec![false], 1, old()));
		assert_eq!(read_cache(Some((OLD, week)), Ok(b"<html>")), (vec![false], 1, old()));
	}

	#[test]
	fn a_broken_cache_is_fetched_again() {
		let broken = &DIRECTORY[..DIRECTORY.len() / 2];
		let cached = Some((broken, Duration::ZERO));
		assert_eq!(read_cache(cached, Ok(DIRECTORY)), (vec![true], 1, Some(DIRECTORY.to_vec())));
		assert_eq!(read_cache(cached, Err("offline")).0, Vec::<bool>::new());
	}
}
