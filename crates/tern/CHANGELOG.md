# Tern changelog

User-facing changes per released version. New notes go under `## Unreleased`;
`tools/build/release.sh` turns that into the `## <version>` section of the
`tern-v<version>` tag it pushes, which CI publishes with the build and the
Discord build announcement shows. `bun run fix:changelog` moves notes added to
an already released section back under Unreleased. To write notes,
`bun tools/build/release-context.ts tern <version>` dumps the version's commits
and the omp prompts behind them. The file is baked into Tern: after an update,
the first launch opens the sections since the last version launched as one
note, each `### <kind>` merged across versions (`src/changelog.rs`).

## Unreleased

### Added

- Native prompt supports `vcs_info` when `POWERLEVEL9K_DISABLE_GITSTATUS=true` is set, executing custom `POWERLEVEL9K_VCS_GIT_HOOKS` within the background status collection
- `WGPU_BACKEND` (`dx12`, `vulkan`, `gl`) forces the GPU backend, and `STENCIL_GPU_SPLIT=1` forces the driver-compatible per-frame buffer layout
- **Animated images in plugin views**: GIF, APNG and animated WebP `image` nodes play at their frame delays and loop counts, pause with the animation clock, and stop drawing frames while scrolled out of view
- Plugin sheets support `object-fit` (`fill`, `contain`, `cover`, `none`, `scale-down`) on `image` nodes and `image-rendering: pixelated` / `crisp-edges` for hard-edged pixel art, `url()` backgrounds included
- `image` nodes draw their children over the picture, so a sprite can stand on a background image without absolute positioning
- **File icon themes**: each Files row and its icon carry `data-name`, `data-ext`, `data-kind` and, on folders, `data-open`, so a plugin's style sheet can give every file and folder its own icon (VS Code–style icon packs in pure CSS)
- **Jump to start of reply** (⌘↑ in an omp chat, Ctrl+Shift+Z on PCs, or the palette): a long reply read from its end goes back to where it starts, and pressing again steps back reply by reply
- omp: the composer bar shows the session's folder (`~/…/project`, full path on hover) when no pane header or status bar shows it already
- Copy command button on omp command tool blocks: copies the whole command line
- **Native command blocks in xonsh**: xonsh panes report their prompts, commands, exit statuses and working directory like zsh, bash, fish and PowerShell, with your own xonshrc still loaded
- **Global hotkey**: set a key in Settings › Keyboard › Global hotkey (`global_hotkey`, such as ⌥Space) to bring Tern to the front from any app, and to hide it again when it is in front (macOS and Windows)
- Next tab across sessions and Previous tab across sessions (palette, bindable as `next_tab_across_sessions` / `previous_tab_across_sessions`) continue into the neighboring session's tabs and wrap around
- Help & documentation in the palette (also found by "docs" and "manual") and the macOS Help menu open Tern's documentation
- Middle-clicking a block's grip or header closes the block, as on tabs
- Scroll speed setting (Settings › Terminal › Scrolling) speeds up or slows down mouse-wheel and trackpad scrolling in terminals, files and lists
- **Expand context in diffs**: unchanged lines around a change fold into rows you can open 20 lines up or down, or all at once, as on GitHub. Z shows 20 more lines around the current change and ⇧Z every unchanged line (press again to fold them back). Works in unified, split and hunk view, for working-tree, staged, commit and remote repositories' diffs, with the right line numbers and syntax highlighting
- **Update remote hosts from Settings**: Settings › Hosts shows Update on a connected host running an older Tern than this one, and so does Update remote host… in the palette. A host set up with `tern remote setup` (your own service there) downloads the newest build for its platform, installs it and restarts its service while its row shows the download; its windows reconnect at once and your sessions there carry on. The system service, and hosts on Tern 0.5.1 or earlier, get a tab there running `tern remote update` (with `sudo` for the system service). `tern remote update HOST` does the same from the command line
- The mouse's back and forward buttons go back and forward in a browser block
- `tern ssh` runs ssh as Tern's shells do, for scripts, tmux bindings and `command ssh`: the first session on a host copies Tern's terminfo entry there, and a host that cannot take it gets `TERM=xterm-256color`, so its shell no longer redraws lines over themselves (`echo abcit xitaxitbxitc`)

### Changed

- Mission Control and tab peek retain thumbnail images between openings and refresh changed tabs one at a time instead of repainting every transcript; hidden thumbnail animations no longer keep the window drawing
- Snap text to pixels moved to Settings › Appearance, beside the font settings
- omp: images a tool or reply shows (a phone screenshot) are at most 20 lines tall at their own ratio instead of filling the column; click one to see it large
- **Tab completes into the line**: with the zsh completion list open, Tab puts the selected candidate in the command line and Tab again the next (⇧Tab, ↑ ↓ go back and forth), so Space types on after it and one ↵ runs the line, as in the shell's own menu; Esc puts the line back, and ↵ after the arrows still only picks
- Tailscale identities in `access.toml` match regardless of case
- When the relay or pkarr server presents an untrusted certificate, the dial error, the service log and `tern remote doctor` say to install the proxy's root certificate in the system trust store
- ⌘K lists Open … in the default browser for an address, first when web links open in the default browser (Settings › General › Links), and a git remote's Open on the web follows that setting too
- **Consistent mouse-wheel scrolling** across terminals, omp chats, code and hex files, settings and lists: shared scroll physics keeps movement more even between notches. The Smooth scrolling preference controls all of them; trackpads stay direct and Reduce Motion disables easing
- Frames queued (Settings › Advanced › Rendering) is 3 instead of 2 for everyone, keeping heavy animation smoother: its `settings.json` key is now `frames_queued`, so a value picked before goes back to the default
- `settings.json` keeps only the settings changed from their defaults, so a default a later version improves reaches you unless you picked otherwise; values already at today's defaults leave the file at the next save
- Settings › Databases no longer has a Restore defaults button
- Tern starts in the light appearance unless you picked System; Settings › Appearance or Dark appearance in the palette switches back to dark

### Fixed

