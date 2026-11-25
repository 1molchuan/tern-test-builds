# /// script
# requires-python = ">=3.10"
# dependencies = ["e2b>=2.20.3,<3"]
# ///
"""Build the `stencil-ci` vmon template: the sandbox Tern's Linux CI jobs boot.

Workflows select it with `runs-on: vmon-large/from=stencil-ci` (see the CI
section of apps/build/README.md). It derives from vmon's public `ci` runner
template (Ubuntu 24.04, systemd, Docker, `user` with passwordless sudo,
GitHub actions/runner at /home/user/actions-runner, rustup with stable, uv,
bun, node, go, clang/lld, cmake; `VMON_CI=1` in the runner's `.env`) and bakes
in what .github/workflows/tern.yml's jobs would otherwise fetch every run:

- apt: the cross toolchains' packages (clang/lld/llvm and the 20 series for
  the Windows legs, cmake, zlib/bzip2 headers, hfsprogs, zip/unzip) and
  OpenJDK 17 for the Android SDK's tools (`JAVA_HOME` in the runner's `.env`),
  and mold, which ci.yml's `linux` job links with;
- wasm-pack and binaryen at the pins of tern.yml's `web` job;
- the macOS SDK package-tern.sh pins, unpacked in /opt/macos-sdk
  (`TERN_MACOS_SDK` in the runner's `.env`);
- cargo-xwin's MSVC CRT + Windows SDK sysroot (~/.cache/cargo-xwin), fetched
  by the cargo-xwin release package-tern.sh pins, before the source layer so
  vmon's step cache keeps it until that pin moves;
- the Docker images the scripts run: almalinux:8 (glibc legs), alpine:3.22
  (musl sysroots), amake/innosetup (package-tern-setup.sh's pin);
- a git checkout of the pinned commit at actions/checkout's path
  (/home/user/actions-runner/_work/monorepo/monorepo, `origin` = the GitHub
  URL; the workflows check out with `clean: false`, so the job fetches into it
  and rewrites only the files its commit changed), with
  - the build's LFS files (assets/**, crates/**) in place,
  - the rust-toolchain.toml toolchain plus every vmon-built Tern target,
  - target/cross holding package-tern.sh's pinned tools (cargo-xwin,
    rcodesign) and the Android SDK, NDK included, as it installs them,
  - the Cargo registry warmed, and a pre-built `target/`: the `web` job's
    wasm, the windows-x86_64 package (`ci` profile; its host build scripts
    and proc macros serve every cross target), `cargo check --workspace` and
    the tern-sdk tests.

The repository is private, so nothing is cloned in the build: the script packs
the pinned commit's objects from the local clone (`git pack-objects`, plus its
LFS objects for the build) and uploads them; the sandbox rebuilds the very
commit as a shallow clone, so a job's fetch only transfers what is newer.

Rebuild after bumping rust-toolchain.toml, Cargo.lock or a pin in tern.yml,
package-tern.sh or package-tern-setup.sh, or when the pre-built `target/` has
drifted far from main (it only goes stale: jobs rebuild the difference, slower
but correct). Build from a commit that is on GitHub (main), from a clone that
has its LFS objects:

    E2B_API_URL=<vmon API URL> E2B_API_KEY=<`github-ci` team API key> \\
        uv run tools/ci/vmon/stencil_ci_template.py [--ref main|<sha>] [--skip-cache]

The build runs at 8 vCPU / 16384 MB, the `vmon-large` size, so
`vmon-large/from=stencil-ci` jobs fork its snapshot. It is tagged `default`
and `stencil-<sha12>`; roll back with `vmon-large/from=stencil-ci:stencil-<sha12>`
or by pointing `default` at an older build (`POST /templates/tags`).
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO_URL = "https://github.com/stencil-hq/monorepo"
NAME = "stencil-ci"
CPU_COUNT = 8
MEMORY_MB = 16384
ROOT = Path(__file__).resolve().parents[3]

# actions/checkout's workspace for this repository; Cargo fingerprints are
# path-sensitive, so the pre-built target/ only helps here.
WORKSPACE = "/home/user/actions-runner/_work/monorepo/monorepo"
MACOS_SDK_DIR = "/opt/macos-sdk"
JAVA_HOME = "/usr/lib/jvm/java-17-openjdk-amd64"
# The LFS files tern.yml's build jobs pull.
LFS_INCLUDE = "assets/**,crates/**"

# Every Tern target the vmon jobs build (tern.yml's matrix minus linux-arm64,
# and the glibc linux-x86_64, which installs its toolchain in its container).
RUST_TARGETS = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "aarch64-linux-android",
    "wasm32-unknown-unknown",
]

APT_PACKAGES = [
    "clang",
    "lld",
    "llvm",
    "zip",
    "unzip",
    "cmake",
    "zlib1g-dev",
    "libbz2-dev",
    "hfsprogs",
    "clang-20",
    "lld-20",
    "llvm-20",
    "openjdk-17-jdk-headless",
    "mold",
]

# Retries a flaky download (the Microsoft CDN cuts bodies short now and then).
RETRY = 'retry() { for i in 1 2 3 4; do "$@" && return 0; sleep $((i * 15)); done; return 1; }'

# As tern.yml's build job and package-tern.sh run cargo.
ENV = (
    "export RUSTUP_HOME=/home/user/.rustup CARGO_HOME=/home/user/.cargo "
    "PATH=/home/user/.cargo/bin:$PATH CI=true"
)


def git(*args: str, binary: bool = False):
    out = subprocess.run(["git", "-C", str(ROOT), *args], check=True, capture_output=True).stdout
    return out if binary else out.decode()


def pin(pattern: str, text: str, what: str) -> re.Match:
    found = re.search(pattern, text, re.S)
    if not found:
        sys.exit(f"stencil_ci_template.py: {what} not found in the pinned commit")
    return found


class Pins:
    """The download pins of the pinned commit's scripts and workflow."""

    def __init__(self, sha: str):
        package = git("show", f"{sha}:tools/build/package-tern.sh")
        setup = git("show", f"{sha}:tools/build/package-tern-setup.sh")
        workflow = git("show", f"{sha}:.github/workflows/tern.yml")
        found = pin(
            r'sdk_version=(\S+)\n.*?fetch "(https://[^"]*macosx-sdks[^"]*)" \\\n\s*"[^"]*" ([0-9a-f]{64})',
            package,
            "the macOS SDK pin",
        )
        self.macos_sdk = found[1]
        self.macos_sdk_url = found[2].replace("$sdk_version", found[1])
        self.macos_sdk_sha = found[3]
        # tool NAME URL SHA_X86_64 SHA_AARCH64 [STRIP]
        self.tools = re.findall(
            r"\$\(tool (\S+) \\\n\s*(\S+) \\\n\s*([0-9a-f]{64}) \\\n\s*[0-9a-f]{64}(?: (\d+))?\)",
            package,
        )
        names = {name.split("-")[0] for name, *_ in self.tools}
        if not {"cargo", "rcodesign"} <= names:
            sys.exit(f"stencil_ci_template.py: package-tern.sh's tool pins changed shape: {names}")
        self.xwin = next(t for t in self.tools if t[0].startswith("cargo-xwin-"))
        self.ndk = pin(r"\bndk=(\S+)", package, "the NDK pin")[1]
        packages = pin(r"sdk_packages=\((.*?)\)\n", package, "the Android SDK packages")[1]
        self.sdk_packages = [p.replace("$ndk", self.ndk) for p in re.findall(r"""['"]([^'"]+)['"]""", packages)]
        found = pin(
            r"Linux-x86_64\)\n\s*cmdline=(\S+)\n\s*sum=([0-9a-f]{64})", package, "the Android command-line tools pin"
        )
        self.cmdline, self.cmdline_sha = found[1], found[2]
        self.innosetup = pin(r"(amake/innosetup:\S+@sha256:[0-9a-f]{64})", setup, "the Inno Setup image pin")[1]
        found = pin(
            r"version=(v[\d.]+)\n.*?archive=wasm-pack-\$version-x86_64-unknown-linux-musl\n.*?echo \"([0-9a-f]{64})",
            workflow,
            "the wasm-pack pin",
        )
        self.wasm_pack, self.wasm_pack_sha = found[1], found[2]
        found = pin(r"version=(version_\d+)\n.*?echo \"([0-9a-f]{64})  \$RUNNER_TEMP/binaryen", workflow, "the binaryen pin")
        self.binaryen, self.binaryen_sha = found[1], found[2]
        self.wasm_pack_cmd = pin(r"run: (wasm-pack build [^\n]+)", workflow, "the web build command")[1]


