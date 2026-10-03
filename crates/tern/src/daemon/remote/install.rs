//! `tern remote install [--prefix DIR]`: sets a machine up for the system
//! service — the launchd daemon (macOS) or systemd unit (Linux) running
//! `tern remote serve` as root, `/etc/pam.d/tern`, a deny-all
//! `/etc/tern/access.toml` and the host key — and prints how to start it
//! and the fingerprint clients will be asked to trust, with the iroh
//! endpoint id clients can reach it by from anywhere.
//!
//! Existing files are left alone (a policy is never overwritten). With
//! `--prefix` everything goes under that directory instead of `/`, to
//! stage a package or look before installing; which PAM profile it gets
//! still follows this host's PAM stacks (in `/etc/pam.d`), not the prefix's.

use std::{
	io,
	path::{Path, PathBuf},
	process::ExitCode,
};

use super::tls::HostKey;

/// The systemd unit.
const UNIT: &str = include_str!("../../../dist/tern-remote.service");
/// The launchd daemon.
const PLIST: &str = include_str!("../../../dist/so.stencil.tern.remote.plist");
/// `/etc/pam.d/tern` for macOS.
const PAM_MACOS: &str = include_str!("../../../dist/pam.d/tern-macos");
/// `/etc/pam.d/tern` for Debian-style Linux (`common-*` stacks).
const PAM_DEBIAN: &str = include_str!("../../../dist/pam.d/tern-debian");
/// `/etc/pam.d/tern` for Red Hat-style Linux (`password-auth`).
const PAM_REDHAT: &str = include_str!("../../../dist/pam.d/tern-redhat");
/// The deny-all policy with commented examples.
const ACCESS: &str = include_str!("../../../dist/access.toml");
/// The systemd unit's name (`tern remote update` restarts it).
pub(super) const SYSTEMD_UNIT: &str = "tern-remote.service";
/// The launchd daemon's label (`tern remote update` restarts it).
pub(super) const LAUNCHD_LABEL: &str = "so.stencil.tern.remote";

/// One file to install.
struct File {
	/// Where, below the prefix.
	path: &'static str,
	/// What.
	text: String,
	/// Its mode.
	mode: u32,
}

/// The files for this system, with `exe` as the service's program; `host`
/// is the root of the system whose PAM stacks the profile uses (`/`).
fn files(exe: &Path, host: &Path) -> Vec<File> {
	let exe = exe.to_string_lossy();
	let mut out =
		vec![File { path: "etc/tern/access.toml", text: String::from(ACCESS), mode: 0o644 }];
	if cfg!(target_os = "macos") {
		out.push(File { path: "etc/pam.d/tern", text: String::from(PAM_MACOS), mode: 0o644 });
		out.push(File {
			path: "Library/LaunchDaemons/so.stencil.tern.remote.plist",
			text: PLIST.replace("@TERN@", &exe),
			mode: 0o644,
		});
	} else {
		out.push(File { path: "etc/pam.d/tern", text: String::from(linux_pam(host)), mode: 0o644 });
		out.push(File {
			path: "etc/systemd/system/tern-remote.service",
			text: UNIT.replace("@TERN@", &exe),
			mode: 0o644,
		});
	}
	out
}

/// The Linux PAM profile for the system rooted at `host`: Debian's
/// `common-*` stacks where it has them, else Red Hat's `password-auth`.
fn linux_pam(host: &Path) -> &'static str {
	if host.join("etc/pam.d/common-account").exists() {
		PAM_DEBIAN
	} else {
		PAM_REDHAT
	}
}

/// Writes `file` under `prefix` unless it exists; whether it wrote it.
fn install(prefix: &Path, file: &File) -> io::Result<bool> {
	use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
	let path = prefix.join(file.path);
	if let Some(dir) = path.parent() {
		std::fs::create_dir_all(dir)?;
	}
	match std::fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.mode(file.mode)
		.open(&path)
	{
		Ok(mut out) => out.write_all(file.text.as_bytes()).map(|()| true),
		Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
		Err(error) => Err(error),
	}
}

