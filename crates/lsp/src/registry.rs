//! Built-in language server registry, language ID detection, workspace root
//! discovery, and binary resolution on `$PATH`.

use std::path::{Path, PathBuf};

use serde_json::Value;

#[cfg(native)]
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
	/// Resolved executable path or command string.
	pub command:                String,
	/// Command arguments.
	pub args:                   Vec<String>,
	/// LSP language ID for the file.
	pub language_id:            String,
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
	let ext = path
		.extension()
		.and_then(|e| e.to_str())?
		.to_ascii_lowercase();
	Some(match ext.as_str() {
		"rs" => "rust",
		"ts" | "mts" | "cts" => "typescript",
		"tsx" => "typescriptreact",
		"js" | "mjs" | "cjs" => "javascript",
		"jsx" => "javascriptreact",
		"py" | "pyi" | "pyw" => "python",
		"go" => "go",
		"c" | "h" => "c",
		"cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => "cpp",
		"m" => "objc",
		"mm" => "objcpp",
		"zig" | "zon" => "zig",
		"lua" => "lua",
		"luau" => "luau",
		"nix" => "nix",
		"sh" | "bash" | "zsh" => "shellscript",
		"html" | "htm" => "html",
		"css" => "css",
		"scss" => "scss",
		"less" => "less",
		"json" => "json",
		"jsonc" => "jsonc",
		"yaml" | "yml" => "yaml",
		"toml" => "toml",
		"md" | "markdown" | "mdx" => "markdown",
		_ => return None,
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
	for marker in markers {
		let mut cur = Some(start);
		while let Some(dir) = cur {
			if dir.join(marker).exists() {
				return dir.to_path_buf();
			}
			cur = dir.parent();
		}
	}
	start.to_path_buf()
}

/// Locates an executable `binary` on `$PATH` (or accepts an explicit path with
/// separators).
#[cfg(native)]
#[must_use]
pub fn find_binary(binary: &str) -> Option<PathBuf> {
	if binary.is_empty() {
		return None;
	}
	let candidate = Path::new(binary);
	if candidate.components().count() > 1 {
		return is_executable(candidate).then(|| candidate.to_path_buf());
	}
	let path_env = std::env::var_os("PATH")?;
	for dir in std::env::split_paths(&path_env) {
		let full = dir.join(binary);
		if is_executable(&full) {
			return Some(full);
		}
		#[cfg(windows)]
		for ext in ["exe", "cmd", "bat"] {
			let with_ext = dir.join(format!("{binary}.{ext}"));
			if is_executable(&with_ext) {
				return Some(with_ext);
			}
		}
	}
	None
}

#[cfg(native)]
fn is_executable(path: &Path) -> bool {
	let Ok(meta) = std::fs::metadata(path) else {
		return false;
	};
	if !meta.is_file() {
		return false;
	}
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt as _;
		meta.permissions().mode() & 0o111 != 0
	}
	#[cfg(not(unix))]
	{
		true
	}
}

/// Resolves the language server to launch for `file`, consulting `config`
/// overrides first and then installed built-in servers on `$PATH`.
#[cfg(native)]
#[must_use]
pub fn resolve_server(file: &Path, config: &LspConfig) -> Option<ResolvedServer> {
	if !config.enabled {
		return None;
	}
	let lang = language_id_for_path(file)?;
	let lang_override: Option<&ServerOverride> = config.servers.get(lang);
	if lang_override.is_some_and(|o| o.disabled) {
		return None;
	}

	// If the user explicitly set a command override by language ID, honor it
	// directly.
	if let Some(ov) = lang_override
		&& let Some(cmd) = ov.command.as_deref().filter(|c| !c.is_empty())
	{
		let markers = BUILTIN_SERVERS
			.iter()
			.find(|s| s.languages.contains(&lang))
			.map_or(&[".git"][..], |s| s.root_markers);
		let root = find_workspace_root(file, markers);
		return Some(ResolvedServer {
			name:                   format!("custom:{lang}"),
			command:                cmd.to_owned(),
			args:                   ov.args.clone().unwrap_or_default(),
			language_id:            lang.to_owned(),
			workspace_root:         root,
			initialization_options: ov.initialization_options.clone(),
		});
	}

	// Otherwise try built-in servers for this language in preference order.
	for spec in BUILTIN_SERVERS
		.iter()
		.filter(|s| s.languages.contains(&lang))
	{
		let server_ov = config.servers.get(spec.name);
		if server_ov.is_some_and(|o| o.disabled) {
			continue;
		}
		let custom_cmd = server_ov
			.and_then(|o| o.command.as_deref())
			.filter(|c| !c.is_empty());
		let command = if let Some(cmd) = custom_cmd {
			cmd.to_owned()
		} else if let Some(found) = find_binary(spec.binary) {
			found.to_string_lossy().into_owned()
		} else {
			continue;
		};
		let args = server_ov
			.and_then(|o| o.args.clone())
			.or_else(|| lang_override.and_then(|o| o.args.clone()))
			.unwrap_or_else(|| spec.args.iter().map(|s| (*s).to_owned()).collect());
		let init_opts = server_ov
			.and_then(|o| o.initialization_options.clone())
			.or_else(|| lang_override.and_then(|o| o.initialization_options.clone()));
		let root = find_workspace_root(file, spec.root_markers);
		return Some(ResolvedServer {
			name: spec.name.to_owned(),
			command,
			args,
			language_id: lang.to_owned(),
			workspace_root: root,
			initialization_options: init_opts,
		});
	}
	None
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
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[cfg(native)]
	#[test]
	fn disabled_config_resolves_nothing() {
		let cfg = LspConfig::default();
		assert!(!cfg.enabled);
		assert!(resolve_server(Path::new("/tmp/main.rs"), &cfg).is_none());
	}

	#[cfg(native)]
	#[test]
	fn language_override_resolves_custom_command() {
		let mut cfg = LspConfig { enabled: true, ..LspConfig::default() };
		cfg.servers.insert("rust".to_owned(), ServerOverride {
			command: Some("/custom/my-lsp".to_owned()),
			args: Some(vec!["--stdio".to_owned()]),
			..ServerOverride::default()
		});
		let resolved = resolve_server(Path::new("/tmp/main.rs"), &cfg).unwrap();
		assert_eq!(resolved.command, "/custom/my-lsp");
		assert_eq!(resolved.args, vec!["--stdio"]);
		assert_eq!(resolved.language_id, "rust");
	}
}
