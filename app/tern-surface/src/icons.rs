//! The shared icon table (`docs/src/elements/data.md`): icon names and
//! roles to Tern's icons.
//!
//! Names and roles resolve to Tern's icon set (`stencil-tern-icons`: the
//! framework's glyphs and `app/tern-icons/svg`); `provider:<id>` names a
//! model provider's logo by omp's provider id ([`named`]). Icon glyphs inside
//! text arrive as Nerd Font codepoints in `icon` spans and render in the
//! Nerd-patched mono face instead ([`crate::text`]). A plugin package's own
//! icons ([`register`]) are drawn by [`resolve`].

use std::{collections::HashMap, sync::LazyLock};

use parking_lot::Mutex;
use stencil_icons::AnyIcon;
use tern_icons::Icon;

/// The prefix of a package icon's name ([`package_key`]).
const PACKAGE: &str = "package:";
/// Most package icons one process keeps: each distinct file stays for good.
const PACKAGES_MAX: usize = 1024;

/// Registered package icons by [`package_key`]. Std `HashMap`: the keys come
/// from remote hosts' catalogs.
static PACKAGES: LazyLock<Mutex<HashMap<String, AnyIcon>>> = LazyLock::new(Mutex::default);

/// The name plugin `plugin`'s own icon `name` with SVG `svg` goes by:
/// `package:<plugin>/<name>/<hash of svg>`, so an edited file is a new name.
#[must_use]
pub fn package_key(plugin: &str, name: &str, svg: &str) -> String {
	format!("{PACKAGE}{plugin}/{name}/{:016x}", stencil_hash::stable_hash(svg.as_bytes()))
}

/// Makes `svg` drawable under its [`package_key`]; nothing
/// when it already is. An SVG that is not an icon, or one past the process's
/// limit, draws as a puzzle.
pub fn register(plugin: &str, name: &str, svg: &str) {
	let key = package_key(plugin, name, svg);
	let mut packages = PACKAGES.lock();
	if packages.contains_key(&key) {
		return;
	}
	if packages.len() >= PACKAGES_MAX {
		tracing::warn!(%key, "too many plugin icons; this one draws as a puzzle");
		return;
	}
	match AnyIcon::leak(key.clone(), svg.to_owned()) {
		Ok(icon) => {
			packages.insert(key, icon);
		},
		Err(error) => tracing::warn!(%key, %error, "unusable plugin icon"),
	}
}

/// The icon `name` draws: a registered package icon for a `package:` name,
/// else Tern's ([`named`]).
#[must_use]
pub fn resolve(name: &str) -> Option<AnyIcon> {
	if name.starts_with(PACKAGE) {
		return PACKAGES.lock().get(name).copied();
	}
	named(name).map(Icon::any)
}

