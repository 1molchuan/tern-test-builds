//! Built-in language server registry, language ID detection, workspace root
//! discovery, and binary resolution on `$PATH`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::types::{LspConfig, ServerOverride};

/// Static specification of a built-in language server candidate.
#[derive(Clone, Copy, Debug)]
pub struct ServerSpec {
	/// Stable registry key (e.g. `"rust-analyzer"`, `"vtsls"`).
	pub name:         &'static str,
	/// Executable binary name to search for on `$PATH`.
	pub binary:       &'static str,
	/// Default CLI arguments passed to the binary.
	pub args:         &'static [&'static str],
	/// LSP language IDs handled by this server.
	pub languages:    &'static [&'static str],
	/// Workspace root marker files/directories searched upward from a file.
	pub root_markers: &'static [&'static str],
}

/// Resolved launch command for a language server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedServer {
	/// Registry key or language key.
	pub name:                   String,
	/// Absolute path of the host-installed executable.
	pub command:                PathBuf,
	/// Absolute host search directories used by this server and its
	/// subprocesses.
	pub path:                   std::ffi::OsString,
	/// Command arguments.
	pub args:                   Vec<String>,
	/// Workspace root directory.
	pub workspace_root:         PathBuf,
	/// Optional initialization options from user override.
	pub initialization_options: Option<Value>,
}

/// Built-in server registry in preference order per language.
pub const BUILTIN_SERVERS: &[ServerSpec] = &[
	ServerSpec {
		name:         "rust-analyzer",
		binary:       "rust-analyzer",
		args:         &[],
		languages:    &["rust"],
		root_markers: &["Cargo.toml", "rust-project.json", ".git"],
	},
	ServerSpec {
		name:         "vtsls",
		binary:       "vtsls",
		args:         &["--stdio"],
		languages:    &["typescript", "typescriptreact", "javascript", "javascriptreact"],
		root_markers: &["tsconfig.json", "jsconfig.json", "package.json", ".git"],
	},
	ServerSpec {
		name:         "typescript-language-server",
		binary:       "typescript-language-server",
		args:         &["--stdio"],
		languages:    &["typescript", "typescriptreact", "javascript", "javascriptreact"],
		root_markers: &["tsconfig.json", "jsconfig.json", "package.json", ".git"],
	},
	ServerSpec {
		name:         "basedpyright",
		binary:       "basedpyright-langserver",
		args:         &["--stdio"],
		languages:    &["python"],
		root_markers: &[
			"pyproject.toml",
			"pyrightconfig.json",
			"setup.py",
			"requirements.txt",
			".git",
		],
	},
	ServerSpec {
		name:         "pyright",
		binary:       "pyright-langserver",
		args:         &["--stdio"],
		languages:    &["python"],
		root_markers: &[
			"pyproject.toml",
			"pyrightconfig.json",
			"setup.py",
			"requirements.txt",
			".git",
		],
	},
	ServerSpec {
		name:         "pylsp",
		binary:       "pylsp",
		args:         &[],
		languages:    &["python"],
		root_markers: &["pyproject.toml", "setup.py", "requirements.txt", ".git"],
	},
	ServerSpec {
		name:         "gopls",
		binary:       "gopls",
		args:         &[],
		languages:    &["go", "gomod", "gowork"],
		root_markers: &["go.work", "go.mod", ".git"],
	},
	ServerSpec {
		name:         "clangd",
		binary:       "clangd",
		args:         &[],
		languages:    &["c", "cpp", "objc", "objcpp"],
		root_markers: &["compile_commands.json", ".clangd", "CMakeLists.txt", "Makefile", ".git"],
	},
	ServerSpec {
		name:         "zls",
		binary:       "zls",
		args:         &[],
		languages:    &["zig"],
		root_markers: &["build.zig", "build.zig.zon", ".git"],
	},
	ServerSpec {
		name:         "lua-language-server",
		binary:       "lua-language-server",
		args:         &[],
		languages:    &["lua", "luau"],
		root_markers: &[".luarc.json", ".luarc.jsonc", ".stylua.toml", ".git"],
	},
	ServerSpec {
		name:         "nixd",
		binary:       "nixd",
		args:         &[],
		languages:    &["nix"],
		root_markers: &["flake.nix", "default.nix", "shell.nix", ".git"],
	},
	ServerSpec {
		name:         "nil",
		binary:       "nil",
		args:         &[],
		languages:    &["nix"],
		root_markers: &["flake.nix", "default.nix", "shell.nix", ".git"],
	},
	ServerSpec {
		name:         "bash-language-server",
		binary:       "bash-language-server",
		args:         &["start"],
		languages:    &["shellscript"],
		root_markers: &[".git"],
	},
	ServerSpec {
		name:         "vscode-html-language-server",
		binary:       "vscode-html-language-server",
		args:         &["--stdio"],
		languages:    &["html"],
		root_markers: &["package.json", ".git"],
	},
	ServerSpec {
		name:         "vscode-css-language-server",
		binary:       "vscode-css-language-server",
		args:         &["--stdio"],
		languages:    &["css", "scss", "less"],
		root_markers: &["package.json", ".git"],
	},
	ServerSpec {
		name:         "vscode-json-language-server",
		binary:       "vscode-json-language-server",
		args:         &["--stdio"],
		languages:    &["json", "jsonc"],
		root_markers: &["package.json", ".git"],
	},
	ServerSpec {
		name:         "yaml-language-server",
		binary:       "yaml-language-server",
		args:         &["--stdio"],
		languages:    &["yaml"],
		root_markers: &[".git"],
	},
	ServerSpec {
		name:         "taplo",
		binary:       "taplo",
		args:         &["lsp", "stdio"],
		languages:    &["toml"],
		root_markers: &["Cargo.toml", "pyproject.toml", ".taplo.toml", ".git"],
	},
	ServerSpec {
		name:         "marksman",
		binary:       "marksman",
		args:         &["server"],
		languages:    &["markdown"],
		root_markers: &[".marksman.toml", ".git"],
	},
];