/// `tern remote install [--prefix DIR]`.
pub(super) fn main(args: &[String]) -> ExitCode {
	let _span = tracing::debug_span!("remote_install").entered();
	let prefix = match args {
		[] => PathBuf::from("/"),
		[flag, dir] if flag == "--prefix" => PathBuf::from(dir),
		_ => {
			eprintln!("usage: tern remote install [--prefix DIR]");
			return ExitCode::from(2);
		},
	};
	let exe = match std::env::current_exe().and_then(|e| e.canonicalize()) {
		Ok(exe) => exe,
		Err(error) => {
			eprintln!("tern remote install: {error}");
			return ExitCode::FAILURE;
		},
	};
	for file in files(&exe, Path::new("/")) {
		match install(&prefix, &file) {
			Ok(true) => println!("wrote {}", prefix.join(file.path).display()),
			Ok(false) => println!("kept  {}", prefix.join(file.path).display()),
			Err(error) => {
				eprintln!("tern remote install: {}: {error}", prefix.join(file.path).display());
				return ExitCode::FAILURE;
			},
		}
	}
	let keys = prefix.join("etc/tern");
	match HostKey::load_or_create(&keys) {
		Ok(host) => {
			println!("host key {} ({})", host.fingerprint(), keys.join("host_key").display());
			println!(
				"endpoint id {} (connect to [user@]<endpoint id> over iroh)",
				host.secret_key().public()
			);
		},
		Err(error) => {
			eprintln!("tern remote install: host key: {error}");
			return ExitCode::FAILURE;
		},
	}
	println!(
		"\nNext: allow identities in {}, then start the service:",
		prefix.join("etc/tern/access.toml").display()
	);
	if cfg!(target_os = "macos") {
		println!("  sudo launchctl bootstrap system /Library/LaunchDaemons/{LAUNCHD_LABEL}.plist");
	} else {
		println!("  sudo systemctl daemon-reload && sudo systemctl enable --now {SYSTEMD_UNIT}");
	}
	println!("Later, `sudo tern remote update` brings it to the newest build.");
	ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn install_writes_each_file_once_and_keeps_existing_ones() {
		let dir = tempfile::tempdir().expect("tmp");
		let exe = Path::new("/usr/local/bin/tern");
		let files = files(exe, Path::new("/"));
		let service = files
			.iter()
			.find(|f| f.path.contains("LaunchDaemons") || f.path.contains("systemd"))
			.expect("a service");
		assert!(service.text.contains("/usr/local/bin/tern") && !service.text.contains("@TERN@"));
		std::fs::create_dir_all(dir.path().join("etc/tern")).expect("mkdir");
		std::fs::write(dir.path().join("etc/tern/access.toml"), "# mine\n").expect("policy");
		for file in &files {
			let wrote = install(dir.path(), file).expect("installs");
			assert_eq!(wrote, file.path != "etc/tern/access.toml", "{}", file.path);
		}
		assert_eq!(
			std::fs::read_to_string(dir.path().join("etc/tern/access.toml")).expect("read"),
			"# mine\n",
			"a policy is never overwritten"
		);
		assert!(
			files
				.iter()
				.all(|f| !install(dir.path(), f).expect("again")),
			"a second run changes nothing"
		);
		// The shipped policy allows nobody.
		let policy = super::super::policy::Policy::parse(ACCESS).expect("parses");
		assert_eq!(policy, super::super::policy::Policy::default());
	}

	#[test]
	fn the_pam_profile_follows_the_host_not_the_staging_prefix() {
		let debian = tempfile::tempdir().expect("tmp");
		std::fs::create_dir_all(debian.path().join("etc/pam.d")).expect("mkdir");
		std::fs::write(debian.path().join("etc/pam.d/common-account"), "").expect("stack");
		assert_eq!(linux_pam(debian.path()), PAM_DEBIAN);
		let redhat = tempfile::tempdir().expect("tmp");
		assert_eq!(linux_pam(redhat.path()), PAM_REDHAT);
		// Staging into an empty prefix on a Debian host still stages the
		// Debian profile.
		if !cfg!(target_os = "macos") {
			let staged = files(Path::new("/usr/bin/tern"), debian.path());
			let pam = staged
				.iter()
				.find(|f| f.path == "etc/pam.d/tern")
				.expect("a PAM profile");
			assert_eq!(pam.text, PAM_DEBIAN);
		}
		// Every profile carries the credential stack pam_setcred needs and
		// the account checks.
		for profile in [PAM_DEBIAN, PAM_REDHAT, PAM_MACOS] {
			let has = |kind: &str| {
				profile.lines().any(|l| {
					l.split_whitespace().next() == Some(kind)
						|| l.starts_with(&format!("@include common-{kind}"))
				})
			};
			assert!(has("auth") && has("account") && has("session"), "{profile}");
		}
	}
}