def install_tools(p: Pins) -> str:
    """Root: wasm-pack, binaryen and the macOS SDK."""
    wasm_pack = f"wasm-pack-{p.wasm_pack}-x86_64-unknown-linux-musl"
    return f"""set -eux
{RETRY}
tmp="$(mktemp -d)"
retry curl -fsSL -o "$tmp/wasm-pack.tar.gz" "https://github.com/rustwasm/wasm-pack/releases/download/{p.wasm_pack}/{wasm_pack}.tar.gz"
echo "{p.wasm_pack_sha}  $tmp/wasm-pack.tar.gz" | sha256sum -c -
tar -xzf "$tmp/wasm-pack.tar.gz" -C /opt
ln -sf /opt/{wasm_pack}/wasm-pack /usr/local/bin/wasm-pack
retry curl -fsSL -o "$tmp/binaryen.tar.gz" "https://github.com/WebAssembly/binaryen/releases/download/{p.binaryen}/binaryen-{p.binaryen}-x86_64-linux.tar.gz"
echo "{p.binaryen_sha}  $tmp/binaryen.tar.gz" | sha256sum -c -
tar -xzf "$tmp/binaryen.tar.gz" -C /opt
for bin in /opt/binaryen-{p.binaryen}/bin/*; do ln -sf "$bin" /usr/local/bin/; done
retry curl -fsSL -o "$tmp/sdk.tar.xz" "{p.macos_sdk_url}"
echo "{p.macos_sdk_sha}  $tmp/sdk.tar.xz" | sha256sum -c -
mkdir -p {MACOS_SDK_DIR}
tar -xJf "$tmp/sdk.tar.xz" -C {MACOS_SDK_DIR}
test -d {MACOS_SDK_DIR}/MacOSX{p.macos_sdk}.sdk
rm -rf "$tmp"
wasm-pack --version
wasm-opt --version
"""