/// Maps a file path to its standard LSP `languageId`.
#[must_use]
pub fn language_id_for_path(path: &Path) -> Option<&'static str> {
	let file_name = path
		.file_name()
		.and_then(|n| n.to_str())
		.unwrap_or_default();
	match file_name {
		"go.mod" => return Some("gomod"),
		"go.work" => return Some("gowork"),
		"Cargo.toml" | "pyproject.toml" => return Some("toml"),
		"Makefile" | "makefile" | "GNUmakefile" => return Some("makefile"),
		_ => {},
	}
	let ext = path.extension()?.to_str()?;
	const LANGUAGES: &[(&str, &[&str])] = &[
		("rust", &["rs"]),
		("typescript", &["ts", "mts", "cts"]),
		("typescriptreact", &["tsx"]),
		("javascript", &["js", "mjs", "cjs"]),
		("javascriptreact", &["jsx"]),
		("python", &["py", "pyi", "pyw"]),
		("go", &["go"]),
		("c", &["c", "h"]),
		("cpp", &["cc", "cpp", "cxx", "hh", "hpp", "hxx"]),
		("objc", &["m"]),
		("objcpp", &["mm"]),
		("zig", &["zig", "zon"]),
		("lua", &["lua"]),
		("luau", &["luau"]),
		("nix", &["nix"]),
		("shellscript", &["sh", "bash", "zsh"]),
		("html", &["html", "htm"]),
		("css", &["css"]),
		("scss", &["scss"]),
		("less", &["less"]),
		("json", &["json"]),
		("jsonc", &["jsonc"]),
		("yaml", &["yaml", "yml"]),
		("toml", &["toml"]),
		("markdown", &["md", "markdown", "mdx"]),
	];
	LANGUAGES.iter().find_map(|&(lang, extensions)| {
		extensions
			.iter()
			.any(|e| e.eq_ignore_ascii_case(ext))
			.then_some(lang)
	})
}

