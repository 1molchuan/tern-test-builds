# Tern changelog

User-facing changes per released version. Each `tern-v<version>` tag must have a
`## <version>` section here; the release tooling publishes that section with the
build, and it shows on the Discord build announcement.

## 0.2.6

- Mermaid diagrams open in the lightbox and can be copied as images; markdown blocks offer Copy in their menu.
- New elastic overscroll setting (on by default).
- The mouse back button leaves omp's subagent view.
- Live color status indicator; running and attention marks follow the accent.
- Remotes honor `IdentityAgent` and `IdentityFile` from `ssh_config`.
- `tern serve` points at `tern remote serve`, and remote pairing explains it needs UDP 8376.
- Windows: blur is an on/off toggle.
- Fixed a hidden-thinking ghost row and the islands file tree inset.

## 0.2.5

- PowerShell shell integration.
- macOS: respects the system-wide Ctrl/⌘ swap.
- Relative file paths in chat links open correctly.
- Windows: panics are logged, failed window launches are reported, and paths canonicalize correctly.
- Restarting opens exactly one window; commands in panes restored from the daemon are lensed again.
- Windows can no longer be sized below the minimum.

## 0.2.4

- Restart command to relaunch Tern; Windows restarts for updates start a single Tern.
- Process block with live process sampling.
- Spell-check corrections in the pane menu.
- Programmable security and paste-handling policies.
- PC text-field editing keys in the composer.
- Multiline prompts render on the input line; box-drawing characters are drawn as crisp vector strokes.
- Faster rendering, compressed scrollback, and full-screen scrolling without copying.
- Icons for bun, deno, ruby and java.
- Linux: new tabs open in the current window; client decorations follow the compositor.

## 0.2.3

- Smooth pixel scrolling.
- Shell flavour detection picks the right profile automatically.
- Face-aware font measuring and rendering.
- Windows: file association registration.
- Better directory resolution when launching from the CLI.

## 0.2.2

- Links open on a plain click, with link preferences and a right-click "open link" item.
- Multi-key chord sequences and terminal keymap presets.
- The vsync setting is now `sync_to_display`, off by default.
- Secrets fall back to a file when the system store fails.

## 0.2.1

- Setting for what new tabs and splits open.
- Themes draw on their ported terminal color schemes.
- Fixed the profile picture for sessions stored before it was supported.

## 0.2.0

- Refined chat surfaces, markdown editing and pane chrome.
- Shows your account's profile picture.
- Lens blocks keep working after `clear`.

## 0.1.2

- Pane headers replace the classic, edge and strip layouts; the command palette lists panes.
- Editable shortcuts in keyboard preferences, matched by physical key.
- Tab context menu; middle click closes tabs.
- Drop files onto a chat pane to attach them; chat images open in a zoomable lightbox.
- Native selection and editing in the chat composer, an effort picker, and esc-esc rewind.
- Prompt minimap and faster alt-wheel scrolling.
- Clear material with blur by default.
- Windows: `tern.exe` is a GUI app with a `tern.com` launcher.
- Reworked daemon attach and update handoff.

## 0.1.1

- First beta build.