def pull_images(p: Pins) -> str:
    return f"""set -eux
{RETRY}
# Build steps run without an init system: an engine of the step's own, its
# stale pid and socket files (from the `ci` build's snapshot) cleared first.
rm -f /run/docker.pid /run/docker.sock /run/containerd/containerd.sock
dockerd >/tmp/dockerd.log 2>&1 &
engine=$!
for i in $(seq 60); do docker info >/dev/null 2>&1 && break; sleep 1; done
docker info >/dev/null
retry docker pull almalinux:8
retry docker pull alpine:3.22
retry docker pull --platform linux/amd64 {p.innosetup}
docker image ls
kill "$engine"
wait "$engine" || true
"""


def xwin_download(p: Pins) -> str:
    """User: cargo-xwin's sysroot (MSVC CRT + Windows SDK for x86_64 and
    aarch64, ~/.cache/cargo-xwin), splatted by the pinned cargo-xwin itself so
    `cargo xwin build` finds it complete. Only the pin is in the command, so
    vmon's step cache keeps this layer until package-tern.sh moves it."""
    name, url, sha, strip = p.xwin
    return f"""set -eux
{RETRY}
export PATH=/home/user/.cargo/bin:$PATH
tmp="$(mktemp -d)"
retry curl -fsSL -o "$tmp/cargo-xwin.tar.gz" "{url.replace("ARCH", "x86_64")}"
echo "{sha}  $tmp/cargo-xwin.tar.gz" | sha256sum -c -
tar -xzf "$tmp/cargo-xwin.tar.gz" -C "$tmp" --strip-components={strip or 0}
cd "$tmp"
cargo new -q --vcs none probe
cd probe
for target in x86_64-pc-windows-msvc aarch64-pc-windows-msvc; do
    retry "$tmp/cargo-xwin" xwin env --target "$target" >/dev/null
done
cd /
rm -rf "$tmp"
du -sh "$HOME/.cache/cargo-xwin"
"""