/// Walks upward from `file`'s parent directory to find the closest ancestor
/// containing any of `markers`. Falls back to `file`'s parent directory.
#[must_use]
pub fn find_workspace_root(file: &Path, markers: &[&str]) -> PathBuf {
	let start = if file.is_dir() {
		file
	} else {
		file.parent().unwrap_or(file)
	};
	for dir in start.ancestors() {
		if markers.iter().any(|marker| dir.join(marker).exists()) {
			return dir.to_path_buf();
		}
	}
	start.to_path_buf()
}

fn builtins(lang: &str) -> impl Iterator<Item = &'static ServerSpec> + '_ {
	BUILTIN_SERVERS
		.iter()
		.filter(move |s| s.languages.contains(&lang))
}

fn enabled(spec: &ServerSpec, config: &LspConfig) -> bool {
	!config.servers.get(spec.name).is_some_and(|o| o.disabled)
}

fn command(ov: Option<&ServerOverride>) -> Option<&str> {
	ov?.command.as_deref().filter(|cmd| !cmd.is_empty())
}

/// Which server the configuration selects, before checking the host's PATH.
#[derive(Clone, Copy, Debug)]
pub enum ServerPreference {
	/// Supported but disabled globally, by language, or for every candidate.
	Disabled,
	/// An explicit command, using the language's workspace markers.
	Custom(&'static [&'static str]),
	/// The first eligible builtin. Another may be installed on the host instead.
	Builtin(&'static ServerSpec),
}

/// The configured choice for `lang`, or `None` for an unsupported language.
/// No allocation, PATH lookup, or workspace discovery.
#[must_use]
pub fn preferred_server(lang: &str, config: &LspConfig) -> Option<ServerPreference> {
	let ov = config.servers.get(lang);
	let custom = command(ov).is_some();
	let mut specs = builtins(lang).peekable();
	if !custom && specs.peek().is_none() {
		return None;
	}
	if !config.enabled || ov.is_some_and(|o| o.disabled) {
		return Some(ServerPreference::Disabled);
	}
	let primary = specs.find(|s| enabled(s, config));
	Some(if custom {
		ServerPreference::Custom(primary.map_or(&[".git"][..], |s| s.root_markers))
	} else {
		primary.map_or(ServerPreference::Disabled, ServerPreference::Builtin)
	})
}

#[cfg(native)]
pub(crate) fn server_group(
	file: &Path,
	lang: &str,
	config: &LspConfig,
) -> Option<(String, PathBuf)> {
	let (name, markers) = match preferred_server(lang, config)? {
		ServerPreference::Disabled => return None,
		ServerPreference::Custom(markers) => (format!("custom:{lang}"), markers),
		ServerPreference::Builtin(spec) => (spec.name.to_owned(), spec.root_markers),
	};
	Some((name, find_workspace_root(file, markers)))
}