/// omp's icon names (its `symbols.ts` keys without the `icon.`/`status.`
/// prefix, and common aliases) that differ from Tern's.
const ALIASES: &[(&str, Icon)] = &[
	("success", Icon::Check),
	("done", Icon::Check),
	("error", Icon::X),
	("failed", Icon::X),
	("warning", Icon::Warn),
	("pending", Icon::Clock),
	("running", Icon::Activity),
	("aborted", Icon::Stop),
	("cancelled", Icon::Stop),
	("disabled", Icon::Minus),
	("model", Icon::Sparkle),
	("plan", Icon::List),
	("goal", Icon::Pin),
	("precise", Icon::Crosshair),
	("loop", Icon::Redo),
	("git", Icon::Branch),
	("pr", Icon::Merge),
	("tokens", Icon::Hash),
	// The context meter's boundaries (`context.speculation`,
	// `context.compaction`).
	("speculation", Icon::Selection),
	("compaction", Icon::Wand),
	("context", Icon::Layers),
	("cost", Icon::Hash),
	("time", Icon::Clock),
	("omp", Icon::AppOmp),
	("hermes", Icon::AppHermes),
	("claude", Icon::AppClaude),
	("codex", Icon::AppCodex),
	("agents", Icon::User),
	("agent", Icon::User),
	("job", Icon::Run),
	("cache", Icon::Database),
	("input", Icon::Download),
	("output", Icon::Send),
	("host", Icon::Laptop),
	("session", Icon::History),
	("worktree", Icon::Tree),
	("bash", Icon::Terminal),
	("shell", Icon::Terminal),
	("python", Icon::AppPython),
	("edit", Icon::Pen),
	("write", Icon::Pen),
	("read", Icon::Doc),
	("web", Icon::Globe),
	("url", Icon::Link),
	("todo", Icon::List),
	("task", Icon::Layers),
	("thinking", Icon::Sparkle),
	("settings", Icon::Sliders),
	// Settings pages (omp's `tab.*` symbols).
	("appearance", Icon::Ink),
	("interaction", Icon::Keyboard),
	("memory", Icon::Brain),
	("tools", Icon::Wand),
	("tasks", Icon::List),
	("providers", Icon::Server),
	("plugins", Icon::Box),
	("advisor", Icon::Sparkle),
	// Picker heads and scopes.
	("git-branch", Icon::Branch),
	("git-commit", Icon::Commit),
	("git-pull-request", Icon::Merge),
	("circle-dot", Icon::Info),
	("issue", Icon::Info),
	("sessions", Icon::Message),
	("sparkles", Icon::Sparkle),
	// Slash-command icons (omp's `SlashCommandIconName`) not named after a
	// Tern icon.
	("action", Icon::Terminal),
	("extension", Icon::Puzzle),
	("computer", Icon::Monitor),
	("stats", Icon::Chart),
	("news", Icon::Newspaper),
	("export", Icon::Open),
	("restart", Icon::Revert),
	("compress", Icon::Shrink),
	("handoff", Icon::Forward),
	("question", Icon::Help),
	("pencil", Icon::Pen),
	("folderMove", Icon::FolderGo),
	("folderPlus", Icon::FolderPlus),
	("folderMinus", Icon::FolderMinus),
	("hammer", Icon::AppHammer),
	("prewalk", Icon::Footprints),
	("jobs", Icon::Run),
	// Plan review's tools (an `omp.btn`'s click).
	("copyPlan", Icon::Copy),
	("externalEditor", Icon::Pen),
	("signIn", Icon::LogIn),
	("signOut", Icon::LogOut),
	("fast", Icon::Bolt),
	("voice", Icon::Mic),
	("rule", Icon::Scale),
	("skill", Icon::Lightbulb),
	("mcp", Icon::Plug),
	// The generic tool glyph (`icon.extensionTool`), as an unknown tool role.
	("extensionTool", Icon::Plug),
	// Status segments (`omp.status.<id>`) without an explicit icon.
	("path", Icon::Folder),
	("token_total", Icon::Hash),
	("time_spent", Icon::Clock),
];

/// omp provider ids without a logo of their own, and the logo of the same
/// brand they show.
const PROVIDERS: &[(&str, Icon)] = &[
	("apple", Icon::ProviderAppleIntelligence),
	("bedrock-mantle", Icon::ProviderAmazonBedrock),
	("cloudflare-workers-ai", Icon::ProviderCloudflareAiGateway),
	// Google's branding rules group the AI Ultra plan's models under the Gemini
	// spark.
	("google-ai-ultra", Icon::ProviderGemini),
];

/// Role suffixes (the segment after `omp.tool.`, else the second segment) and
/// their icons.
const ROLES: &[(&str, Icon)] = &[
	("bash", Icon::Terminal),
	("shell", Icon::Terminal),
	("eval", Icon::Code),
	("python", Icon::AppPython),
	("edit", Icon::Pen),
	("write", Icon::FilePlus),
	("changes", Icon::FilesPen),
	("apply_patch", Icon::Diff),
	("ast-edit", Icon::Wand),
	("ast_edit", Icon::Wand),
	("read", Icon::Doc),
	("grep", Icon::Search),
	("search", Icon::Search),
	("find", Icon::Sparkle),
	("glob", Icon::Search),
	("ls", Icon::Folder),
	("web", Icon::Globe),
	("web_search", Icon::Globe),
	("fetch", Icon::Globe),
	("browser", Icon::Globe),
	("todo", Icon::ListChecks),
	("task", Icon::Users),
	("agent_control", Icon::Send),
	("ask", Icon::Message),
	("plan_mode", Icon::Clipboard),
	("review", Icon::Shield),
	("compaction", Icon::Minimize),
	("memory", Icon::Brain),
	("proc", Icon::Activity),
	("wait", Icon::Timer),
	("lsp", Icon::Braces),
	("irc", Icon::Message),
	("notebook", Icon::Doc),
	("image", Icon::Image),
	("user", Icon::User),
	("assistant", Icon::Sparkle),
	("thinking", Icon::Sparkle),
	("think", Icon::Sparkle),
	("welcome", Icon::AppOmp),
	("skill", Icon::Bolt),
	("summary", Icon::History),
	("context", Icon::Layers),
	("jobs", Icon::Run),
	// Transcript: the error frame, custom/hook messages. Advisor notes bring
	// their severity's icon in their head row.
	("error", Icon::XCircle),
	("custom", Icon::Box),
	("hook", Icon::Link),
];