def unpack(sha: str) -> str:
    """User: the pinned commit as a shallow clone, its build's LFS files in
    place and the index refreshed, so actions/checkout leaves unchanged files
    (and their mtimes) alone. `.git/shallow` names the commit itself, as
    `clone --depth=1` does: naming its parents instead makes git look for
    their objects, and actions/checkout's fetch and `checkout -B` over a moved
    branch fail with "Could not read <parent>"."""
    return f"""set -eux
rm -rf {WORKSPACE}
mkdir -p {WORKSPACE}
cd {WORKSPACE}
git init -q
git remote add origin {REPO_URL}
git index-pack --stdin < /tmp/stencil-src/src.pack
echo {sha} > .git/shallow
git update-ref refs/remotes/origin/main {sha}
# As actions/checkout without `lfs: true`; the build's LFS files come from
# the uploaded objects below (`ci` has git-lfs's filters configured).
GIT_LFS_SKIP_SMUDGE=1 git checkout -q --detach {sha}
test "$(git rev-parse HEAD)" = {sha}
mkdir -p .git/lfs/objects
tar -xf /tmp/stencil-src/lfs.tar -C .git/lfs/objects
git lfs checkout assets crates
# Racily clean entries (index written the second the files were) and the
# fork's new inodes and ctimes would make actions/checkout's
# `checkout --force` rewrite files, bumping the mtimes the pre-built
# target/ depends on.
git config core.checkStat minimal
git config core.trustctime false
sleep 1
git update-index -q --refresh
git diff-files --quiet
test -z "$(git status --porcelain --untracked-files=no)"
sudo rm -rf /tmp/stencil-src
"""


def install_rust() -> str:
    targets = " ".join(RUST_TARGETS)
    return f"""set -eux
{ENV}
cd {WORKSPACE}
rustup toolchain install
channel="$(sed -n 's/^channel *= *"\\(.*\\)"/\\1/p' rust-toolchain.toml)"
rustup target add --toolchain "$channel" {targets}
rustup show active-toolchain
cargo fetch --locked
"""


def cross_tools(p: Pins) -> str:
    """User: target/cross as package-tern.sh's `tool` and Android branch leave
    it (same directories, same `.installed` marker)."""
    lines = []
    for name, url, sha, strip in p.tools:
        lines.append(
            f"""retry curl -fsSL -o "$tmp/{name}.tar.gz" "{url.replace("ARCH", "x86_64")}"
echo "{sha}  $tmp/{name}.tar.gz" | sha256sum -c -
rm -rf target/cross/{name} && mkdir -p target/cross/{name}
tar -xzf "$tmp/{name}.tar.gz" -C target/cross/{name} --strip-components={strip or 0}"""
        )
    tools = "\n".join(lines)
    packages = " ".join(f"'{pkg}'" for pkg in p.sdk_packages)
    return f"""set -eux
{RETRY}
cd {WORKSPACE}
tmp="$(mktemp -d)"
mkdir -p target/cross
{tools}
sdk=$PWD/target/cross/android-sdk
retry curl -fsSL -o "$tmp/cmdline-tools.zip" "https://dl.google.com/android/repository/{p.cmdline}"
echo "{p.cmdline_sha}  $tmp/cmdline-tools.zip" | sha256sum -c -
unzip -q "$tmp/cmdline-tools.zip" -d "$tmp"
rm -rf "$sdk/cmdline-tools" && mkdir -p "$sdk/cmdline-tools"
mv "$tmp/cmdline-tools" "$sdk/cmdline-tools/latest"
export JAVA_HOME={JAVA_HOME}
retry "$sdk/cmdline-tools/latest/bin/sdkmanager" --sdk_root="$sdk" --install {packages} </dev/null
echo {packages} > "$sdk/.installed"
test -d "$sdk/ndk/{p.ndk}"
rm -rf "$tmp"
du -sh target/cross/*
"""


def prebuild(p: Pins, sha: str) -> str:
    """User: what the jobs build, as they build it: the `web` job's wasm, the
    `build` job's windows-x86_64 package (package-tern.sh with the web client,
    as CI runs it), plus `cargo check --workspace` and the tern-sdk tests."""
    return f"""set -eux
{ENV}
cd {WORKSPACE}
export GITHUB_SHA={sha}
start=$SECONDS
{p.wasm_pack_cmd}
echo "web: $((SECONDS - start))s"; start=$SECONDS
export TERN_WEB_PKG={WORKSPACE}/target/tern-web/pkg
# LLVM 20 first, as tern.yml's Windows legs put it.
PATH=/usr/lib/llvm-20/bin:$PATH tools/build/package-tern.sh windows-x86_64 0.0.0-template /tmp/stencil-dist
rm -rf /tmp/stencil-dist
unset TERN_WEB_PKG
echo "windows-x86_64: $((SECONDS - start))s"; start=$SECONDS
cargo check --workspace --locked
echo "check: $((SECONDS - start))s"; start=$SECONDS
cargo test -p tern-sdk --locked --no-run
echo "tern-sdk tests: $((SECONDS - start))s"
test -z "$(git status --porcelain --untracked-files=no)"
du -sh target target/* "$CARGO_HOME/registry" "$RUSTUP_HOME" "$HOME/.cache/cargo-xwin" 2>/dev/null || true
df -h /
"""


