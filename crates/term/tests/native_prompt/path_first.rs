//! `TERN_PATH_PREPEND`: whatever `PATH` a shell's startup files build, the
//! directories the terminal names are first on it, each once, when the user
//! gets the prompt, and the variable never reaches a program the shell runs.

use std::{
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use stencil_term::{Config, PATH_PREPEND_ENV, Prompt, ShellIntegration, SpawnOptions, Terminal};

use crate::support::{Home, PATIENCE, run, screen_text, wait_until, which};

/// A shell to try: its program, arguments, the startup file (below its home)
/// and the line there that rebuilds `PATH` with `first` last.
struct Shell {
	program: PathBuf,
	args:    &'static [&'static str],
	file:    &'static str,
	line:    fn(&str) -> String,
}

/// The shells installed here.
fn shells() -> Vec<Shell> {
	let mut shells = Vec::new();
	if Path::new("/bin/zsh").exists() {
		shells.push(Shell {
			program: PathBuf::from("/bin/zsh"),
			args:    &["-i"],
			file:    ".zshrc",
			line:    |first| format!("export PATH=\"/usr/bin:/bin:{first}\"\n"),
		});
	}
	if let Some(program) = which("bash") {
		shells.push(Shell {
			program,
			args: &[],
			file: ".bashrc",
			line: |first| format!("export PATH=\"/usr/bin:/bin:{first}\"\n"),
		});
	}
	if let Some(program) = which("fish") {
		shells.push(Shell {
			program,
			args: &["-i"],
			file: ".config/fish/config.fish",
			line: |first| format!("set -gx PATH /usr/bin /bin '{first}'\n"),
		});
	}
	if let Some(program) = which("pwsh") {
		shells.push(Shell {
			program,
			args: &["-NoLogo"],
			file: ".config/powershell/Microsoft.PowerShell_profile.ps1",
			line: |first| format!("$env:PATH = '/usr/bin:/bin:{first}'\n"),
		});
	}
	shells
}

#[test]
fn the_prepended_directories_are_first_once_the_startup_files_have_run() {
	for shell in shells() {
		let name = shell.program.to_string_lossy().replace('/', "_");
		let home = Home::new(&format!("path-first-{name}"));
		// A space on the way: every shell has to keep the entry whole.
		let first = home.dir.join("omp bin").to_string_lossy().into_owned();
		home.write(shell.file, &(shell.line)(&first));
		let mut base = home.env();
		base.retain(|(key, _)| key != "PATH");
		base.push(("PATH".to_owned(), format!("{first}:/usr/bin:/bin")));
		base.push(("ZDOTDIR".to_owned(), home.dir.to_string_lossy().into_owned()));
		base.push(("BASH_SILENCE_DEPRECATION_WARNING".to_owned(), "1".to_owned()));
		let env = [(PATH_PREPEND_ENV.to_owned(), first.clone())];
		let program = shell.program.to_string_lossy();
		let mut term = Terminal::spawn_with(
			SpawnOptions {
				program:           &program,
				args:              shell.args,
				cwd:               &home.dir,
				cols:              240,
				rows:              24,
				config:            Config::default(),
				shell_integration: ShellIntegration::Enabled,
				base_env:          Some(&base),
				env:               &env,
			},
			|| {},
		)
		.expect("spawn shell");
		let prompted = wait_until(&mut term, PATIENCE, |term| {
			(0..term.screen().rows()).any(|row| term.screen().prompt_mark(row) == Prompt::Start)
		});
		assert!(prompted, "{program}: {}", screen_text(&term));
		// PowerShell marks its prompt before PSReadLine reads: a line typed
		// in between loses its Enter. Type once the screen rests.
		let mut last = (screen_text(&term), Instant::now());
		wait_until(&mut term, PATIENCE, |term| {
			let text = screen_text(term);
			if text != last.0 {
				last = (text, Instant::now());
			}
			last.1.elapsed() >= Duration::from_millis(750)
		});
		// What a program the shell runs sees; `END` only once it ran (the
		// typed line never spells it).
		run(
			&mut term,
			"/usr/bin/env | /usr/bin/grep -e ^PATH= -e ^TERN_PATH; /usr/bin/printf 'E%sD\\n' N",
		);
		let done = wait_until(&mut term, PATIENCE, |term| {
			screen_text(term)
				.lines()
				.any(|line| line.trim_end() == "END")
		});
		let text = screen_text(&term);
		assert!(done, "{program}: {text}");
		let path = format!("PATH={first}:/usr/bin:/bin");
		assert!(text.lines().any(|line| line.trim_end() == path), "{program}: {text}");
		assert!(!text.contains(&format!("{PATH_PREPEND_ENV}=")), "{program}: {text}");
	}
}