/// Chooses the first installed candidate on the host. A configured command is
/// authoritative; a typo must not silently launch another server. Never
/// search relative PATH entries (including the workspace via an empty entry).
#[cfg(native)]
pub(crate) fn resolve_server(
	lang: &str,
	workspace_root: &Path,
	config: &LspConfig,
	path: &std::ffi::OsStr,
) -> Result<ResolvedServer, String> {
	let path = std::env::join_paths(std::env::split_paths(path).filter(|dir| dir.is_absolute()))
		.map_err(|err| format!("Invalid host PATH: {err}"))?;
	let locate = |program: &str| {
		if (program.contains('/') || (cfg!(windows) && program.contains('\\')))
			&& !Path::new(program).is_absolute()
		{
			return Err(format!("Use an absolute host path for `{program}`."));
		}
		stencil_os::path::which(program, &path, None)
			.ok_or_else(|| format!("Executable `{program}` not found on the host."))
	};
	let ov = config.servers.get(lang);
	if let Some(program) = command(ov) {
		let binary = locate(program)?;
		return Ok(ResolvedServer {
			name: format!("custom:{lang}"),
			command: binary,
			path,
			args: ov.and_then(|o| o.args.clone()).unwrap_or_default(),
			workspace_root: workspace_root.to_owned(),
			initialization_options: ov.and_then(|o| o.initialization_options.clone()),
		});
	}

	for spec in builtins(lang).filter(|s| enabled(s, config)) {
		let server_ov = config.servers.get(spec.name);
		let binary = if let Some(program) = command(server_ov) {
			locate(program)?
		} else if let Some(binary) = stencil_os::path::which(spec.binary, &path, None) {
			binary
		} else {
			continue;
		};
		return Ok(ResolvedServer {
			name: spec.name.to_owned(),
			command: binary,
			path,
			args: server_ov
				.and_then(|o| o.args.clone())
				.or_else(|| ov.and_then(|o| o.args.clone()))
				.unwrap_or_else(|| spec.args.iter().map(|s| (*s).to_owned()).collect()),
			workspace_root: workspace_root.to_owned(),
			initialization_options: server_ov
				.and_then(|o| o.initialization_options.clone())
				.or_else(|| ov.and_then(|o| o.initialization_options.clone())),
		});
	}
	let programs: Vec<_> = builtins(lang)
		.filter(|s| enabled(s, config))
		.map(|s| s.binary)
		.collect();
	Err(format!(
		"No language server on the host PATH. Install {} or configure an absolute command.",
		programs.join(" or ")
	))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn detects_common_language_ids() {
		assert_eq!(language_id_for_path(Path::new("src/main.rs")), Some("rust"));
		assert_eq!(language_id_for_path(Path::new("app.tsx")), Some("typescriptreact"));
		assert_eq!(language_id_for_path(Path::new("script.py")), Some("python"));
		assert_eq!(language_id_for_path(Path::new("main.go")), Some("go"));
		assert_eq!(language_id_for_path(Path::new("Cargo.toml")), Some("toml"));
		assert_eq!(language_id_for_path(Path::new("README.md")), Some("markdown"));
		assert_eq!(language_id_for_path(Path::new("init.luau")), Some("luau"));
		assert_eq!(language_id_for_path(Path::new("flake.nix")), Some("nix"));
		assert_eq!(language_id_for_path(Path::new("unknown.xyz")), None);
	}

	#[test]
	fn workspace_root_finds_nearest_marker() {
		let dir = std::env::temp_dir().join(format!("stencil-lsp-root-{}", std::process::id()));
		let nested = dir.join("crates/foo/src");
		let _ = std::fs::create_dir_all(&nested);
		std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
		let file = nested.join("lib.rs");
		let root = find_workspace_root(&file, &["Cargo.toml", ".git"]);
		assert_eq!(root, dir);
		let nearer = nested.parent().unwrap();
		std::fs::create_dir(nearer.join(".git")).unwrap();
		assert_eq!(find_workspace_root(&file, &["Cargo.toml", ".git"]), nearer);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[cfg(native)]
	#[test]
	fn disabled_config_resolves_nothing() {
		let cfg = LspConfig::default();
		assert!(!cfg.enabled);
		assert!(server_group(Path::new("/tmp/main.rs"), "rust", &cfg).is_none());
	}

	#[cfg(native)]
	#[test]
	fn language_override_resolves_custom_command() {
		let mut cfg = LspConfig { enabled: true, ..LspConfig::default() };
		let exe = std::env::current_exe().unwrap();
		cfg.servers.insert("rust".to_owned(), ServerOverride {
			command: Some(exe.to_string_lossy().into_owned()),
			args: Some(vec!["--stdio".to_owned()]),
			..ServerOverride::default()
		});
		let resolved = resolve_server("rust", Path::new("/tmp"), &cfg, "".as_ref()).unwrap();
		assert_eq!(resolved.command, exe);
		assert_eq!(resolved.args, vec!["--stdio"]);
	}
}
