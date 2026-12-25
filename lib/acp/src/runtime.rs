//! The JavaScript runtime npm adapters install with and run on.
//!
//! Node (with npm) and Bun on `PATH` come first. A machine with neither (a
//! bare server) gets Tern's own copy of Bun, one executable that is both the
//! package manager and the runtime: the release pinned here, checked against
//! its SHA-256 before it is unpacked, in `agents/.bun/<version>/`.

use std::{
	ffi::OsStr,
	fs::{self, File},
	io,
	path::{Path, PathBuf},
	time::Duration,
};

use sha2::{Digest, Sha256};
use stencil_archive::{Limits, zip};
use stencil_os::path::which;

use crate::{
	Dirs,
	install::{InstallError, Progress},
	registry,
};

/// The Bun release Tern installs.
const VERSION: &str = "1.5.0";
/// The largest archive accepted.
const ARCHIVE_LIMIT: u64 = 128 << 20;
/// How long the download may take: some 40 MB, over a slow link.
const TIMEOUT: Duration = Duration::from_mins(15);
/// The executable's file name.
const EXE: &str = if cfg!(windows) { "bun.exe" } else { "bun" };

/// A build of Bun: its archive's name without `.zip` (the archive's one
/// directory is called the same) and that archive's SHA-256.
struct Build {
	name:   &'static str,
	sha256: &'static str,
}

/// The build for this machine; `None` where Bun has none. On x86-64 it is the
/// baseline one, as servers' virtual CPUs often lack AVX2.
fn build() -> Option<Build> {
	let (name, sha256) = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
		if musl() {
			(
				"bun-linux-x64-musl-baseline",
				"a68553da0160d45be95d8eca6d4a34320877edf6e5b81286d69080cd956bfa74",
			)
		} else {
			(
				"bun-linux-x64-baseline",
				"95e57eecbe15d4570b0353bad0e9eee33656c8a4e533aee867781adbe2da701d",
			)
		}
	} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
		if musl() {
			(
				"bun-linux-aarch64-musl",
				"b5f0ded586b0df8b01e6ed6747c7e34fe3deed2f3e2a5600c5c43172b2af2d43",
			)
		} else {
			("bun-linux-aarch64", "24f0230bcb70747cf48920197a22ba4e057d67636381a3a764b6a77f7062f159")
		}
	} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
		("bun-darwin-aarch64", "f194c2c97c18cf3b1e55b5be86bcc6f31d8fb614e196da266986df44027e6e67")
	} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
		(
			"bun-darwin-x64-baseline",
			"4a680c67c2534ead464546ef32f541a74de6559790ff9876e029e937d0dfc4ec",
		)
	} else if cfg!(all(windows, target_arch = "x86_64")) {
		(
			"bun-windows-x64-baseline",
			"b6f2774ac46a886adfc51882b1246fb2bc7ea54eda23de045877c09c65990238",
		)
	} else if cfg!(all(windows, target_arch = "aarch64")) {
		("bun-windows-aarch64", "57487677cf4310a3770b6eab8758611cb267a40b50df5f13eefd0bcdff2e42c5")
	} else {
		return None;
	};
	Some(Build { name, sha256 })
}

/// Whether this Linux runs on musl (Alpine) alone: its loader is there and
/// glibc's is not.
fn musl() -> bool {
	let arch = std::env::consts::ARCH;
	let glibc = if arch == "x86_64" {
		"/lib64/ld-linux-x86-64.so.2"
	} else {
		"/lib/ld-linux-aarch64.so.1"
	};
	Path::new(&format!("/lib/ld-musl-{arch}.so.1")).exists() && !Path::new(glibc).exists()
}

/// Whether Tern can bring its own runtime to this machine.
pub(crate) fn supported() -> bool {
	build().is_some()
}

/// Where Tern's own Bun goes.
fn own(dirs: &Dirs) -> PathBuf {
	dirs.agents.join(".bun").join(VERSION).join(EXE)
}

