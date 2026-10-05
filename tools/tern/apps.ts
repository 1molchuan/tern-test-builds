// Tern and Ghostty set up alike for tools/tern/window-bench.ts and tools/tern/race-video.ts:
// Tern's baked profile (crates/tern/src/profile.rs), opaque, which Ghostty copies: SF Mono 13,
// 10 pt padding, +calt +liga, a blinking block cursor, the same scrollback rows, and programs
// kept from the clipboard and from desktop notifications.

/** Tern's settings.json: defaults, opaque, `scrollback` rows, and nothing outside the window. */
export const ternSettings = (scrollback: number) => ({
   opacity: 100,
   blur: 0,
   scrollback_lines: scrollback,
   clipboard_write: 'deny',
   notifications: false,
   auto_update: false,
   ask_to_move: false,
   reconnect_hosts: false,
});

/** Ghostty's flags for the same setup on Tern's grid (`rows cols`), none of the user's config. */
export function ghosttyFlags(scrollback: number, grid: string) {
   const [rows, cols] = grid.split(' ');
   return [
      '--config-default-files=false',
      '--window-save-state=never',
      '--confirm-close-surface=false',
      '--quit-after-last-window-closed=true',
      '--auto-update=off',
      '--resize-overlay=never',
      '--font-family=SF Mono',
      '--font-size=13',
      '--font-feature=+calt',
      '--font-feature=+liga',
      '--window-padding-x=10',
      '--window-padding-y=10',
      '--cursor-style=block',
      '--cursor-style-blink=true',
      '--bold-color=bright',
      `--window-width=${cols}`,
      `--window-height=${rows}`,
      `--scrollback-limit-lines=${scrollback}`,
      '--scrollback-limit-bytes=unlimited',
      '--clipboard-read=deny',
      '--clipboard-write=deny',
      '--desktop-notifications=false',
      // A tty that looks like a password prompt would take the system's secure input and draw
      // an animated lock, which Tern has no counterpart of.
      '--macos-auto-secure-input=false',
   ];
}