/// The icon for a displayed tool name in the compact agent tray.
pub(crate) fn for_tool_label(label: &str) -> Icon {
	fn letters(name: &str) -> impl Iterator<Item = u8> {
		name
			.bytes()
			.filter(|b| !matches!(b, b' ' | b'-' | b'_'))
			.map(|b| b.to_ascii_lowercase())
	}

	ROLES
		.iter()
		.find(|(role, _)| letters(role).eq(letters(label)))
		.map_or(Icon::Plug, |(_, icon)| *icon)
}

/// Command lens families (the segment after `lens.` in a block's role) and
/// their icons.
const LENSES: &[(&str, Icon)] = &[
	("git", Icon::Branch),
	("gh", Icon::Merge),
	("jj", Icon::Commit),
	("files", Icon::Folder),
	("view", Icon::File),
	("search", Icon::Search),
	("rust", Icon::AppHammer),
	("build", Icon::AppHammer),
	("js", Icon::AppNode),
	("py", Icon::AppPython),
	("go", Icon::AppGo),
	("sys", Icon::Cpu),
	("net", Icon::Globe),
	("docker", Icon::AppDocker),
	("k8s", Icon::Box),
	("tf", Icon::Layers),
	("cloud", Icon::Server),
	("docs", Icon::Doc),
];

/// The icon named `name`.
///
/// Tern's own name (`terminal`, `chev-r`), a provider's logo
/// (`provider:anthropic`, `provider:llama.cpp`), an omp alias (`success`,
/// `icon.folder`, `status.error`), else, for omp's tool symbols
/// (`tool.webSearch`), the icon of that tool's role ([`for_role`]).
pub fn named(name: &str) -> Option<Icon> {
	if let Some(id) = name.strip_prefix("provider:") {
		return provider(id);
	}
	let short = name.rsplit('.').next().unwrap_or(name);
	catalog(|file| file.cmp(short))
		.or_else(|| {
			ALIASES
				.iter()
				.find(|(alias, _)| *alias == short)
				.map(|(_, icon)| *icon)
		})
		.or_else(|| {
			let tool = name.strip_prefix("tool.")?;
			Some(
				ROLES
					.iter()
					.find(|(role, _)| camel_names(tool, role))
					.map_or(Icon::Plug, |(_, icon)| *icon),
			)
		})
}

/// Whether omp's camel-case symbol name `camel` (`webSearch`) is the
/// snake-case role `snake` (`web_search`).
fn camel_names(camel: &str, snake: &str) -> bool {
	let mut rest = snake.bytes();
	camel.bytes().all(|b| {
		if b.is_ascii_uppercase() {
			rest.next() == Some(b'_') && rest.next() == Some(b.to_ascii_lowercase())
		} else {
			rest.next() == Some(b)
		}
	}) && rest.next().is_none()
}

/// The generated catalog is in file-name order. Compare against its names
/// directly, including when a provider id needs normalization.
fn catalog(mut compare: impl FnMut(&str) -> std::cmp::Ordering) -> Option<Icon> {
	let index = Icon::ALL
		.binary_search_by(|icon| compare(icon.name()))
		.ok()?;
	Some(Icon::ALL[index])
}