/// The program `runner` (`node`, `bun`) is: on `path`, else, for Bun, Tern's
/// own once it is installed.
pub(crate) fn find(runner: &str, dirs: &Dirs, path: &OsStr) -> Option<PathBuf> {
	which(runner, path, None).or_else(|| {
		let own = own(dirs);
		(runner == "bun" && own.is_file()).then_some(own)
	})
}

/// Bun: the one [`find`] gives, else Tern's own, downloaded now. `Ok(None)`
/// where Bun has no build. Concurrent downloads wait for each other.
pub(crate) fn ensure_bun(
	dirs: &Dirs,
	path: &OsStr,
	progress: &mut dyn FnMut(Progress),
) -> Result<Option<PathBuf>, InstallError> {
	if let Some(bun) = find("bun", dirs, path) {
		return Ok(Some(bun));
	}
	let Some(build) = build() else {
		return Ok(None);
	};
	let _span = tracing::info_span!("acp_runtime", build = build.name, version = VERSION).entered();
	let target = own(dirs);
	let dir = target.parent().expect("a versioned directory");
	fs::create_dir_all(dir)?;
	let lock = File::options()
		.create(true)
		.truncate(false)
		.write(true)
		.open(dir.join(".lock"))?;
	lock.lock()?;
	if target.is_file() {
		return Ok(Some(target));
	}
	progress(Progress::Step(stencil_i18n::tr!("install.runtime", version = VERSION)));
	let url =
		format!("https://github.com/oven-sh/bun/releases/download/bun-v{VERSION}/{}.zip", build.name);
	let agent = registry::http_agent_within("Tern", TIMEOUT);
	let archive = registry::get(&agent, &url, ARCHIVE_LIMIT).map_err(InstallError::Runtime)?;
	unpack(&archive, &build, &target)?;
	tracing::info!("runtime installed");
	Ok(Some(target))
}

/// Checks `archive` against `build` and writes its executable to `target`.
fn unpack(archive: &[u8], build: &Build, target: &Path) -> Result<(), InstallError> {
	let digest: String = Sha256::digest(archive)
		.iter()
		.map(|byte| format!("{byte:02x}"))
		.collect();
	if digest != build.sha256 {
		return Err(InstallError::Runtime(stencil_i18n::tr!(
			"error.runtime_checksum",
			name = build.name
		)));
	}
	let invalid = |error: String| io::Error::new(io::ErrorKind::InvalidData, error);
	let zip = zip::Archive::open_with_limits(archive, Limits::DEFAULT)
		.map_err(|error| invalid(error.to_string()))?;
	let name = format!("{}/{EXE}", build.name);
	let entry = zip
		.find(&name)
		.ok_or_else(|| invalid(format!("{name} is not in the archive")))?;
	let program = zip
		.read_with_limits(entry, Limits::DEFAULT)
		.map_err(|error| invalid(error.to_string()))?;
	// Executable before it has its name: whoever finds it can run it.
	let part = target.with_added_extension("part");
	fs::write(&part, &program)?;
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt as _;
		fs::set_permissions(&part, fs::Permissions::from_mode(0o755))?;
	}
	fs::rename(&part, target)?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn dirs(root: &Path) -> Dirs {
		Dirs { agents: root.join("agents"), cache: root.join("cache") }
	}

	#[test]
	fn an_archive_of_another_checksum_installs_nothing() {
		let root = tempfile::tempdir().unwrap();
		let target = root.path().join(EXE);
		let build = Build { name: "bun-test", sha256: "00" };
		assert!(matches!(unpack(b"tampered", &build, &target), Err(InstallError::Runtime(_))));
		assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
	}

	#[test]
	fn terns_own_bun_stands_in_only_for_bun() {
		let root = tempfile::tempdir().unwrap();
		let dirs = dirs(root.path());
		let empty = root.path().join("bin");
		assert_eq!(find("bun", &dirs, empty.as_os_str()), None);
		let own = own(&dirs);
		fs::create_dir_all(own.parent().unwrap()).unwrap();
		fs::write(&own, "").unwrap();
		assert_eq!(find("bun", &dirs, empty.as_os_str()), Some(own));
		assert_eq!(find("node", &dirs, empty.as_os_str()), None);
	}
}
