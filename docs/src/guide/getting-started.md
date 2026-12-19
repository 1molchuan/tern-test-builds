# Getting Started

## Install

Tern's builds are on [build.stencil.so/tern](https://build.stencil.so/tern),
for macOS, Windows and Linux, and for iPhone, iPad and Android. The builds
are behind a waitlist: sign in there with the account that was let in. If
you are not in yet, join the waitlist on that page; you get an email with
the download link once you are admitted.

- **macOS:** install the app. When your shell can't find the `tern` command,
  Tern links it into the first of `~/.local/bin`, `~/bin`, `/usr/local/bin`
  and `/opt/homebrew/bin` that your shell searches.
- **Windows:** run the installer. It, the portable ZIP's `tern.exe` and the
  `tern.com` console launcher are signed by **Stencil Labs, Inc.**, which
  **Properties › Digital Signatures** shows. The installer can add **Open in
  Tern** to folders and
  Tern to **Open with**; Settings › General › System › Explorer integration
  turns that on or off later.
- **Linux:** install the build for your machine. The build page lists each
  file's SHA-256 if you want to compare it with `sha256sum`.
- **Phones and tablets:** see [Tern on iPhone, iPad and
  Android](../guides/mobile.md).

## First launch

Tern opens a window with a shell block: a terminal running your login shell
in your start folder. Nothing needs configuring:

- The shell is your login shell. Settings › General › Shell › Shell picks
  another one.
- Tern's [shell integration](../guides/shell.md) loads by itself after your
  own startup files. It gives Tern prompts, commands and their exit status,
  the directory and the title.
- Your programs run in the session daemon, so they keep running when you
  close the window. See [Tabs, Panes and
  Sessions](tabs-panes-sessions.md#the-session-daemon).

On macOS, run **Set up macOS permissions** (also in Settings › General ›
System) once to let Tern and Tern Daemon reach your local network, read
every folder and start programs quickly. See
[Troubleshooting](troubleshooting.md#macos-permissions).

## Signing in

Tern works without an account. **Sign in to Stencil** adds updates and
Stencil Cloud; **Sign out of Stencil** signs out.

## Updates

Settings › General shows the version Tern runs. With **Update
automatically** on, Tern checks every hour, downloads new builds in the
background and installs them when you quit. **Check for updates** checks
now, and **Restart to update** installs a downloaded build at once. On
macOS and Linux your programs keep running across the update.

Tern keeps the version an update replaced. If the new one misbehaves,
**Go back to <version>** beside **Check for updates** (or **Go back to the
previous version** in the palette) reinstalls it and restarts Tern. Tern
then skips the version you left, even when you check for updates, and
installs the next newer one as usual.

**What's new: release notes** shows what changed.