/// The logo of the model provider omp calls `id`: `provider-<id>` with every
/// character but a letter or digit as `-` (`llama.cpp` → `provider-llama-cpp`),
/// else the logo [`PROVIDERS`] lends it.
fn provider(id: &str) -> Option<Icon> {
	let kebab = |b: u8| {
		if b.is_ascii_alphanumeric() {
			b.to_ascii_lowercase()
		} else {
			b'-'
		}
	};
	catalog(|file| match file.strip_prefix("provider-") {
		Some(slug) => slug.bytes().cmp(id.bytes().map(kebab)),
		None => file.cmp("provider-"),
	})
	.or_else(|| {
		PROVIDERS
			.iter()
			.find(|(p, _)| *p == id)
			.map(|(_, icon)| *icon)
	})
}

/// The icon a node's `role` implies (`omp.tool.bash` → terminal,
/// `lens.git.log` → branch), if any. Every lens role has one: an unknown
/// family reads as a terminal command.
pub fn for_role(role: &str) -> Option<Icon> {
	if let Some(lens) = role.strip_prefix("lens.") {
		let family = lens.split('.').next().unwrap_or(lens);
		return Some(
			LENSES
				.iter()
				.find(|(f, _)| *f == family)
				.map_or(Icon::Terminal, |(_, icon)| *icon),
		);
	}
	let mut parts = role.split('.').skip(1);
	let tool = if role.starts_with("omp.tool.") {
		parts.nth(1)
	} else {
		parts.next()
	};
	tool
		.and_then(|t| ROLES.iter().find(|(r, _)| *r == t).map(|(_, icon)| *icon))
		.or_else(|| role.starts_with("omp.tool").then_some(Icon::Plug))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn registered_package_icons_resolve_by_their_key_only() {
		const STROKE: &str =
			"<svg viewBox='0 0 16 16' stroke='currentColor'><path d='M2 8h12'/></svg>";
		register("p", "mark", STROKE);
		let first = resolve(&package_key("p", "mark", STROKE));
		register("p", "mark", STROKE);
		assert!(first.is_some());
		assert_eq!(resolve(&package_key("p", "mark", STROKE)), first, "one icon per file");
		assert_eq!(resolve(&package_key("p", "mark", "<svg/>")), None);
		assert_eq!(resolve("folder"), Some(Icon::Folder.any()));
	}

	#[test]
	fn roles_resolve_by_tool_then_fall_back_to_the_generic_tool_icon() {
		assert_eq!(for_role("omp.tool.bash"), Some(Icon::Terminal));
		assert_eq!(for_role("omp.tool.bash.output"), Some(Icon::Terminal));
		assert_eq!(for_role("omp.tool.mystery"), Some(Icon::Plug));
		assert_eq!(for_role("omp.user"), Some(Icon::User));
		assert_eq!(for_role("omp.status.model"), None);
	}

	#[test]
	fn lens_roles_resolve_by_family_and_fall_back_to_the_terminal() {
		assert_eq!(for_role("lens.git.log"), Some(Icon::Branch));
		assert_eq!(for_role("lens.sys.ps"), Some(Icon::Cpu));
		assert_eq!(for_role("lens.jj"), Some(Icon::Commit));
		assert_eq!(for_role("lens.mystery.thing"), Some(Icon::Terminal));
		assert_eq!(for_role("lens."), Some(Icon::Terminal));
	}

	#[test]
	fn every_alias_applies() {
		let dead: Vec<_> = ALIASES
			.iter()
			.filter(|(alias, icon)| {
				Icon::ALL.iter().any(|i| i.name() == *alias) || named(alias) != Some(*icon)
			})
			.map(|(alias, _)| *alias)
			.collect();
		assert!(dead.is_empty(), "aliases shadowed by an icon name or an earlier alias: {dead:?}");
	}

	#[test]
	fn omp_tool_symbols_fall_back_to_their_role_then_the_generic_tool() {
		// An alias still wins.
		assert_eq!(named("tool.bash"), Some(Icon::Terminal));
		assert_eq!(named("tool.webSearch"), Some(Icon::Globe));
		assert_eq!(named("tool.lsp"), Some(Icon::Braces));
		assert_eq!(named("tool.gl"), Some(Icon::Plug));
		// Only tool symbols fall back.
		assert_eq!(named("icon.mystery"), None);
		assert!(!camel_names("webSearchX", "web_search"));
		assert!(!camel_names("web", "web_search"));
	}

	#[test]
	fn providers_resolve_by_omp_id_then_by_brand() {
		assert_eq!(named("provider:anthropic"), Some(Icon::ProviderAnthropic));
		// Dots in omp's id are dashes in the file name, not icon prefixes.
		assert_eq!(named("provider:llama.cpp"), Some(Icon::ProviderLlamaCpp));
		assert_eq!(named("provider:LLAMA_CPP"), Some(Icon::ProviderLlamaCpp));
		assert_eq!(named("provider:apple"), Some(Icon::ProviderAppleIntelligence));
		assert_eq!(named("provider:google-ai-ultra"), Some(Icon::ProviderGemini));
		// No logo: the mark draws its initials.
		assert_eq!(named("provider:g0i"), None);
		assert_eq!(named("provider:"), None);
	}

	#[test]
	fn every_provider_alias_applies() {
		let dead: Vec<_> = PROVIDERS
			.iter()
			.filter(|(id, _)| {
				Icon::ALL
					.iter()
					.any(|i| i.name() == format!("provider-{id}"))
			})
			.map(|(id, _)| *id)
			.collect();
		assert!(dead.is_empty(), "provider aliases shadowed by a logo of their own: {dead:?}");
	}

	#[test]
	fn names_accept_tern_names_and_omp_aliases() {
		assert_eq!(named("chev-r"), Some(Icon::ChevR));
		assert_eq!(named("lock"), Some(Icon::Lock));
		assert_eq!(named("package"), Some(Icon::Package));
		assert_eq!(named("status.error"), Some(Icon::X));
		assert_eq!(named("icon.folder"), Some(Icon::Folder));
		assert_eq!(named("nope"), None);
	}

	/// Every icon of omp's `/debug` menu (`DEBUG_TOOLS` in
	/// `packages/coding-agent/src/debug/menu.ts`): its rows send these names.
	#[test]
	fn every_omp_debug_menu_icon_resolves() {
		const NAMES: &[&str] = &[
			"folder",
			"gauge",
			"flame",
			"package",
			"ram",
			"list",
			"computer",
			"terminal",
			"stethoscope",
			"broadcast",
			"wave",
			"bug",
			"export",
			"eraser",
		];
		let missing: Vec<_> = NAMES.iter().filter(|n| named(n).is_none()).collect();
		assert!(missing.is_empty(), "unresolved debug menu icons: {missing:?}");
	}

	/// Every name in omp's `SlashCommandIconName`
	/// (`packages/tui/src/theme/symbols.ts`): each slash command sends one
	/// (default `action`) for its autocomplete row.
	#[test]
	fn every_omp_slash_command_icon_resolves() {
		const NAMES: &[&str] = &[
			"action",
			"prompt",
			"extension",
			"settings",
			"gear",
			"shield",
			"wave",
			"compass",
			"inbox",
			"swap",
			"expand",
			"computer",
			"eye",
			"todo",
			"stats",
			"news",
			"keyboard",
			"export",
			"clipboard",
			"share",
			"broadcast",
			"globe",
			"copy",
			"plus",
			"restart",
			"eraser",
			"trash",
			"compress",
			"vibrate",
			"handoff",
			"history",
			"question",
			"rocket",
			"stethoscope",
			"redo",
			"bug",
			"memory",
			"pencil",
			"folderMove",
			"folderPlus",
			"folderMinus",
			"hammer",
			"power",
			"cart",
			"model",
			"plan",
			"prewalk",
			"goal",
			"precise",
			"pause",
			"loop",
			"session",
			"jobs",
			"gauge",
			"context",
			"agents",
			"branch",
			"tree",
			"signIn",
			"signOut",
			"advisor",
			"host",
			"package",
			"fast",
			"voice",
			"tools",
			"rule",
			"skill",
			"mcp",
			"pin",
		];
		let missing: Vec<_> = NAMES.iter().filter(|n| named(n).is_none()).collect();
		assert!(missing.is_empty(), "unresolved slash-command icons: {missing:?}");
	}
}