- Fixed deadlock in headless sessions by discarding stale capture when copies are not ready
- omp message text no longer disappears when a Mission Control card zooms into its tab; scaled views keep the correct transcript window
- An imported powerlevel10k prompt with `POWERLEVEL9K_DISABLE_GITSTATUS=true` is now drawn by Tern instead of p10k itself: git shows as p10k shows it without gitstatusd (its vcs_info look and hooks), no gitstatusd daemon is started, and a first line too wide for the window drops right-hand segments one at a time instead of losing all of them along with the frame's corner
- omp: scrolling back through virtualized tool previews no longer kicks the transcript downward as cards mount and clamp; the scroll anchor stays inside the measured message being read instead of switching to a neighboring card or the transcript container
- Rendering in VMware virtual machines (VMware SVGA 3D adapter) no longer garbles text and shapes
- On Windows 10, a full-screen window's background blur no longer bleeds onto a neighbouring monitor
- The bell and file-drop ripples fade out smoothly instead of stopping abruptly
- Text no longer disappears after a block zooms in under the pointer: when the glyph cache runs out of room, Tern repacks it and draws the missing letters on the next frame
- Vietnamese đ draws with its crossbar in the built-in Berkeley Mono instead of looking like d
- Mermaid diagrams draw Chinese labels, and other characters the built-in fonts lack, in the system's font as the rest of Tern does, with node boxes sized to fit, instead of hatched boxes
- `url()` in a plugin's style sheet loads the plugin's own SVG and raster files (paths relative to its directory, kept inside it, each image loaded once) instead of silently painting nothing; a URL that can't load logs a warning
- omp: a reply's code block stays one block when its lines hold an indented ``` fence (a `/review` diff of a Markdown file), instead of the rest of the diff turning into bullet points
- omp: an Edit's diff wraps long lines under their own text instead of scrolling sideways, so lines (CJK too) start at their first column and the added/removed tint spans the whole line
- omp: /model's Model column widens to fit model names when the sheet has room, and shows the full name on hover, instead of cutting them at about 13 characters
- omp: going back to the main session after scrolling through a subagent's transcript shows the main transcript at its end, not scrolled back as far as you had read the agent's
- Math in omp replies and Markdown keeps its size while you scroll, instead of shrinking and growing at every step
- omp: clicking a button in an unfocused omp pane (a code block's Copy) now also runs it; the composer opens after the click instead of moving the button away from under the pointer
- omp: on Linux, times follow GNOME's or Cinnamon's 12/24-hour clock setting, not only the locale
- `ls` on macOS no longer merges names one space apart into one entry (`projects Research`); each opens as the folder it is
- PageUp and PageDown at a shell prompt page through the scrollback, command blocks included, as in Terminal.app; a running program still gets them
- `git log` shows each commit's whole message, not just its subject
- `git log` colors commit hashes and refs as git does: HEAD cyan, branches green, remote branches red, tags yellow
- `git -p log` and `git --paginate …` use your pager again instead of having it turned off
- Git blocks: staging lines or a hunk leaves the rest of the index as it was, so a sparse checkout's skipped files no longer show as deleted and the next status doesn't re-read every tracked file
- Git blocks: discarding lines reads only the file it changes instead of every tracked file, and works in checkouts with `core.autocrlf` (the Git for Windows default) instead of failing on CRLF files
- Git blocks and file views work in a checkout whose folder name ends in `.git` instead of failing to read it, and diff hunk headers name the same enclosing line as `git diff`
- Selecting text in an open omp tool block, such as a long command, no longer folds it when you release the mouse; a plain click still folds it
- zsh options such as `ksh_arrays`, `no_unset` or `ignore_braces` in your `.zshrc` no longer break the shell integration or the native prompt (a stray `[1]` in the prompt, `parse error near }`, or `parameter not set` on every key)
- On Windows, the Shell setting recognizes a shell however its name is capitalized (`PowerShell.EXE`, `CMD.EXE`)
- Typing right after a prompt no longer stalls with an imported powerlevel10k prompt: your own p10k segments run once per prompt, not again when the git status arrives
- With zsh-autosuggestions, the rest of a suggestion stays dimmed and up to date after Tab completes part of it
- Ctrl+S saves a file block on Windows and Linux (and on a Mac with Ctrl and ⌘ swapped), in Markdown's rendered and source views alike; menus show Ctrl+S
- A Ctrl key that starts your own `keybinds` sequences (`ctrl+a>c`), pressed twice, sends itself to the program, as tmux's prefix does (⌃A ⌃A is ⌃A for the shell's line start), unless you bind that pair
- Option as Alt's Auto choice also covers the ABC and U.S. International – PC layouts, which have the U.S. Option keys: ⌥N sends Alt+N instead of starting a tilde
- ⌘Q (Quit Tern) asks first while a program is busy, as closing the last window does, per Settings › Sessions › Confirm before closing; your programs keep running in the background either way
- Tern Remote installed as a macOS system service admits Tailscale peers: it asks the Tailscale app's LocalAPI directly, and runs the app's CLI as a CLI instead of getting a "GUI failed to start" message
- A failed Tailscale lookup logs which CLI or LocalAPI was tried and what it answered; warnings printed before the JSON are skipped
- Tern Remote's iroh relay and pkarr connections trust certificates in the operating system's trust store (macOS keychain, Windows certificate store, Linux system bundle or `SSL_CERT_FILE`), so they work behind TLS-inspecting proxies such as Zscaler
- Task-manager blocks in a remote window list the host's processes, sampled there, and Quit, Force Quit, Stop and Continue act on the host's processes instead of this machine's (the host needs this Tern too)
- New notebook in a remote window no longer creates the notebook in a local folder named like the remote pane's
- The Files pane lists a remote host's folders again after the host is reconnected or reattached, instead of staying empty until Tern restarts
- A user's own remote service (`tern remote serve --user`), once restarted on a new build, turns its session daemon into that build in place too, every program running on
- On Linux with WebKitGTK, a page's print request no longer freezes Tern behind GTK's modal print dialog; it does nothing, as on WPE WebKit
- A wheel notch scrolls one notch on Wayland compositors that predate high-resolution wheel events, not up to one and a half
- After an update, the session daemon becomes the new build by itself as the first window attaches, every program running on (macOS and Linux), instead of starting new tabs with the old build's shell integration until restarted; the old build's `ssh` did not copy Tern's terminfo entry, so keys looked doubled on hosts without it. A daemon whose restart would end programs still asks first
- JSON trees in command output (`cat`/`bat` of a `.json` file, `jq`, `curl`) open and close subtrees when you click their arrows or press Enter/Space on them, instead of only turning the arrow
- A font name that picks a face of a family, such as `JetBrainsMono Nerd Font Mono Light` (as in kitty's `font_family`), draws text in that face instead of falling back to the built-in font; bold and italic use the family's Bold and Light Italic faces, and the Bold, Italic and Bold italic font settings take face names too
- On macOS, Light and other weights of third-party fonts pick their own face instead of the next lighter one (Light drew as ExtraLight)
- On macOS with Reduce transparency (or Increase contrast) on, the window opacity and material you choose apply again instead of the window staying opaque, and Liquid Glass shows the desktop through a blurred backdrop; the palette and popovers stay opaque, as do untouched default settings
- Enter that ends a Korean (Hangul) composition sends Return after the syllable (`\r`, or `ESC[13u` under the kitty keyboard protocol), not a line feed that omp and other kitty-protocol programs read as Ctrl+J / Shift+Enter; so do Tab, Escape and the arrows the input method passes on after committing, and a field's Enter submits at once instead of needing a second press

## 0.5.1

### Added

- **Tab actions in Mission Control and tab peek**: right-click a card (or press ⇧F10) to rename, close, or move the whole tab to another session on the same host, without leaving the overview. Cards now show the tab's color from the sidebar as a dot and a tinted rim
- **`tern plugin install github.com/OWNER/REPO/PATH`** installs the plugin in a folder of a GitHub repository, such as the SDK's examples: `tern plugin install github.com/stencil-hq/tern-sdk/plugins/examples/jsonx`
- **Build your own prompt** (Settings › Terminal › Prompt): start from a preset (the powerlevel10k and Starship looks, now also Catppuccin Powerline, Gruvbox Rainbow, Pastel Powerline and Tokyo Night), then change any part on its own: colors (14 palettes, each for light and dark; Tern's follows your theme), colored blocks or colored text, the blocks' shape (Rounded, Pill, Arrow, Slanted, Square, Chips or Fade, drawn as real shapes rather than font glyphs), a frame and its line ends, the gap between the sides, the prompt character (❯, ➜, λ, $… or your own), separators, how git, the directory and the clock read, icons, a blank line before each prompt, and whether past prompts collapse to their prompt character. Hovering an option previews it on every terminal and a pick applies to all of them at once; the palette cycles each part (`prompt_style`, `prompt_parts`)
- **Prompt segments**: pick what the prompt bar shows, left and right, from every segment Tern knows (languages, cloud and Kubernetes, system, environment); search them, drag or ⌥↑↓ to reorder, ⌥←→ to switch sides, and see a live preview (Settings › Terminal › Prompt, or Prompt segments… in the palette)
- **Native prompt in bash, fish and PowerShell**, not just zsh, whatever prompt their startup files set
- **`tern remote setup HOST`** sets a machine up for Tern over your own `ssh` (your `~/.ssh/config`, agent and jump hosts apply): it installs Tern there in your home if it's missing, starts Tern's service for you, lets this device in, pins the host's key and adds the host to your list, reached directly (by its name, or its Tailscale or LAN address when ssh goes through a proxy) or over iroh when UDP 8376 doesn't get through
- **Add a remote host in one click over SSH**: Add remote host (⌃⌘N) lists the hosts in your `~/.ssh/config` and sets the one you pick up for you — logs in with ssh, installs Tern there for your user, starts its service and pins its key — showing each step as it goes; a host a plain Connect could not reach or log in to offers Set up over SSH, and when ssh needs a password, Open in terminal runs the setup in a new tab where it can ask
- **Secure Keyboard Entry on macOS**: while the focused pane waits for a password (`sudo`, `ssh`, `read -s`), other apps can't read what you type, and a lock in the pane's corner says so. Tern ▸ Secure Keyboard Entry (or Toggle Secure Keyboard Entry in the palette) keeps it on whenever a Tern window is focused, as in Terminal. Settings › Keyboard › Secure Keyboard Entry has both switches and one for the lock (`auto_secure_input`, `secure_keyboard_entry`, `secure_input_indication`). On every platform, a pane waiting for a password draws its cursor as a lock
- **Tern's own traffic lights on macOS**: turn off Settings › Appearance › System traffic lights and Tern draws close, minimize and full screen in their place, as macOS does: the glyphs show while the pointer is on them, they turn gray in a background window, the close button carries the unsaved-changes dot, and ⌥-clicking the green one zooms (`system_traffic_lights`)
- **Hermes Agent, native**: Hermes's Tern frontend draws its chat natively, like omp (it speaks omp's chat vocabulary), and Tern knows it as an agent: the Agent chip, Carly can read and prompt it, its caduceus icon and gold Deck tile, and the Spine and Console chat styles sign its answers and lead its composer bar with its own mark instead of omp's

### Changed

- **omp's activity line**: the working row and the plan's todo share one line over the composer — spinner, elapsed and a hairline before the intent at the left, the todo at the right as plain text (ring · item · 2/4, a fill only under the pointer) that stays where it is when the turn ends and never takes more than half the line; the timer sits on the intent's baseline. tok/s moved into the composer bar after the effort chip, on the chips' baseline, and stays there between turns. With omp's option to fold the thinking level into the model chip, its glyph leads the chip in place of the model icon (its own tooltip and click), in every chat style
- **omp's activity line moves**: a turn's spinner pops in first, then the timer and the hairline, then the intent resolves from blur where it stands; a new intent or todo item blurs over the old one, the timer's and the todo count's changed digits roll, and the todo's ring fills with a little spring. When the turn ends the working row fades out in place while the todo stays put, and when the whole line comes or goes the transcript above glides instead of jumping. With reduced motion everything just fades or changes
- Carly knows what every setting does: she reads each one's description, choices and limits before changing it, and a value out of range is refused rather than quietly clamped
- **Carly's work folds into one line** instead of a wall of pills: while she works it names the step under way and counts them (`· 16 steps · 1 failed ›`), once she is done it sums them up above her answer, and a click unfolds them as a list, one row per step, with the commands she ran in mono
- **Remote hosts connect a round trip sooner** and send several panes' screens at once instead of trickling them in; a pane's scrollback no longer holds up its live output after a reconnect
- **Typing on remote hosts echoes at once in running programs too**: omp, vim, a REPL or ssh in a remote pane show typed characters before the round trip, as the shell prompt already did, once the program echoed the first one; keys a program does not echo and passwords never show
- **A remote link that goes quiet says so after 3 seconds** ("No answer for a few seconds; typing is kept") instead of nothing until the 10-second timeout, moves to the current network, and carries on without a resync when the host answers again; reconnecting tries at once and then at most every 2 seconds
- **Tern draws the whole prompt**, prompt character included; the shell only leaves room for it. The bar no longer disappears when you press Enter: it stays over the running command and moves to the next prompt as that one appears (a transient p10k prompt collapses to its prompt character), and the blank line before a prompt is Tern's spacing
- **Prompt segments update on the fly**: Tern works out git status, the directory, tool versions and the rest in the background (on the remote host for remote panes), so Enter never waits on them and the bar updates as they change
- Enter on an empty prompt moves the bar and the cursor to the next prompt at once, instead of after the shell's hooks have run, so holding Enter no longer leaves the bar trailing or the cursor jumping to the start of the line
- Prompts appear sooner after a command: the zsh integration no longer forks at every prompt and command
- **Restart session daemon** is always in the palette, not only when Tern can tell the daemon runs an older build (it can't tell two development builds apart), so a reinstall can be finished without quitting your programs

### Fixed

- `kitten ssh` (kitty's ssh, often aliased to `ssh` for `TERM=xterm-kitty`) no longer hangs on an empty screen: Tern hands it the data it installs on the host, and asks its questions (password, passphrase, unknown host key) right in the pane, a password unseen
- Colors work over `ssh`. Hosts didn't know Tern's terminal type (`xterm-kitty`), so `tput`, vim, htop, less, tmux and colored prompts there lost their colors or refused to start. The first time you `ssh` to a host from a Tern shell, Tern copies its terminfo entry into `~/.terminfo` there, over the same connection, so you log in once. Where it can't be copied, and in PowerShell on Windows, ssh uses `TERM=xterm-256color`
- `tern remote doctor HOST` offers this device's key, as Tern's windows do, so it tests the same login a window makes
- Remote hosts let you log in when your home or `~/.ssh` is writable by your own private group (`umask 002`, the Debian and Ubuntu default for many setups), as their sshd does; write access for other people or a shared group still keeps `authorized_keys` from counting
- A picker sheet (omp's or Hermes's model picker) that grows taller while open — a split closing, the window growing — draws rows to its new bottom instead of leaving the rest of the list blank
- The native prompt takes over from the very first prompt even when `.zshrc` sets a prompt theme (such as Debian and Ubuntu's default `prompt adam1`), which used to win until the second command, and that first prompt keeps its marks
- Clicking a row in the palette or session switcher works while a program runs in some pane. Its output re-listed the rows under the click, so a physical trackpad or mouse click usually did nothing and only a light tap got through

## 0.5.0

### Added

- **X11 on Linux**: Tern runs on Xorg as well as Wayland; `STENCIL_DISPLAY_SERVER=x11` or `=wayland` picks one
- **Swipe between tabs** with three fingers on the trackpad
- **Font settings** (Settings › Appearance): UI and Code fonts, font weight, real Bold and Italic faces, and line height (`"adjust_cell_height"`)
- **Arrow pointer** over terminals (Settings › Appearance › Cursor › Pointer)
- **File paths in omp replies** open the file at their line; ⌘-click on paths in terminal output understands `:start-end` and `#L…` and works on remote hosts
- **Git blocks on remote hosts** open that host's repository (the host needs this Tern too)
- **`tern remote doctor`** checks each layer of a remote connection and prints the fix for whatever fails; `--host` checks the host's side
- **`tern remote install --user`** sets up a per-user service without root (a systemd user unit or a launch agent)
- **Turn off sharing your sessions** (Settings › Hosts › Share sessions); connecting to other machines keeps working
- **Release notes** of every version in the palette
- `"desktop_integration": false` stops Tern writing its `tern` link and desktop entries, as Nix and Guix builds never do

### Changed

- ⌘W with no tab open closes the window; closing one of several windows ends its programs, while quitting keeps sessions
- `tern` run from a shell opens a window with its own sessions, as New Window does
- Remote hosts connect directly through router port mapping (NAT-PMP, PCP, UPnP)
- Remote panes stay responsive under heavy output
- omp's context line always shows its share and window size faintly
- The Files pane shortens long names in the middle, keeping extensions
- Side tab shortcuts show only when they fit
- While Carly thinks, her spinner becomes a stop button
- Three-finger swipes over a git block switch tabs; two-finger swipes still go back and forward

### Fixed

- Restart Tern and Restart to Update reopen your sessions, in front of your other windows
- Closing a window saves open files and settings and drops closed notes as quitting does, and no longer lingers as attached in the account menu and `tern inspect`
- Files ignore stale messages after the session daemon reconnects
- On macOS 27, Tern no longer lingers in the Dock as "Running in Background" after you quit (the session daemon is now its Login Items background item)
- On Windows, any shell (Git Bash, nu, cmd, WSL) starts as set, and files and `ls` links from a Linux host open
- omp's composer: IME text shows at the caret, ⌘Z undoes, ⌘C and ⌘X work with non-Latin input, and End reaches past chips
- omp: times follow your 12/24-hour clock, /copy's preview follows the selection, toasts stop covering the composer, and long sessions stop stalling typing
- omp: scrolling up through code previews, or a turn ending while you read back, no longer snaps the transcript toward the end
- Tab peek and Mission Control show native blocks, not blank panes
- Powerline separators fill their cells at any font size
- Shell aliases no longer break the shell integration (a zsh global alias such as `alias -g G=' | rg -i '` did)
- Aliases such as `gst` open the same native views as their commands
- Shells load your startup files again after Tern's cache is emptied
- Agent blocks follow their agent's working directory
- Git blocks open the repository you are in (tmux panes, symlinked checkouts, an exported `GIT_DIR`), skip a git that can't run, and say why when they fail
- Wrap Lines no longer freezes Tern on large files
- Elastic overscroll springs back when your fingers lift, and a trackpad swipe no longer sticks halfway
- A wheel notch scrolls Linux browser blocks a few lines, not a page
- Screen sharing on niri and other desktops without remote control falls back to view-only
- Carly no longer thinks forever when a request fails, and she and git's AI help find omp under `$XDG_DATA_HOME`
- `tern` runs in Tern's macOS terminals without a PATH link
- Check for Updates says why it can't update a Tern in Applications instead of asking to move it
- The side tab list and account popover stop naming this machine when every session runs here
- Plugin canvases receive `cx.session:event` like clicks
- Links such as `notes.md:3` in Markdown open the file at that line
- Remote logins work with ECDSA, RSA key files and P-521 keys, skip keys a host can't check, and say why when refused
- `tern remote install` no longer refuses every login silently: `--allow USER` adds a rule, and under `sudo` it offers to allow you
- Hosts reached by endpoint id work behind proxies (`HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`) and without pkarr, and a failed dial says which part failed
- Remote panes: holding Backspace no longer erases the prompt, `~/…` links open in the host's home, and images fail instead of loading forever when the connection drops

## 0.4.5

### Added

- **Open in Tern for folders**: right-click a folder and pick Open in Tern in Finder's Services (Quick Actions) menu on macOS, Explorer's context menu on Windows (under Show more options on Windows 11), or your file manager's Open With list on Linux. Folders dropped on Tern's Dock icon open the same way
- **Open Terminal Here on Linux**: pick Tern as your terminal in KDE's or Cinnamon's default applications, XFCE's preferred applications or `xdg-terminal-exec`, and Dolphin, Nemo and Thunar open it in the folder you right-clicked
- **Run a command in a new tab** with `tern -e COMMAND`

### Changed

- **Markdown's block menu** groups blocks under quiet section titles, with line icons and their Markdown syntax on the right
- **Markdown source toggle on PC keyboards**: Ctrl+E switches between rendered and source views on Windows, Linux and Macs with Ctrl and ⌘ swapped; ⌘E stays the key on Apple layouts. The toolbar's tooltips show your current binding, including custom rebindings
- An agent finishing its turn in the pane you're focused on no longer flashes the green ring; its glow fades. Agents finishing in other panes still get the ring

### Fixed

- **Spaces in the Markdown editor** visibly move the caret, including repeated spaces and spaces at the end of a paragraph or heading
- **Markdown Enter and deletion**: empty lines inside lists and quotes accept Enter, Backspace and Delete without losing the caret or the nested items. Splitting before spaces no longer builds hidden indentation into a code block
- **Markdown scrolling** stays put while editing tall lists. Enter above nested items or inside a long quote no longer jumps far down the document
- **Markdown blank rows** stay in source order and can each be clicked. Deleting a paragraph's last character returns to the preceding block instead of jumping toward the next heading
- **Empty Markdown callouts** take the caret when clicked; typing goes inside them, and Backspace or Delete removes the callout rather than text in a neighbouring paragraph
- Dragging a pane onto a Markdown or code editor moves the pane instead of inserting its internal drag payload into the file
- Ctrl+Shift+V pastes in file editors instead of switching Markdown to source view on PC layouts. Ghostty and kitty keymaps also copy and paste in editors with their terminal shortcuts
- omp's Esc-Esc rewind page in a long session opens at the selected turn instead of at the top of the transcript
- `tern ~/project`, Open in Tern and a file manager's folder open a tab in that folder even when Tern restores previous sessions; opening a folder at launch no longer adds a second tab at home
- ⌘C copies selected text in a browser block, and shortcuts Tern doesn't use there (⌘V, ⌘A, ⌘Z) reach the page instead of doing nothing

## 0.4.4

### Added

- **`tern` on your PATH on macOS**: when your shell can't find `tern`, Tern links it into the first of `~/.local/bin`, `~/bin`, `/usr/local/bin` and `/opt/homebrew/bin` that your shell searches and Tern can write to, so `tern remote serve` and the other commands work without typing the path inside `Tern.app`
- **Any command can draw native UI**: programs that speak the Tern Surface Protocol can now print a native block among their output instead of taking over the pane, so a CLI can ask a question with real radio buttons and checkboxes and leave its answer in your scrollback. They can also build their own elements and style them with their own CSS, which only reaches inside their block. The Tern SDK book documents the protocol, every element and its styles
- **Your cursor** (Settings › Appearance › Cursor): pick its shape (block, a softer rounded block, bar or underline), which stays put even when the shell or a program asks for another unless you let them change it, stop or smooth its blink, and let it glide to where it moves. Choose where it applies: terminals, omp's chat composer and file editors
- **Cursor trails and pulses**: effects from popular cursor shaders and Neovide, built in. A jump leaves a stretching warp, kitty's comet, a blaze, a dust of sparks or fading echoes behind; changing shape (block to bar, as Vim switches modes) sets off a ripple or a boom
- **⌘B hides or shows the sidebar** (side tabs; Ctrl+Alt+Shift+\ on Windows and Linux), also as Hide Sidebar in the palette and the View menu. A hidden sidebar still slides out when you rest the pointer on the window's left edge. In a git block ⌘B still makes a branch, and in Markdown and SQLite views it still makes text bold
- **Finished agents**: when an agent such as omp finishes its turn while it glows or out of sight, a ring of light closes around its edge, and its tab keeps a check until you look at it

### Fixed

- Tern on Windows no longer crashes when it restyles text its stylesheets draw, such as list numbers
- Carly's bar is glass from the moment it appears, instead of turning clear while it slides in and frosting over once it lands
- omp started by typing `omp` in a shell block now counts as an agent, the same as an agent block: it shows the Agent chip, Carly can find it and send it prompts, and plugins see it in `cx.agents:list()`. Agents Carly starts or prompts now glow while they work, including when she types the prompt into them herself
- Tern's icon in Finder lists, Spotlight and other small places on macOS shows the Tern logo instead of colored static

## 0.4.3

### Changed

- Splitting and closing panes in card layouts uses a simpler animation

### Fixed

- Tern on Windows no longer crashes on a deeply nested omp chat or Markdown file
- Long sessions no longer jump to the top or bottom while you scroll: a scrolled-up chat or scrollback keeps its place when you come back from another tab or session, and as output arrives below it
- Confluence and other Atlassian Cloud pages open in the macOS browser instead of calling it unsupported
- Resizing a window from its edge or corner on Linux keeps up with the pointer

## 0.4.2

### Added

- **Double-tap shortcuts**: tap ⌘ twice (Ctrl twice on Windows and Linux) to open Carly, in place of ⇧⌘Space. Settings › Keyboard can record a modifier double tap for any command
- **Start with voice** (Settings › Carly): Carly's microphone turns on as soon as she opens. Pressing ↵ in her empty pill also turns it on or off
- **Shader highlighting** for WGSL, HLSL and Metal files, and for code blocks in those languages in Markdown
- **Agent glow**: while a coding agent works on a task from Carly, a slowly turning ring of color glows around its block. Prompts you send yourself stay plain
- **Ripples**: a terminal bell ripples out from the cursor, and files dropped onto a terminal ripple where they land
- **`tern --version`** (or `-V`) prints the version and commit you're running

### Changed

- **Faster output**: a big `cat` or a build log streams much faster with less CPU, each pane redraws at most once per frame, and a program flooding a pane can no longer balloon Tern's memory
- **Liquid tabs**: switching tabs stretches the highlight toward the new tab like a drop of liquid, then its tail catches up (tiles, float and studio layouts)
- **Splitting and closing panes** where panes are separate cards (the tiles layout, or Islands): a new card buds out of the old one and the two pull apart; a closed card melts into the neighbor that takes its place
- **Clear glass**: the find bar, picture-in-picture chips and Carly's pill bend the text behind their edges
- **Rolling numbers**: counts roll just the digits that change, in find, completions, the inbox, git status and task-manager blocks. When a command finishes, its status line turns into the result (`✓ 412ms`)
- The Restart to update pill arrives with a wash of color as its words come into focus
- The `Thought for …` line above an omp thought is italic now, and copying a thought leaves it out

### Fixed

- omp chats no longer jump between two scroll positions while a reply with a table or long list streams in: the wheel stops fighting you, and no blank gap opens at the end
- Scrolling down an omp chat no longer kicks you back up while a task card above it updates
- Tern no longer freezes for several seconds after a program floods a pane with output
- Commands Tern runs for you see the same `PATH` as your prompt, including what `.zshrc` adds: `tern new -- COMMAND`, workspace pane commands, agent panes, notebook kernels, Carly and git's AI help. This fixes `env: bun: No such file or directory` with a bun-installed omp
- Backspace in programs that read a whole line (`read`, `cat > file`) erases all of an accented or other non-ASCII character, not just part of it
- Closing the Files pane no longer snaps the panes beside it: they grow into its space as it slides away
- Copy buttons in omp's sheets, such as `/session`, respond to clicks
- macOS traffic lights stay sharp at every font size; they blurred at non-default sizes, most visibly on non-Retina displays

## 0.4.1

### Added

- Added Snap text to pixels (Settings › Rendering): every letter lands on whole pixels, as in most terminals, so text that sits between pixels (centered labels, padding in `em`, symbols from fallback fonts) no longer blurs, at the cost of spacing up to half a pixel uneven. Plugin and theme CSS can turn it on for part of the window with `-stencil-text-snap: pixel`

### Fixed

- Fixed Tern 0.4.0 crashing at startup on Windows
- Fixed an omp chat kicking back while you read above a reply that is still streaming in: scrolling up with the mouse or trackpad now stays put as new text arrives below, instead of jolting by a line at each update

## 0.4.0

### Added

- Added Carly, a personal assistant: ⇧⌘Space (Alt+Shift+Space on Windows and Linux) or Ask Carly… in the palette opens a liquid glass pill at the window's top right that knows which block you were on. Ask, and the card under it shows her answer; ↑ and ↓ bring back earlier questions, Carly: New conversation starts over, and Esc or the × closes her (an answer that arrives while she's closed shows as a toast). She runs on your omp (the `@smol` model by default, Settings › Carly) and works Tern the way you do: she reads terminals, files, pages, git repositories, boards, databases and notebooks, types into terminals and waits for the output, opens files, links and new terminals, rearranges your tabs and splits (one Undo puts them back), changes settings, runs Tern's commands, stops processes, starts agents in new panes and hands them prompts, then waits for their replies (omp agents need a recent omp), uses your plugins and puts up canvas blocks whose buttons she answers. The microphone talks with her out loud through omp's realtime voice (needs omp signed in to ChatGPT)
- Added Carly's memory and scheduled tasks: she remembers in Markdown files you can edit (Open memory, in Settings › Carly), and keeps the reminders, recurring checks and watches you ask her for, plus a heartbeat that goes through your `HEARTBEAT.md` checklist every 30 minutes by default. Settings › Carly › Scheduled (Carly: Scheduled tasks in the palette) lists them to run, pause, edit or delete; she speaks up only when something needs you, with a notification when Tern isn't in front
- Added plugins, written in Luau: a folder with a `plugin.toml` in the plugins folder (`tern plugin dir`; on iOS, Tern's Plugins folder in the Files app) can add block types (New … block in the palette), command lenses, palette commands and key binds, replace built-in commands, open files and links its own way, and set tab and window titles, status line segments, CSS and workspaces opened at launch. `tern plugin install` (from a git URL or a folder), `list`, `reload`, `remove`, `link`, `unlink` and `types` (declarations for luau-lsp) and Settings › Plugins manage them. Installing a plugin means trusting it: plugins can read and write files, run programs and make network requests
- Added profiling a process into a flame graph: pick a process in a task-manager block and choose Profile (in its right-click menu or the block's footer, or Profile process in the palette). Tern samples it for 20 seconds (⏎ stops sooner) and opens the flame graph beside it: double-click a box to zoom in and Esc to step back out, `i` flips between top-down and bottom-up, the Functions list sorts by self or total time and lights every call of the function you pick, and a thread picker, Search (⌘F) and an Idle switch for threads parked waiting narrow it down. Names are shortened and colored by crate or library. It uses `sample` on macOS, `perf` on Linux (Tern says how to install and allow it) and its own sampler on Windows, for processes on this machine
- Added `sudo tern remote update` to bring a machine set up with `tern remote install` to the newest Tern: open the link it prints and confirm the code to sign in; connected windows reconnect at once and everyone's sessions carry on in the new version with their programs still running
- Added System title bar (Settings › Appearance) on Linux and Windows: the system's title bar and window controls above the tab bar instead of Tern's own
- Added support for the system's Reduce transparency and Increase contrast settings: the first makes the tab bar, palette, sheets, popovers and omp's composer opaque, without blur; the second strengthens text and outlines floating panels
- Added `tern capture --surfaces`, which includes the text of omp chats in text and HTML captures
- Added Kick off to cloud, an experimental preview that stays hidden unless Tern starts with `TERN_KICKOFF=1`: from the palette, it sends the focused pane's git checkout as it stands, uncommitted changes included, to a cloud.stencil.so machine and connects the window to it, so you carry on working there (Settings › Hosts › Cloud)

### Changed

- On KDE Plasma and other Linux desktops that draw their own title bars, Tern's window now has the tab bar as its title bar with Tern's own minimize, maximize and close at its end, as on GNOME and Windows
- Made buttons, tabs, menus and other controls show the arrow pointer, as native apps do; the hand now shows only over links
- Made white text and icons on filled blue, green and red buttons, badges and checks easier to read
- Made long omp chats lighter to open and switch to: images decode in the background, and long code blocks, lists and tables in a reply lay out only the part on screen

### Fixed

- Fixed clicking + sometimes jumping back to the tab you came from, or leaving the tab bar on that tab while showing the new, empty one
- Fixed clicking an item in a right-click or ⋯ menu on macOS closing the menu without running its action
- Fixed clicking into another pane sometimes leaving keys and ⌘W with the pane you came from: clicking a video, PDF or audio file or a notebook's interactive output, right-clicking an item in omp's chat, or tabbing into a block now focuses its pane
- Fixed switching to a tab with a long omp chat stalling when the pointer was over a block
- Fixed scrolling up a long omp chat snapping you back toward the end as messages came into view taller or shorter than expected: what you're reading now stays put, also when the pane is resized
- Fixed scrolling a little inside long output (an expanded tool's or command's output) carrying the pane on to the output's end or start
- Fixed omp's chat disappearing above the jobs, todos and agents pills when scrolled back: it now runs on behind them and fades out just above the composer
- Fixed omp's chat jumping into place only after the composer finished folding or unfolding as you switch panes: it now moves with the composer
- Fixed omp's "F5 to retry" hint after an interrupted tool call showing as a stray line at the pane's edge: it now takes the working row's place
- Fixed Find (⌘F) in omp chats landing on matches you couldn't see: the current match now opens the collapsed tool, card or section holding it, is highlighted and scrolls into view

## 0.3.1

### Added

- Added a Scrollback setting (Settings › Terminal › Scrolling, `scrollback_lines` in settings.json, 200,000 lines by default) for how many lines each pane keeps; a change applies to running panes at once

### Changed

- Made updating Tern keep your programs running on macOS and Linux: restarting the session daemon hands its panes to the new version in place, so omp sessions, builds and editors carry on with their screens and scrollback (the first restart after installing this update still restores panes the old way)
- Made Tern work with a session daemon from another Tern version: panes with their screens and scrollback, Files panes, screen sharing and remote sign-in keep working after an update, and Tern offers to restart the daemon instead of having to replace it
- Restyled omp's welcome as a quiet splash: the omp mark beside its wordmark and version, and a tip that fades after a few seconds (needs a recent omp; an older omp's card shows unstyled)
- Made omp's browser tool open its pages in Tern whichever versions of Tern and omp you run (needs a recent omp; an older one uses its own Chromium)
- Made Tern about 20 MB smaller on disk

### Fixed

- Fixed updating Tern sometimes opening onto blank panes instead of your sessions
- Fixed panes restored after an update or a daemon restart losing the omp transcript, the command that started it and the output of a command still running
- Fixed an omp you started yourself in a shell pane not coming back when the session daemon is restored (after a crash or a restart that can't keep programs running): the shell now runs `omp --resume` on that session, while an omp you had quit stays quit
- Fixed a Tern started from one of its own panes quitting when it replaced or restarted the session daemon, leaving no window with your sessions
- Fixed the session daemon's memory climbing by hundreds of megabytes during heavy output and staying there; Find in scrollback also uses far less memory, and Clear (⇧⌘K) and programs that clear the scrollback now free it
- Fixed resizing a pane with a long scrollback briefly using close to a gigabyte of memory, and narrowed panes keeping more lines than the Scrollback setting allows
- Fixed Tern on Windows drawing on the CPU, slow and busy, when the graphics driver has no Direct3D 12 (VMs, older GPUs): it now uses the GPU through Vulkan or OpenGL, without window translucency, and Settings › Advanced › Rendering shows which is in use
- Fixed right-click menus in the Files pane and file blocks, and ⋯ menus, showing nothing on Linux
- Fixed ⌘⌫, ⌘← and ⌘→ doing nothing in programs that use the kitty keyboard protocol (agent CLIs, other TUIs): they now delete to the line's start and move to its start and end; `"cmd+backspace": "unbind"` in `keybinds` sends the chord to the program instead
- Fixed IME composition (Korean, Japanese, Chinese) showing in a separate box over the line: the text being composed now shows underlined at the cursor, in the terminal's font
- Fixed Korean, Chinese and Japanese characters drawn narrower than their two cells with the default font, so lines ended early and the cursor sat past the text
- Fixed PowerShell on Windows drawing its prompt a row too low after omp exited, with typed text echoing on the row above
- Fixed omp's plan review not scrolling to a section picked in its Contents or reached with ↑ and ↓

## 0.3.0

### Added

- Added board blocks (New board block, ⌥⌘K): a project's TODO.md, an Obsidian Kanban board or any Markdown checklist as a kanban board or a todo list beside your terminals. `##` headings are lanes and `- [ ]` items cards, with #tags, due dates (📅 2026-10-05), subtask progress and notes; drag cards between lanes or move them with ⌥ and the arrows, Space marks one done (into the Done lane when there is one), ⏎ edits, N adds, ⌘I opens its details, / filters, V switches board and list. Every change is written to the file at once and edits from other programs (an agent ticking boxes) show up as they happen; Open board… and Open as board open any Markdown file this way
- Added screen blocks (New screen block): the display of the machine a session runs on, live in a block, this machine's or a remote host's, through Tern's own links (the session daemon there shares it; macOS, Windows, and Linux on X11 or Wayland). Pick the display, fit it to the block or show it at actual size, and with Control on the pointer, wheel, keys and typed text go to it (Tern's own shortcuts stay Tern's); ⌘C and ⌘V copy and paste there, the clipboard following both ways. On macOS, missing Screen Recording or Accessibility permission shows a card that opens the right System Settings pane; on Wayland the host confirms sharing in its desktop's dialog
- Added undo to omp's composer: ⌃Z (Ctrl+Z on Windows and Linux) undoes the last change to the draft, even one cleared by mistake, instead of suspending omp (with an omp that supports it, and Native composer editing on)
- Added full keyboard control of Settings, the way omp's settings work inside Tern: ↑↓ move a focus ring from setting to setting and keep it in view, ←→ switch pages, ⏎ or Space flips a switch, steps a choice or opens a menu, typing searches, and Esc goes back one step (out of a field, clears the search, then closes). Tab stays in the sheet instead of falling into the terminal, the page tabs, theme gallery and prompt styles are each one Tab stop with arrows inside, and ←→ on the sheet's edge resizes it. In Settings › Git, the identity profiles are one Tab stop too: ↑↓ pick one and Delete removes it
- Added Focus tab list (palette) to reach the tab bar or the vertical tab list from the keyboard: arrows move between tabs, ⏎ switches to one, Esc goes back to the terminal
- Added ← and → to switch the palette's scopes while nothing is typed, as Tab and ⇧Tab do; once you type, they move the caret again
- Added deleting branches in bulk: right-click a branch folder in the Files pane's Refs tab to delete every branch in it, only those whose upstream is gone, or to copy its prefix. Branches checked out in a worktree are left alone and named in the confirmation, and one Undo brings the whole batch back

### Changed

- Changed the palette's keys to VS Code's: ⇧⌘P lists only commands and ⌘P opens a file, and in the palette typing `>` switches to commands while ⌫ in an empty query goes back to files. Insert path moves from ⌘P to ⌥⌘P. On Windows and Linux, Ctrl+Shift+P still opens the whole palette and Ctrl+Shift+F1 lists only commands
- Changed the font size to scale the whole window, not only the panes: the tab bar and tab list, the status line, Settings, SQLite blocks, the palette and pickers, peek, toasts and tooltips now grow and shrink with the terminal text. SQLite's text sizes are sizes at the default font, and its SQL editor and results now default to 10pt like the rest of the block
- Changed git blocks' AI help (explaining commits, writing commit messages, AI staging) to run through omp on your omp sign-ins instead of a separate endpoint and API key: Settings › Git › AI assistant keeps only Model, an omp model or role, and empty uses omp's commit role, else its smol role. The endpoint and API key settings and the `TERN_AI_ENDPOINT`, `TERN_AI_API_KEY` and `TERN_AI_MODEL` variables are gone; AI help needs omp installed
- Changed New notebook to open an untitled notebook that stays in memory until you save it (Save asks where), instead of writing an Untitled file to disk
- Renamed process blocks to task-manager blocks (New task-manager block); in settings.json `keybinds`, `new_process_block` is now `new_task_manager_block`
- Changed Tern's popovers, sheets and dialogs to follow one set of focus rules: opening one puts the keys in it, Tab cycles inside it and never leaks into a terminal, Esc steps back one layer, and closing gives the keys back to what had them before (a Settings field, the find bar) instead of always to the terminal. Tab strips and choice groups (Files/Changes/Refs, the git diff modes, SQLite's tabs, the Add Remote providers) are one Tab stop with arrows; lists in the inbox, Mission Control, git file lists, notebook contents and variables, and the vertical tab list move with ↑↓, Home, End, PgUp and PgDn; buttons that appeared only on hover also show for keyboard focus
- Changed Tab to scroll the control it focuses into view, and ⌥Tab to leave a data grid (Tab moves between its cells)
- Changed command lenses to say more in less room: a cargo build run through make or just folds into one Finished line, short output stays open instead of hiding in a collapsed Steps section, error and warning counts show only when they span several groups, cargo's future-incompatibility warning shrinks to the packages and the command for its report, and `git status` and `rg` stop repeating what a heading already says. Build output lines wrap and select as text, and card bodies line up with their headings

### Fixed

- Fixed Tern crashing on a click in the margin of an empty Markdown file, or on Esc in one
- Fixed Tern on Windows lagging and taking keys and clicks late while anything animated or output streamed: with VSync on (the default since 0.2.7) a frame no longer waits for the display on the window's thread, and input waiting in the queue now goes ahead of the next frame and of background wakes
- Fixed keyboard shortcuts doing nothing on Russian and other non-Latin keyboard layouts: a shortcut written with a letter (⌘T, ⌘K, Ctrl+Shift+V) now also matches the key in that letter's place on a US keyboard, and Ctrl with a letter in the terminal sends its control code (Ctrl+С interrupts), as it does on a Latin layout
- Fixed New Window (⌘N, Ctrl+Shift+N) and reopening a window hanging for seconds and then failing with "failed to fill whole buffer" while the session daemon still ran an older Tern: Tern now says so at once and offers to restart the daemon
- Fixed a window's notes reopening empty and unsaved changes in file blocks staying hidden when the session daemon attached after the window opened (a daemon still starting at login, replacing an outdated one, or reconnecting after a loss)
- Fixed changing a setting holding up the window while settings.json was written (slowest on Windows, where a virus scanner checks every new file): the file is now written in the background, and a write that fails still shows as a toast
- Fixed Tern on Windows flashing a console window for every git command it ran in the background, a burst of them when the palette or the session switcher opened in a git checkout and whenever a git block refreshed
- Fixed Tern slowing down on slow disks (Windows under a virus scanner, network drives) by looking for the focused pane's git checkout at every redraw: it now remembers the answer, and looks again when a command finishes or Tern clones or creates a repository
- Fixed a Files pane on a git checkout that holds Tern's own folders (a dotfiles repository in your home folder) running `git status` about once a second while Tern wrote its logs and saved your sessions
- Fixed typing in a terminal leaving it scrolled up when the scroll stayed within the live screen (after `clear`, over command blocks or the prompt bar): typing, pasting or dropping paths now brings the prompt back into view, as it already did from deep in the scrollback. A file block also scrolls to the caret when an input method starts composing
- Fixed Return to split (⌃⌘P) docking a picture in picture on the far side after it was thrown or moved to another corner: it now goes back into the split it left only while it still sits where it popped out, and otherwise docks beside its pane on the side it sits
- Fixed omp's composer bouncing in twice as an agent block starts
- Fixed blocks showing text at different sizes at one font size: omp's agent blocks were drawn about 8% larger than the blocks beside them, and a notebook kept the size it opened with while its outputs and toolbar didn't scale with its text. A notebook now follows the font size until you give it its own with ⌘+ and ⌘− inside it
- Fixed git blocks showing "Fetched all remotes" every few minutes as they fetched on their own: the background fetch now stays silent unless it fails, and only a Fetch you ask for reports. Settings › Git › Git notifications loses its Fetch results switch
- Fixed clicking the grip at the top of a split pane doing nothing: it now opens the pane's menu under it, with Close pane among its items (dragging the grip still moves the pane)
- Fixed closing Settings with Esc from its search field leaving the keys on the hidden field, so the terminal ignored typing until clicked
- Fixed the find bar, the inbox, Mission Control, the glass HUD, the theme picker and the tab rename field letting Tab escape into the terminal, after which Tab could never come back
- Fixed ⌘L doing nothing in a file block (it now focuses the location field, which is also reachable with Tab), and Enter on the Files pane's More button not opening its menu
- Fixed the focus stripe on pane headers sticking out past their rounded corners when pane titles show
- Fixed the `git status` lens merging two untracked files into one path when git lists them in columns (`column.ui`)
- Fixed scrolling up or down over a wide table, code block or diagram scrolling it sideways instead of the page: vertical scrolls now pass it by, and sideways scrolls (a trackpad swipe, a tilt wheel, ⇧ with a mouse wheel) scroll it, also on Linux

## 0.2.8

### Added

- Added scrollbars you can grab: a box's scrollbar shows briefly when the pointer enters it and stays while the pointer is near its edge, and its thumb drags
- Added scrolling while selecting: dragging a selection past the edge of a code block, table or list scrolls it and keeps selecting
- Added rearranging tabs by dragging them, in the tab bar and the vertical tab list: the held tab follows the pointer, the others slide out of its way, and Esc puts it back
- Added left and right arrow SVG icons
- Added SQLite blocks, a full SQLite database browser in a block: open a database (New database…, New in-memory database, Open database… and its read-only and recent variants, or any .db/.sqlite/.sqlite3/.db3 file or .sqbpro project from Finder, the Files pane or `tern open`); browse tables with per-column filters, sorting, display and conditional formats, inline editing with undo, foreign-key jumps, find and replace and the clipboard; run SQL in tabs with completion, error squiggles and results; edit pragmas, tables, indices and records; import and export CSV, JSON and SQL; Edit Cell (text, JSON, XML, hex, images including BMP, ICO and TIFF; Insert switches every editor to overwriting) and Plot sheets; SQL Log; Write Changes ⌘S, Revert and Undo; and a Databases page in Preferences
- Added notebook blocks, Jupyter notebooks in a block without IPython: open any .ipynb (New notebook, Open notebook…, Finder, the Files pane or `tern open`) and it saves back byte for byte as Jupyter writes it; code, Markdown and raw cells with Jupyter's command and edit mode keys (⇧⏎ ⌃⏎ ⌥⏎ run, A B X C V D,D Z Y M R 1–6 J K ⇧M I,I 0,0 L O), undo for cell edits, drag to reorder, collapsible headings, tags and attachments; a Python kernel of Tern's own on any interpreter it finds (virtualenvs, conda, pyenv, uv, PATH) with magics, `!` commands, `input()`, interrupt and restart; rich outputs (pandas tables, matplotlib figures, images, SVG, LaTeX, Markdown, JSON, ANSI tracebacks, tqdm progress, interactive HTML in a web view); Tab completion, ⇧Tab help, find and replace across cells, Contents, Properties, Variables and Help sheets, export to Python, Markdown and HTML, autosave and checkpoints, and a Notebooks page in Preferences
- Added `tern db PATH`: open a database or .sqbpro project read-only with --read-only, run --sql files against it, browse a --table and import --import-csv files; plus Save database as…, ⌃1–9 for recent databases (⌃⇧ inverts read-only, as Shift does when choosing one), settings files to import and export on the Databases page, and refreshing read-only databases when their file changes
- Offloaded git repository discovery to background threads to prevent UI hangs
- Added support for asynchronous git block migration to worktree roots once discovery finishes
- Added repository-keep cache: keeps up to 4 repositories open across pane switches to eliminate repeated worker initialization and file watching
- Added logs: every Tern process (windows, the session daemon, remote and web servers) keeps a log in ~/Library/Logs/Tern (%LOCALAPPDATA%\Tern\Logs on Windows, ~/.local/state/tern/logs on Linux), with crashes and their backtraces; STENCIL_LOG sets how much it records and STENCIL_TRACE records a profile to open in ui.perfetto.dev
- Added Open logs and app state and Open app data folder (palette, and Settings › Advanced › Diagnostics): the first opens the logs folder in the Files pane with a fresh snapshot of what Tern shows beside it, the second Tern's state folder
- Added animated focus stripe handoff between panes
- Added swipe-to-travel navigation for git repositories
- Added repository-aware Branches and Commits scopes to the command palette
- Added drag-and-drop support for branches and tags in the Refs view
- Added 'New Git Block' command for opening repository views
- Added AI-powered commit message generation to the git inspector
- Added git blocks (New git block, ⌥⌘G): a repository's commit graph, a commit inspector and diffs in a block, with staging and commits in the Files pane's Changes tab, branches and tags in its Refs tab, and a Git page in Preferences

### Changed

- Changed git graph rendering to correctly display merge commit rings and adjust connector lines
- Changed the font size to scale everything in and over panes, not just terminal text: context menus, file blocks' bars and rendered Markdown, the Files pane, git blocks, task-manager blocks, browser toolbars, pane headers, find, completions and quick look. The tab bar, status line, palette and settings keep their size; SQLite blocks keep their own font settings
- Changed lightbox to close when clicking on empty space of the top bar or on the frame surrounding a fitted image
- Changed eval tool UI layout: adjusted cell margins, gutter mark positioning, and prompt styling
- Changed SQLite browse default font to system font when no custom font is set
- Changed PC keybindings for recent switches to require Ctrl+Alt+Shift
- Updated git block toolbar and pane focus to support dynamic repository resolution
- Changed Files pane Refs tab to follow the active repository only while visible
- Updated dark‑theme editor background to use var(--l2) for ::after pseudo‑element
- Changed git block to focus on pointer down, bringing it to front
- Changed worktree opening to navigate the current git block in place, preserving back history
- Changed toolbar Back button visibility to reflect navigation history and show target repository name
- Updated dark theme visuals by reducing accent glows and tinting across palette, dialogs, and composer
- Updated Material::Solid description in the style picker to mention flat chrome in dark
- Added CSS rule to hide toolbar buttons with class 'gone' in the git graph view
- Removed ambient radial background in dark mode for the shell layer
- Disabled browser overlays while git dialogs or peeks are active
- Calmed the dark appearance: the palette, dialogs and omp's composer lost their accent glow and tinted edges, and surfaces step lighter as they rise
- Made the dark appearance's floating chrome flat in every material: the palette, dialogs and omp's composer are opaque, edged by hairlines, without blur
- Replaced the orange ring and glow around omp's composer while a turn runs with a comet that sweeps the composer's context line, in light and dark
- Made themed chrome stay in the theme's background family: the palette, popovers and cards are lighter steps of the background's own hue instead of the theme's card color (dark-celestial's blue, dark-synthwave's purple), and secondary text keeps only a hint of the theme's hue and reads more clearly
- Replaced the Files pane's "Can't show this folder" card with the pane sliding away: when the folder it follows is gone or can't be read, it slides out of the way and slides back once it follows one it can show

### Fixed

- Fixed PDF parsing head offset calculation to correctly locate xref subsection header
- Fixed websocket frame handling for 16-bit payload lengths
- Fixed a file block showing an image or other binary as garbled UTF-8 text when the file was empty or missing as it opened and was written afterwards (a screenshot a tool is about to save): the block now shows the image, or hex for other binary content
- Fixed a crash when the Files pane switched folders (closing a block, focusing a note, pinning a folder) right after the pointer rested on a closed folder
- Fixed the Files pane giving up its folder while a note was focused: it now keeps the folder it showed
- Fixed a picture in picture stuttering as it grows into focus (and shrinks back, pops out or docks): the motion now starts once its reflowed content is on screen instead of jumping past the time that took, focusing a long omp chat restyles a fraction of it, and re-wrapping text at a new width no longer shapes it again
- Fixed animations dropping every other frame on macOS when the display reports a shown frame a moment late: the frame now draws as soon as a buffer comes back instead of a refresh later

## 0.2.7

### Added

- Added New Window (⌘N); each window keeps its own sessions, and windows reopen at launch
- Added moving panes into another session from the picker, the pane menu, or by dropping them on a session
- Added session locks, which refuse to close a session, its tabs or blocks
- Added a close confirmation for sessions, tabs and windows with programs running (Settings: never, running programs, always); an agent counts as running only mid-turn
- Added notes attached to a session or a block (Session note, Block note in the palette)
- Added Hide side tabs, which tucks the vertical tab list into an edge strip that slides out on hover
- Added a setting to stay in the current session when clicking another session's tab
- Added a setting for where new agents open: a split, a new tab, or in place of a lone idle shell
- Added renaming remote hosts in Settings › Hosts, without reconnecting or re-trusting the key
- Added a Reduce motion setting (System, On, Off)
- Added copying tables as TSV and formulas as TeX, from a selection or the agent pane menu (Copy table, Copy TeX)
- Added a Renderer row in Preferences › Advanced showing the GPU adapter, with a warning when rendering falls back to software
- Added kinetic touchpad scrolling on Linux: scrolls coast on after the fingers lift
- Added right-click on task-manager blocks to open the pane menu, and a filter item in their menu
- Added a focus mark on the focused pane in headerless splits
- Added Settings… to the account popover, and the session switcher chord to the palette's Sessions footer
- Added a What's new note after an update: the first launch of a new version opens the release notes since the version you ran before

### Changed

- Side tabs carry the host, account, session, + and Files buttons instead of leaving them in an empty top bar
- Lowered idle CPU and GPU use: indicators animate in steps, open pickers and dialogs pause the dimmed backdrop, rendering and hit-testing redo only what changed, and minimized windows stop drawing on Windows
- VSync (`sync_to_display`) is on by default
- Panes start from a login environment instead of inheriting the daemon's (`NO_COLOR`, `CI`, `PAGER=cat` from the launching process)
- A vertical wheel scrolls wide tables sideways
- `tern <cmd> --help` and wrong calls print only that command's usage; failing to reach a daemon says to start Tern or run inside a Tern pane
- "Also attached here" names peers by key comment instead of fingerprint
- Linux builds no longer need OpenSSL, and glibc builds run on RHEL, Oracle and Rocky Linux 8 and later
- Running spinners follow the text color instead of the accent
- Composer context-meter icons sit above the line instead of across the border
- Shell-only items no longer appear in the pane menus of non-shell blocks

### Fixed

- Fixed omp live voice recording nothing on macOS: Tern now declares the privacy uses programs in it ask for (microphone, camera, system audio, speech recognition, AppleScript, local network, contacts, calendars, location, photos and more), so macOS prompts instead of refusing silently
- Fixed ⌘V with only an image on the clipboard doing nothing; omp now attaches the image
- Fixed session switches reverting while a file block was open
- Fixed `ls` splitting names with spaces into separate entries
- Fixed panes in nested splits shrinking to slivers; every pane keeps a minimum size
- Fixed the pane's directory staying stale after `cd dir && program` until the program exited
- Fixed installed fonts not being found by family name
- Fixed the slash menu staying open after a click outside it
- Fixed the Agents and Activity lists jumping back to the selection while scrolling
- Fixed long options in omp settings menus being cut off; they now wrap
- Fixed session info and other overlay text not being selectable
- Fixed agent panes jumping scroll position while long documents settle
- Fixed long agent transcripts going blank while jumping through them from the scrollbar's marks
- Fixed the scrollbar lighting marks the jump passes over instead of the one clicked
- Fixed long recent-activity summaries in the omp Agents hub preview wrapping over the rows below; truncated text now stays on one line with an ellipsis
- Fixed inline code in wrapped omp table cells overlapping the lines around it and the row dividers

## 0.2.6

### Added

- Added Open on Mermaid diagrams in file blocks and omp transcripts, showing them in the lightbox with sharp pan and zoom
- Added Copy Image and Copy Mermaid Source to the right-click menu of rendered Mermaid diagrams
- Added Copy to the Markdown block handle menu, to right-click on a rendered block, and to the pane menu over omp transcript Markdown
- Added an Overscroll switch under Settings › Terminal › Scrolling (`overscroll` in settings.json, on by default) to turn off elastic rubber-band scrolling
- Added mouse back button support to leave omp's subagent view; side buttons are passed to programs that track the mouse
- Added support for `IdentityAgent` and `IdentityFile` from `~/.ssh/config` for remote hosts, so agents like Secretive work

### Changed

- Running indicators (tabs, spinners, tools) now share one theme-aware live color, while bell, waiting and inbox marks use the theme accent
- The Add Host dialog and Settings › Hosts now explain that pairing needs `tern remote serve` with UDP port 8376 reachable (tailnet works, SSH tunnels do not)
- `tern serve` now points users at `tern remote serve` for remote connections
- Blur is now an on/off switch on Windows
- ⌘ and Super key combos Tern does not bind are now sent to programs using the kitty keyboard protocol, so omp receives them

### Fixed

- Fixed the omp todo popover not scrolling with the mouse wheel
- Fixed hidden thinking blocks still showing a collapsed "thinking" row
- Fixed high CPU usage while moving the mouse and while processes update
- Fixed Tern crashing on Linux when an agent opened a browser block in containers or on hosts that restrict user namespaces
- Fixed `WEBKIT_DISABLE_COMPOSITING_MODE` and `WEBKIT_DISABLE_DMABUF_RENDERER` having no effect with WPE WebKit on Linux
- Fixed browser blocks going silently blank on Linux when the web process crashed; they now report the failure
- Fixed the Markdown editor's right-click menu staying open and reopening on every click
- Fixed the caret getting stuck on empty list items and quotes in the Markdown editor
- Fixed selection near nested blocks, at soft-wrapped line ends, and copied list markers landing on their own line
- Fixed the islands file tree not lining up with pane cards

## 0.2.5

### Added

- Added PowerShell shell integration (pwsh and Windows PowerShell), so the files pane follows `cd` and command marks work on Windows
- Added a `swap_ctrl_cmd` setting and a Modifier section in keyboard preferences on macOS for systems where Ctrl and ⌘ are swapped (e.g. via Karabiner), alongside the Option-as-Alt choice
- Added opening relative and home-relative file paths (e.g. `docs/a.md:12`, `~/x`) from links in surfaces, resolved against the pane's working directory, with an error toast when the file doesn't exist
- Added a crash log at `%LOCALAPPDATA%\Tern\crash.log` and error dialogs for window launches that previously failed silently on Windows

### Fixed

- Fixed kitty graphics protocol images never being drawn, leaving blank space locally and over ssh
- Fixed Return in the command palette and settings search interrupting IME composition before it committed
- Fixed material and blur settings doing nothing on Windows 10
- Fixed Alt+numpad codes typing nothing and triggering Alt+digit shortcuts on Windows
- Fixed crashes on Windows caused by other apps' copies of `dxcompiler.dll`
- Fixed file paths showing a `\\?\` prefix and mismatching on Windows
- Fixed crashes when closing a focused web page with Ctrl+Shift+W and other web view teardown issues on Windows
- Fixed offscreen web views creating GL contexts on Linux
- Fixed command lenses not applying in remote panes and in panes restored from the session daemon until reopened
- Fixed Tern opening an invisible window on every launch after being closed while minimized on Windows
- Fixed restarting after an update opening more than one window
- Fixed the tok/s readout overlapping the send/stop button in the omp chat composer
- Fixed high idle CPU usage from background threads spinning while waiting

## 0.2.4

### Added

- Added task-manager blocks (New task-manager block): a live process table with CPU, memory and GPU usage, sorting, tree view, filter, row copy and quit/force-quit with confirmation
- Added Bun, Deno, Ruby and Java icons for blocks running those runtimes
- Added Security and Pasting settings: Allow/Ask/Never for programs copying to the clipboard and for program (OSC 8) links, a Program notifications toggle, and confirmation or sanitizing of risky and large pastes
- Added `notification_filters` in settings.json to drop matching program notifications
- Added a Restart Tern command to the command palette
- Added spelling suggestions to the right-click menu for misspelled words in the composer
- Added browser blocks on Linux, using WPE WebKit or WebKitGTK
- Added Ctrl word moves, word deletes, select-all and Shift selection keys in the composer on Windows and Linux
- Added native drawing of the multiline prompt frame on the input line

### Changed

- New tabs and sessions open as tabs in the current window on Linux instead of separate windows
- Box-drawing characters draw as exact vector strokes, so borders join cleanly without gaps or overlaps
- Consecutive agent thoughts collapse into one block showing their total time
- Window decorations follow the compositor's preference on Linux
- Toasts size to their text instead of a clipped half-width row

### Fixed

- Fixed restarting to update starting more than one Tern on Windows
- Fixed programs that read pasted data (bracketed paste events) getting a clipboard permission error
- Fixed Tern hanging when clicking below the output of a collapsed tool block
- Fixed tail-clamped tool output not painting the lines it shows
- Fixed picker meters replaying their fill animation on every update
- Fixed the session daemon lingering after its socket was removed

## 0.2.3

### Added

- Added a Smooth scrolling setting (Settings → Terminal → Scrolling, on by default) that scrolls the terminal by pixels and eases mouse-wheel steps; Reduce Motion keeps whole-row scrolling
- Added a Font setting in Settings → Appearance to choose the terminal grid's font family, with fallbacks and a notice when a family isn't installed
- Added color emoji, COLR and OpenType SVG glyph rendering and system font fallback on Linux
- Added Windows file associations, registered on launch and cleaned up across updates

### Changed

- Changed the working indicator to a continuously rotating animation that is easier to see
- Changed the default shell to your login shell (from `$SHELL` or your account entry), with correct session resume for fish and PowerShell
- Changed new windows to open in the shell's current directory when launched from a terminal and in your home folder otherwise, including the first tab on Windows
- Changed labels and key chords in Settings to match your platform ("this PC" on Windows and Linux)

### Fixed

- Fixed Tern showing the wrong version number in the update view
- Fixed erased cells filling with opaque black instead of the background on Windows, e.g. with PSReadLine
- Fixed hovering a folder in the Files pane showing an invalid name error on Windows
- Fixed the command palette list jumping around when scrolling with the mouse wheel
- Fixed the theme preview in Settings → Appearance getting stuck after moving the pointer from one theme to another
- Fixed the settings sheet changing size with the view zoom and switch knobs rendering blurry
- Fixed Tern rendering incorrectly on Linux GPUs that only support OpenGL ES 3.2
- Fixed Tern hanging when the Secret Service keyring doesn't respond on Linux
- Fixed deleted saved credentials reappearing when the system keyring was temporarily unavailable

## 0.2.2

### Added

- Added shortcut presets in Settings › Keyboard with the real Ghostty, kitty, cmux and tmux defaults
- Added tmux-style prefix chords, set under Settings › Keyboard › Prefix (`keymap_prefix`)
- Added General › Links preferences to open links with a plain click or ⌘-click, and to open web links in Tern or the default browser (⌥ opens the other)
- Added link items to the pane right-click menu: open the file, open the link in Tern or the browser, and copy the link or path
- Added a hand pointer over clickable URLs in terminal cells

### Changed

- Links in terminal output and omp chat now open on a single click by default
- VSync is now off by default, and its settings key is renamed to `sync_to_display`
- Removed the New Window command and its shortcuts, including ⌃↩
- Long omp transcripts and rich content now render and scroll much faster, with off-screen content skipped and images kept cached while scrolled away

### Fixed

- Fixed typing lagging by seconds on macOS when the GPU held onto frames
- Fixed Tern freezing when a program in a pane stopped reading its input
- Fixed panes stopping to redraw when a program left a synchronized update unfinished
- Fixed wide code blocks, tables and diagrams in omp chat not scrolling horizontally
- Fixed garbled host names on macOS by showing the Sharing name instead
- Fixed the omp settings sheet clipping its controls and long labels overflowing
- Fixed sign-in failing when the system keychain is unavailable by falling back to an owner-only file

## 0.2.1

### Added

- Added a "New tabs and splits open" setting under Preferences › General to choose whether ⌘T, ⌘D and ⇧⌘D open a shell or an agent

### Changed

- Themes ported from known schemes (GitHub, Nord, Catppuccin, …) now use the scheme's real terminal background, foreground and ANSI colors instead of an accent-tinted wash

### Fixed

- Fixed the account avatar not showing your profile picture for accounts signed in before pictures were supported
- Fixed the account avatar's hover background being off-center

## 0.2.0

### Added

- Added your Stencil account's profile picture to the sign-in screen and the tab bar
- Added Go to Stencil and Sign out to the host popover while signed in
- Added a Composer setting to show omp's composer as plain text or rendered Markdown
- Added compaction points and the full context window size to the context meter in omp chats, with the percentage shown on hover

### Changed

- Pane headers now default to Never
- Screenshots now frame the window on a gradient in the theme's colours with a soft shadow instead of a plain white background
- omp's working indicator is now the animated Stencil mark
- omp's composer and its progress tint now follow the theme's accent instead of a fixed purple
- Pickers such as `/resume` are slimmer, drop their title and scope toggle, and fit narrow panes
- `tern help` is reorganized into grouped, coloured sections

### Fixed

- Fixed shell aliases and other `~/.zshenv` settings missing in zsh panes
- Fixed `clear` leaving scrollback visible and lens blocks stopping after it
- Fixed Copy from the right-click menu not copying text selected in omp's composer
- Fixed the host popover flickering and losing hover while panes below it update
- Fixed Tern failing to start on clean Windows installs missing VCRUNTIME140.dll

## 0.1.2

### Added

- Added Preferences › Panes › Pane headers (never, split, always), showing each pane's title with split, float, zoom and close buttons
- Added editing shortcuts in Preferences › Keyboard: remove a chord, record a new one, reset a row, or Restore all defaults
- Added native text selection and editing in omp's chat composer (⇧/⌥/⌘ arrows, drag, ⌘A/⌘C/⌘X), toggled by the Native composer editing setting
- Added a zoomable lightbox for chat images and attachments, with pan, fit or actual size, and gallery stepping
- Added a prompt minimap on the chat scrollbar: ticks for each prompt, named on hover, jumping to it on click
- Added faster scrollback scrolling with ⌥ held on the wheel
- Added a tab context menu, and closing tabs with a middle click
- Added attaching files by dropping them onto a chat pane
- Added an effort picker for omp's thinking level
- Added a full-page view for omp's esc-esc rewind, showing dropped turns and forks
- Added chat images surviving a window restart or pane restore

### Changed

- Removed the Classic, Edge and Strip layouts; settings using them fall back to Tiles
- The command palette lists every pane (with its tab and unseen-alert dot) instead of tabs and blocks
- Clear is now the default material, with a 56pt blur
- Unfocused panes fold omp's composer to a single caption row with the session name
- The "N lines below" pill is restyled and folds to a round arrow when idle
- Reader and Spine transcripts scroll under the composer dock and fade out there
- Console shows thinking in full while it streams, then folds it away
- omp's idle recap is drawn like a thought instead of a dim line
- Panes are named after the program running in them even when a window attaches after it started
- Shortcuts match by physical key, so ⌃⇧digits work on Turkish and ⌘digits on AZERTY layouts
- On Windows and Linux, plain Ctrl chords go to the program (Ctrl+C interrupts); Tern's shortcuts move to Ctrl+Shift, with copy/paste on Ctrl+Shift+C/V
- `tern.exe` no longer opens a console window on Windows; typing `tern` in a shell runs the new `tern.com` launcher
- Notification toasts can be clicked to act on them

### Fixed

- Fixed omp tool output expanding or collapsing at random while resizing, and cutting off lines of tools below
- Fixed Reader and Spine transcripts flickering and remounting blocks while scrolling
- Fixed the transcript lurching while resizing a tail-locked pane
- Fixed the Ask sheet's scrollbar running through its rounded corners
- Fixed context meter colours not matching their legend in omp's /context view
- Fixed `clear` letting old output scroll back above the prompt, and not clearing the pane in other windows attached to the daemon
- Fixed the PiP owner ring staying stuck on a pane after the PiP was docked or closed
- Fixed omp chat input not reaching omp on Windows
- Fixed git helper processes flashing console windows on Windows
- Fixed panes opened from a window or daemon started inside a Tern pane inheriting its lens and completion settings

## 0.1.1

### Added

- Added the first beta of Tern, a GPU-rendered terminal with tabs, windows and split panes (Split right, Split down, Move pane, Even out splits, Zoom block)
- Added persistent sessions served by a background daemon, so shells survive closing the window, with Restart shell and Close session commands
- Added the `tern` CLI to script sessions: `tern ls`, `tern new`, `tern new-tab`, `tern open`, `tern run`, `tern send`, `tern kill`
- Added remote hosts: connect to other machines (including over Tailscale) and run sessions there from the same window
- Added shell integration with prompt marks: Jump to previous/next prompt, per-command blocks, and a native prompt with native shell completion
- Added command output lenses that render known command output as rich, interactive views
- Added horizontal or vertical tabs, Peek at tabs, Mission Control, Tidy tab title and a sidebar with a Files tree
- Added built-in file viewing and editing with Markdown rendering (Toggle Markdown source), diffs with Next/Previous change, and Revert to saved
- Added picture-in-picture panes for browser pages, files and notes (Open URL in picture in picture, Open URL in split, New note)
- Added agent blocks alongside shell blocks (New agent block) with Fold tool calls
- Added Find in scrollback, Open scrollback in editor, Copy on select, clickable file paths and links, and Quick Look previews
- Added a command palette and fully remappable keybindings
- Added Settings pages for appearance, keyboard, prompt and hosts, with live Reload settings from settings.json
- Added bundled themes with a theme picker, light/dark/system appearance, Automatic contrast correction and Use program colors
- Added glass window translucency and configurable window chrome
- Added font size zoom (Increase, Decrease, Reset font size) and a Screenshot command
- Added automatic updates with Check for updates and Restart to update
- Added Stencil sign-in to unlock the beta, with Sign out of Stencil
- Added moving Tern into the Applications folder on first launch on macOS