def runner_env(p: Pins) -> str:
    return f"""set -eux
env=/home/user/actions-runner/.env
sed -i -e '$a\\' "$env"
printf '%s\\n' TERN_MACOS_SDK={MACOS_SDK_DIR}/MacOSX{p.macos_sdk}.sdk JAVA_HOME={JAVA_HOME} >> "$env"
"""


def pack(sha: str, ctx: Path) -> None:
    """The commit's objects (one pack) and the build's LFS objects (a tar of
    .git/lfs/objects' layout) in the build's file context."""
    objects = git("rev-list", "--objects", "--no-walk", sha, binary=True)
    with open(ctx / "src.pack", "wb") as out:
        subprocess.run(
            ["git", "-C", str(ROOT), "pack-objects", "-q", "--stdout"], input=objects, stdout=out, check=True
        )
    media = Path(git("lfs", "env").split("LocalMediaDir=")[1].splitlines()[0])
    oids = sorted({line.split()[0] for line in git("lfs", "ls-files", "-l", "-I", LFS_INCLUDE, sha).splitlines()})
    paths = [f"{o[:2]}/{o[2:4]}/{o}" for o in oids]
    missing = [p for p in paths if not (media / p).is_file()]
    if missing:
        sys.exit(f"stencil_ci_template.py: {len(missing)} LFS objects missing locally; run `git lfs fetch -I '{LFS_INCLUDE}'`")
    subprocess.run(["tar", "-cf", str(ctx / "lfs.tar"), "-C", str(media), *paths], check=True)
    for name in ("src.pack", "lfs.tar"):
        print(f"{name}: {(ctx / name).stat().st_size / 2**20:.0f} MiB", flush=True)


def make_template(sha: str, ctx: Path):
    from e2b import Template

    p = Pins(sha)
    return (
        Template(file_context_path=str(ctx))
        .from_template("ci")
        .apt_install(APT_PACKAGES)
        .run_cmd(install_tools(p), user="root")
        .run_cmd(pull_images(p), user="root")
        .run_cmd(xwin_download(p), user="user")
        .copy(["src.pack", "lfs.tar"], "/tmp/stencil-src/", user="user")
        .run_cmd(unpack(sha), user="user")
        .run_cmd(install_rust(), user="user")
        .run_cmd(cross_tools(p), user="user")
        .run_cmd(prebuild(p, sha), user="user")
        .run_cmd(runner_env(p), user="user")
        # Same as `ci`: snapshot with dockerd up, so forks start ready.
        .set_start_cmd("sudo systemctl start docker.service", "sudo docker info >/dev/null 2>&1")
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--ref", default="main", help="local branch, tag, or commit to warm from (default: main)")
    parser.add_argument("--skip-cache", action="store_true", help="rebuild every layer")
    args = parser.parse_args()

    for var in ("E2B_API_URL", "E2B_API_KEY"):
        if not os.environ.get(var):
            sys.exit(f"stencil_ci_template.py: set {var} (vmon API URL / API key of the `github-ci` team)")

    from e2b import Template

    sha = git("rev-parse", "--verify", f"{args.ref}^{{commit}}").strip()
    tag = f"stencil-{sha[:12]}"
    with tempfile.TemporaryDirectory(prefix="stencil-ci-") as tmp:
        ctx = Path(tmp)
        pack(sha, ctx)
        print(f"building {NAME} from {sha} (tags: default, {tag})", flush=True)
        started = time.monotonic()
        info = Template.build(
            make_template(sha, ctx),
            NAME,
            tags=[tag],
            cpu_count=CPU_COUNT,
            memory_mb=MEMORY_MB,
            skip_cache=args.skip_cache,
            on_build_logs=lambda entry: print(entry, flush=True),
        )
    print(
        f"{NAME} ready in {time.monotonic() - started:.0f}s: template {info.template_id}, "
        f"build {info.build_id}, tags default + {tag}",
        flush=True,
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
