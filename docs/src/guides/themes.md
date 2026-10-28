# Custom Themes

Tern uses omp's themes, and you can add your own as JSON files in omp's
theme format. Each theme is either light or dark, and Tern picks one of each:
the dark theme when the window is dark and the light one when it is light
(Settings › Appearance › Appearance). Add a theme, then choose it with **Change
theme…** (⌃⌘T on macOS, Ctrl+Shift+M elsewhere) or in Settings › Appearance ›
Theme.

```json
{
	"terminal": {
		"background": "#1d2021",
		"foreground": "#ebdbb2"
	},
	"colors": {
		"accent": "#fe8019"
	}
}
```

Save this as `<config>/themes/campfire.json` and a dark theme called
`campfire` appears in the picker.

## Where themes live

| Folder | Read when |
| --- | --- |
| `<config>/themes/` (Tern's own, beside `settings.json`) | Always. |
| `Documents/Themes` in Tern's app storage, beside `Plugins` (on iOS, the Files app's On My iPhone or iPad › Tern › Themes) | On iOS and Android, in place of `<config>/themes/`. |
| omp's `themes/`: `~/.omp/agent/themes/`, or `~/.omp/profiles/<name>/agent/themes/` for a named omp profile | omp is set up on this machine. |

`<config>` is Tern's configuration directory
([Directories](../concepts/packages.md#directories)); Settings › Advanced
shows both folders. Tern doesn't create its `themes` folder, so make it
before you add the first theme.

A phone or tablet connected to a host reads themes from its own folder, not
the host's. To use a theme there that lives on your computer, copy its file
into the `Themes` folder in the Files app.

- **Names.** A file's name without `.json` is the theme's name. A file
  named after a built-in theme (`titanium.json`) is skipped, as it is in
  omp. When both folders have a file with the same name, Tern uses the one in
  its own folder.
- **Live edits.** Tern watches both folders. A new, changed or deleted file
  shows up within about a second, so you can edit a theme while it is
  showing.
- **Broken files.** A file Tern can't parse is left out of the picker: one
  that isn't valid JSON, has a section that isn't an object, or has an `ansi`
  list that isn't exactly 16 entries long. The
  [log](debugging.md#log-files) gives the line and column of the error.
- **Choosing.** Picking a theme in Tern saves it in `settings.json`
  (`theme_dark` or `theme_light`). Until you pick one, Tern follows the
  `theme.dark` and `theme.light` settings in omp's `config.yml`, which may
  name a theme from either folder. Settings › Appearance › **Follow omp**
  clears your picks so Tern follows omp again.

## The format

A theme is a JSON object, and every part of it is optional:

| Key | Holds |
| --- | --- |
| `vars` | Named colors that the other sections can refer to. |
| `colors` | omp's color tokens (`accent`, `success`, `muted`, `syntaxString`, …). |
| `export` | omp's HTML export colors: `pageBg`, `cardBg`. |
| `terminal` | The terminal the theme is made for: `background`, `foreground`, `chrome`, `widget` and the 16-color `ansi` list. |
| `$schema` | Ignored by Tern; editors use it for completion. |

omp only loads a theme whose `colors` has every one of its tokens; Tern
reads a few of them and works out the rest itself. A file that omp accepts
looks the same in both. If you only need the theme in Tern, a `terminal`
section, perhaps with an `accent`, is enough. To check a theme against
omp's schema in your editor, add
`"$schema": "https://raw.githubusercontent.com/can1357/oh-my-pi/main/packages/coding-agent/theme-schema.json"`.

### Color values

Each value in `vars`, `colors`, `export` and `terminal` is one of these:

| Value | Means |
| --- | --- |
| `"#rrggbb"` or `"#rgb"` | That color. Alpha digits (`#rrggbbaa`) are ignored. |
| A number, `0`–`255` | That entry of the xterm 256-color table. |
| `"name"` or `"$name"` | The var called `name`, or the `colors` token of that name. A chain of up to 8 names is followed. |
| `""` | Unset: Tern uses its own color, the same as leaving the key out. |

A value Tern can't resolve, such as a misspelled name, counts as unset.

### What Tern reads

| Key | Tern uses it for | When it is missing |
| --- | --- | --- |
| `terminal.background` | The terminal background. A theme is dark when its background is dark. | `export.pageBg`, then `colors.statusLineBg`, else a near-black. |
| `terminal.foreground` | Text that programs don't color. | `colors.text`, else a neutral of the background's hue. |
| `terminal.chrome` | The sidebar, tab bar and title bar. | A step darker than the background. |
| `terminal.widget` | Raised rows and buttons. | `export.cardBg` when its lightness is close to the background's, otherwise a blend of the background and text. |
| `terminal.ansi` | ANSI colors 0–15, all 16 in order. | Tern makes them from the theme's other colors. |
| `colors.accent` | Selection, focus, the cursor and highlighted controls. | `colors.borderAccent`, else the text color. |
| `colors.borderAccent`, `colors.border` | The second color in the accent gradient. | The accent. |
| `colors.success`, `colors.error`, `colors.warning` | Done, failed and warning marks; also ANSI green, red and yellow when there is no `ansi` list. | The text color. |
| `colors.muted`, `colors.dim` | Secondary and faint interface text; `dim` is also ANSI bright black. | Blends of the text and background. |
| Every other text token in `colors` (`mdHeading`, `mdLink`, `mdCode`, `mdQuote`, `syntaxKeyword`, `toolDiffAdded`, `toolTitle`, `thinkingText`, `statusLineModel`, …) | What omp colors with it, in omp's chats and other native views in panes: headings, links, quotes, highlighted code, diffs, tool titles. | Tern's own color for that kind of text. |

The other tokens ending in `Bg` (`userMessageBg`, `toolErrorBg`, …) are
ignored: cards and selections keep Tern's fills.

Tern ignores an `ansi` list unless all 16 entries are colors it can resolve.
Without one, it builds the table: red, green and yellow come from `error`,
`success` and `warning` when their hues fit, and blue, magenta and cyan from
the theme's colors closest to those hues. The bright colors are lighter
versions of the normal ones. Tern looks for those hues among every color in
`vars` and `colors`, except tokens ending in `Bg`. The same colors supply
the theme's orange, which marks running work.

Programs see the theme too: a program that asks the terminal for its colors
(OSC 4, 10, 11 and 12) gets the theme's ANSI colors, background, foreground
and cursor.

### Legibility

Tern changes colors that would be hard to read on the background:

- Terminal text gets at least 4.5:1 contrast.
- ANSI colors get at least 3:1. Black on a dark theme and white on a light
  one are left alone, since programs use them as fills.
- The accent gets at least 3:1, and secondary interface text at least 4.5:1
  on every surface it sits on.
- The token colors omp's chats use get at least 4.5:1 on the background,
  code blocks and popovers; comments, borders, separators, `muted` and `dim`
  get 3:1.

A color that is already clear enough stays as you wrote it. One that isn't is
made lighter or darker in its own hue until it reads, so a very dim color in
your file can look brighter in Tern.

## A full example

A Tern-only theme with its own ANSI table, using vars to name the palette
once:

```json
{
	"vars": {
		"ink": "#1f2328",
		"paper": "#fbf8f1",
		"sand": "#efe9dc",
		"rust": "#b0412e",
		"moss": "#4d7a35",
		"ochre": "#9a6a00",
		"sea": "#2f5f9e",
		"plum": "#8a3f8f",
		"teal": "#1f7a7a"
	},
	"colors": {
		"accent": "sea",
		"borderAccent": "teal",
		"success": "moss",
		"error": "rust",
		"warning": "ochre",
		"muted": "#6b6459",
		"dim": "#9b9385"
	},
	"terminal": {
		"background": "paper",
		"foreground": "ink",
		"chrome": "sand",
		"ansi": [
			"ink", "rust", "moss", "ochre", "sea", "plum", "teal", "#d8d2c4",
			"#6b6459", "#c4513c", "#5e9142", "#b07d0a", "#3d72b8", "#a04ea6", "#2a9090", "paper"
		]
	}
}
```

## See also

- [Chrome and Styling](chrome.md): restyle Tern's window from a plugin with
  CSS.
- [CSS Variables](../styles/variables.md): the theme colors a view's CSS can
  use.
