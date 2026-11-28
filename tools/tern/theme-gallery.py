#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["pillow"]
# ///
"""Render Tern themes across the app's surfaces as contact sheets, each with a contrast audit.

For every THEME, plays a fixed set of scenarios on a headless `tern shot` (settings, omp chats
focused and not, an edit's diff, the agent hub, the terminal's ANSI colors, lenses, review,
palette, Markdown, code, a database and its plot, a notebook, a board, Carly, banners) with that
theme in its own appearance, and joins the shots into OUT/THEME.png. Each panel is the first shot
of a golden in crates/tern/goldens (the gallery follows them), with the theme set after its first
`ready`.

The themes come from omp's theme data in the pi checkout (`--pi`, default `OMP_SRC` or
/work/pi), bundled by tools/tern/omp-themes.ts and handed to Tern through `TERN_THEMES`: edit
`packages/tui/src/theme/data/*.json` there and render again, no rebuild. `--vendored` starts from
the ones compiled into the binary instead; `--theme-file FILE` (a theme in omp's format) replaces
the theme of its `name`, or joins them. Style sheets are read from the checkout (`tern shot
--css`), so CSS edits show too.

The audit (OUT/THEME.txt, and printed) checks the colors Tern resolves for the theme (`tern
themes`) against Apple's Sufficient Contrast criteria: 4.5:1 for text, 3:1 for marks. It names
every color the theme authored that Tern had to relight to read, and lists the theme's hues in
Oklch with Apple's dark or light system colors beside them, to spot dull or washed-out ones.

    tools/tern/theme-gallery.py titanium dark-nord
    tools/tern/theme-gallery.py --all --jobs 8
    tools/tern/theme-gallery.py light --only omp-chat,file-code --scale 2
    tools/tern/theme-gallery.py dark-gruvbox --audit-only
    tools/tern/theme-gallery.py mine --theme-file ~/.omp/agent/themes/mine.json
"""

from __future__ import annotations

import argparse
import json
import math
import os
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[2]
TERN_DIR = ROOT / "crates" / "tern"
GOLDENS = TERN_DIR / "goldens"

# The terminal's 16 colors as text, then as backgrounds, then the attributes on the default
# text (a scenario string takes `\\` for a backslash).
ANSI_RUN = (
	r"clear; for i in 0 1 2 3 4 5 6 7; do printf '\\033[3%sm normal %s \\033[9%sm bright %s "
	r"\\033[0m \\033[4%sm  bg  \\033[10%sm  bright bg  \\033[0m\\n' $i $i $i $i $i $i; done; "
	r"printf '\\033[1mbold\\033[0m \\033[2mdim\\033[0m \\033[3mitalic\\033[0m "
	r"\\033[4munderline\\033[0m \\033[7minverse\\033[0m \\033[9mstrike\\033[0m\\n'"
)

# (panel, golden): the golden's steps up to its first shot. `ansi` is the gallery's own.
PANELS = [
	("prefs-appearance", "prefs-appearance"),
	("omp-chat", "omp-chat"),
	("omp-chat-console", "omp-chat-console"),
	("omp-tool-edit", "omp-tool-edit"),
	("omp-unfocused", "omp-composer-folded"),
	("omp-agent-hub", "omp-panel-agent-hub"),
	("ansi", None),
	("terminal-tiles", "layout-tiles"),
	("lens-git-status", "lens-git-status"),
	("git-review", "git-review"),
	("palette", "palette"),
	("file-md-rendered", "file-md-rendered"),
	("file-code", "file-code"),
	("sqlite-browse", "sqlite-browse-grid"),
	("sqlite-plot", "sqlite-plot"),
	("notebook", "notebook"),
	("board", "board"),
	("carly", "carly"),
	("banners", "banners"),
	("inbox", "inbox"),
]


def scenario(panel: str, golden: str | None, theme: str, appearance: str) -> str:
	"""The panel's scenario: the golden's steps to its first shot, the theme set after `ready`."""
	if golden is None:
		steps = ["size 1100 560", "ready", f'run "{ANSI_RUN}"', "wait 300", "shot x"]
	else:
		steps = []
		for line in (GOLDENS / f"{golden}.txt").read_text().splitlines():
			word = line.strip()
			# The appearance gallery previews another theme over the one shown.
			if not word or word.startswith("#") or word.startswith("prefs preview"):
				continue
			steps.append(line)
			if word.startswith("shot "):
				break
	out, themed = [], False
	for line in steps:
		if line.strip().startswith("shot "):
			out.append(f"shot {panel}")
			break
		out.append(line)
		if line.strip() == "ready" and not themed:
			out.append(f"theme {appearance} {theme}")
			themed = True
	return "\n".join(out) + "\n"


# ---------- color math (WCAG 2 contrast, Oklch)


def hex_rgb(s: str) -> tuple[int, int, int]:
	s = s.lstrip("#")
	if len(s) in (3, 4):
		s = "".join(c * 2 for c in s[:3])
	return int(s[0:2], 16), int(s[2:4], 16), int(s[4:6], 16)


def to_linear(c: float) -> float:
	return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def luminance(rgb: tuple[int, int, int]) -> float:
	r, g, b = (to_linear(x / 255) for x in rgb)
	return 0.2126 * r + 0.7152 * g + 0.0722 * b


def contrast(a: tuple[int, int, int], b: tuple[int, int, int]) -> float:
	x, y = luminance(a), luminance(b)
	return (max(x, y) + 0.05) / (min(x, y) + 0.05)


def oklch(rgb: tuple[int, int, int]) -> tuple[float, float, float]:
	r, g, b = (to_linear(x / 255) for x in rgb)
	l_ = math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b)
	m_ = math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b)
	s_ = math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b)
	L = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_
	a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_
	bb = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_
	return L, math.hypot(a, bb), math.degrees(math.atan2(bb, a)) % 360


def over(fg: tuple[int, int, int], bg: tuple[int, int, int], alpha: float) -> tuple[int, int, int]:
	return tuple(round(f * alpha + b * (1 - alpha)) for f, b in zip(fg, bg))


def from_oklch(lightness: float, c: float, h: float) -> tuple[int, int, int]:
	"""sRGB bytes of an Oklch color, chroma reduced until it fits (CSS Color 4, simplified)."""

	def rgb(chroma: float) -> list[float]:
		a, b = chroma * math.cos(math.radians(h)), chroma * math.sin(math.radians(h))
		l_, m_, s_ = (
			(lightness + 0.3963377774 * a + 0.2158037573 * b) ** 3,
			(lightness - 0.1055613458 * a - 0.0638541728 * b) ** 3,
			(lightness - 0.0894841775 * a - 1.2914855480 * b) ** 3,
		)
		lin = [
			4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
			-1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
			-0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_,
		]
		return lin

	lo, hi = 0.0, c
	if any(not -1e-6 <= v <= 1 + 1e-6 for v in rgb(c)):
		while hi - lo > 1e-4:
			mid = (lo + hi) / 2
			if all(-1e-6 <= v <= 1 + 1e-6 for v in rgb(mid)):
				lo = mid
			else:
				hi = mid
		c = lo

	def enc(v: float) -> int:
		v = min(max(v, 0.0), 1.0)
		v = v * 12.92 if v <= 0.0031308 else 1.055 * v ** (1 / 2.4) - 0.055
		return round(v * 255)

	return tuple(enc(v) for v in rgb(c))


# ---------- the audit

ANSI_NAMES = [
	"black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
	"bright black", "bright red", "bright green", "bright yellow", "bright blue",
	"bright magenta", "bright cyan", "bright white",
]  # fmt: skip

# omp's tokens that draw hairlines and separators, not text: 3:1 is theirs where Tern draws
# them, and a subtler authored value is the theme's choice for omp's own boxes.
OMP_MARKS = {
	"mdHr", "border", "borderAccent", "borderMuted", "mdCodeBlockBorder", "mdQuoteBorder",
	"statusLineSep",
}  # fmt: skip

# Apple's system colors (iOS and macOS), dark and light appearance.
APPLE = {
	True: {"red": "#ff453a", "orange": "#ff9f0a", "yellow": "#ffd60a", "green": "#30d158",
		"cyan": "#64d2ff", "blue": "#0a84ff", "purple": "#bf5af2"},
	False: {"red": "#ff3b30", "orange": "#ff9500", "yellow": "#ffcc00", "green": "#34c759",
		"cyan": "#32ade6", "blue": "#007aff", "purple": "#af52de"},
}  # fmt: skip

# Below this Oklch chroma a hue reads as tinted gray.
DULL = 0.08


def resolve(theme: dict, value, depth: int = 0) -> tuple[int, int, int] | None:
	"""An omp theme value as a color, as Tern resolves it (`Json::resolve`): `#hex`, a 256-color
	index, or a var or token name; `None` for "" and anything unresolvable."""
	if depth > 8 or value is None or isinstance(value, bool):
		return None
	if isinstance(value, int):
		return xterm256(value) if 0 <= value <= 255 else None
	if isinstance(value, str) and value.startswith("#"):
		return hex_rgb(value)
	if isinstance(value, str) and value:
		name = value.removeprefix("$")
		nxt = theme.get("vars", {}).get(name, theme.get("colors", {}).get(name))
		return resolve(theme, nxt, depth + 1)
	return None


def xterm256(i: int) -> tuple[int, int, int]:
	base = [0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xC0C0C0,
		0x808080, 0xFF0000, 0x00FF00, 0xFFFF00, 0x0000FF, 0xFF00FF, 0x00FFFF, 0xFFFFFF]  # fmt: skip
	if i < 16:
		return base[i] >> 16, (base[i] >> 8) & 255, base[i] & 255
	if i < 232:
		cube, n = [0, 95, 135, 175, 215, 255], i - 16
		return cube[n // 36], cube[n // 6 % 6], cube[n % 6]
	return (8 + (i - 232) * 10,) * 3


def audit(name: str, dark: bool, tokens: dict[str, str], authored: dict) -> tuple[list[str], int]:
	"""The audit's lines for one theme and its count of failures."""
	t = {k: hex_rgb(v) for k, v in tokens.items() if v.startswith("#")}
	bg, page, pop = t["--tv-bg"], t["--tn-page"], t["--tn-pop"]
	fails: list[str] = []

	def need(label: str, fg, on, minimum: float, on_label: str = "background") -> None:
		ratio = contrast(fg, on)
		if ratio < minimum:
			fails.append(f"  {ratio:5.2f} < {minimum:g}  {label} on the {on_label}")

	need("terminal text", t["--tv-fg"], bg, 4.5)
	text_ansi = [1, 2, 3, 4, 5, 6, 8, 9, 10, 11, 12, 13, 14] + ([7, 15] if dark else [0])
	for i in text_ansi:
		need(f"ANSI {ANSI_NAMES[i]} {tokens[f'--ansi{i}']}", t[f"--ansi{i}"], bg, 4.5)
	# The grid's selection (themes.css --tv-sel): the accent at 34% in the dark, a pale tint of
	# its hue in the light.
	if dark:
		selection = over(t["--tn-sel"], bg, 0.34)
	else:
		_, c, h = oklch(t["--tn-sel"])
		selection = from_oklch(0.83, max(0.045, min(c, 0.11)), h)
	need("selected terminal text", t["--tv-fg"], selection, 4.5, "selection")
	for on_label, on in [("panel", bg), ("page", page), ("popover", pop)]:
		for tier in ["--t1", "--t2", "--t3"]:
			need(f"chrome text {tier}", t[tier], on, 4.5, on_label)
	need("accent text --accent-ink", t["--accent-ink"], bg, 4.5)
	need("white on --accent-fill", (255, 255, 255), t["--accent-fill"], 4.5, "accent fill")
	# The app's style sheets set these as text colors too, not only on dots and fills.
	for ink in ["--accent", "--ok", "--bad", "--warn", "--live"]:
		need(f"{ink} {tokens[ink]}", t[ink], bg, 4.5)
	need("cursor --tv-cur", t["--tv-cur"], bg, 3.0)
	for key, rgb in t.items():
		if key.startswith("--omp-"):
			token = key.removeprefix("--omp-")
			need(f"omp {token} {tokens[key]}", rgb, bg, 3.0 if token in OMP_MARKS else 4.5)

	lines = [f"{name} ({'dark' if dark else 'light'})"]
	lines.append(f"Apple contrast: {len(fails)} failing" + (":" if fails else ""))
	lines += fails

	# Authored colors Tern relit to read: the theme's own value fails where it draws.
	relit = []
	term_ansi = (authored.get("terminal") or {}).get("ansi") or []
	for i, value in enumerate(term_ansi):
		own = resolve(authored, value)
		if own and own != t[f"--ansi{i}"]:
			relit.append(f"  ANSI {ANSI_NAMES[i]}: {fmt(own)} → {tokens[f'--ansi{i}']}")
	for key, value in (authored.get("colors") or {}).items():
		own = resolve(authored, value)
		shown = t.get(f"--omp-{key}")
		if own and shown and own != shown and key not in OMP_MARKS:
			relit.append(f"  omp {key}: {fmt(own)} → {tokens[f'--omp-{key}']}")
	lines.append(f"Relit by Tern (the authored color fails): {len(relit)}" + (":" if relit else ""))
	lines += relit

	# Hues against Apple's system colors of the appearance: L lightness, C chroma.
	lines.append(f"Hues (Oklch L/C; dull below C {DULL}):")
	rows = [("accent", "--accent"), ("ok", "--ok"), ("bad", "--bad"), ("warn", "--warn"),
		("live", "--live")] + [(ANSI_NAMES[i], f"--ansi{i}") for i in range(1, 7)]  # fmt: skip
	for label, key in rows:
		L, C, H = oklch(t[key])
		flag = "  dull" if C < DULL else ""
		lines.append(f"  {label:<8} {tokens[key]}  L {L:.2f}  C {C:.3f}  H {H:5.1f}{flag}")
	refs = "  ".join(
		f"{n} {L:.2f}/{C:.2f}" for n, (L, C, _) in ((n, oklch(hex_rgb(v))) for n, v in APPLE[dark].items())
	)
	lines.append(f"  Apple {'dark' if dark else 'light'} L/C: {refs}")
	return lines, len(fails)


def fmt(rgb: tuple[int, int, int]) -> str:
	return "#%02x%02x%02x" % rgb


# ---------- running


def tern_themes(binary: Path, env: dict[str, str]) -> dict[str, dict]:
	"""Every theme Tern resolves (`tern themes`), by name; exits when the bundle didn't load."""
	run = subprocess.run([str(binary), "themes"], env=env, capture_output=True, text=True)
	if run.returncode or "TERN_THEMES" in run.stderr:
		sys.exit(f"tern themes failed:\n{run.stderr}")
	return {t["name"]: t for t in json.loads(run.stdout)}


def shoot(binary: Path, env, scenarios: list[Path], out: Path, appearance: str, scale: str) -> str:
	"""One `tern shot` over `scenarios`; its error output when it failed."""
	run = subprocess.run(
		[str(binary), "shot", *map(str, scenarios), "--dir", str(TERN_DIR), "--out", str(out),
			"--theme", appearance, "--scale", scale, "--css", str(ROOT)],
		cwd=TERN_DIR, env=env, capture_output=True, text=True,
	)  # fmt: skip
	if run.returncode == 0:
		return ""
	return f"exit status {run.returncode}\n{run.stdout[-800:]}{run.stderr[-1600:]}"


def sheet(theme: str, panels: list[str], shots: Path, width: int) -> Path | None:
	"""The panels' shots in a grid, each under its name, as shots/../THEME.png; `None` when no
	panel rendered."""
	cols, label = 4, 22
	tiles = []
	for panel in panels:
		found = sorted((shots / panel).glob("*.png"))
		if not found:
			continue
		im = Image.open(found[0]).convert("RGB")
		tiles.append((panel, im.resize((width, round(im.height * width / im.width)), Image.LANCZOS)))
	if not tiles:
		return None
	rows = [tiles[i : i + cols] for i in range(0, len(tiles), cols)]
	heights = [max(im.height for _, im in row) + label for row in rows]
	canvas = Image.new("RGB", (cols * width, sum(heights)), (128, 128, 128))
	draw = ImageDraw.Draw(canvas)
	y = 0
	for row, h in zip(rows, heights):
		for col, (panel, im) in enumerate(row):
			canvas.paste(im, (col * width, y + label))
			draw.text((col * width + 6, y + 5), panel, fill=(255, 255, 255))
		y += h
	path = shots.parent / f"{theme}.png"
	canvas.save(path)
	return path


def main() -> int:
	ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
	ap.add_argument("themes", nargs="*", help="theme names (omp's: titanium, dark-nord, light, …)")
	ap.add_argument("--all", action="store_true", help="every built-in theme")
	ap.add_argument("--out", type=Path, default=ROOT / "target" / "shots" / "theme-gallery")
	ap.add_argument("--bin", type=Path, default=ROOT / "target" / "release" / "tern")
	ap.add_argument("--pi", type=Path, default=Path(os.environ.get("OMP_SRC", "/work/pi")))
	ap.add_argument("--vendored", action="store_true", help="start from the binary's themes")
	ap.add_argument("--theme-file", type=Path, action="append", default=[], help="a theme file")
	ap.add_argument("--only", help="comma-separated panels (default: all)")
	ap.add_argument("--jobs", type=int, default=os.cpu_count() // 2 or 1)
	ap.add_argument("--scale", default="1", help="device scale of the shots")
	ap.add_argument("--width", type=int, default=640, help="width of a panel in the sheet")
	ap.add_argument("--audit-only", action="store_true", help="print the audit, shoot nothing")
	args = ap.parse_args()

	# `tern shot` runs in crates/tern: a relative --out would land there.
	args.out = args.out.resolve()
	args.out.mkdir(parents=True, exist_ok=True)
	with tempfile.TemporaryDirectory() as tmp:
		return run(ap, args, Path(tmp))


def run(ap: argparse.ArgumentParser, args: argparse.Namespace, tmp: Path) -> int:
	"""The gallery and audits of `args`, its scratch files (bundle, scenarios) in `tmp`."""
	env = dict(os.environ)
	if args.vendored:
		bundle = json.loads((TERN_DIR / "themes" / "omp.json").read_text())
	else:
		subprocess.run(
			["bun", str(ROOT / "tools" / "tern" / "omp-themes.ts"), str(args.pi), "--out", str(tmp / "pi.json")],
			check=True, capture_output=True,
		)  # fmt: skip
		bundle = json.loads((tmp / "pi.json").read_text())
	for file in args.theme_file:
		theme = json.loads(file.read_text())
		theme.pop("$schema", None)
		bundle["themes"][theme["name"]] = theme
	if not args.vendored or args.theme_file:
		(tmp / "bundle.json").write_text(json.dumps(bundle))
		env["TERN_THEMES"] = str(tmp / "bundle.json")
	bundle_themes = bundle["themes"]
	resolved = tern_themes(args.bin, env)
	names = sorted(resolved) if args.all else args.themes
	if not names:
		ap.error("name a theme, or --all")
	unknown = [n for n in names if n not in resolved]
	if unknown:
		ap.error(f"no such theme: {', '.join(unknown)} (have: {', '.join(sorted(resolved))})")

	failing = 0
	for name in names:
		theme = resolved[name]
		lines, fails = audit(name, theme["dark"], theme["tokens"], bundle_themes.get(name, {}))
		failing += fails > 0
		(args.out / f"{name}.txt").write_text("\n".join(lines) + "\n")
		print("\n".join(lines), end="\n\n")
	if args.audit_only:
		return 1 if failing else 0

	panels = [p for p in PANELS if not args.only or p[0] in args.only.split(",")]
	jobs = []
	for name in names:
		appearance = "dark" if resolved[name]["dark"] else "light"
		shots = args.out / name
		for panel, golden in panels:
			path = tmp / name / f"{panel}.txt"
			path.parent.mkdir(parents=True, exist_ok=True)
			path.write_text(scenario(panel, golden, name, appearance))
			jobs.append((appearance, shots, path))
	with ThreadPoolExecutor(args.jobs) as pool:
		errors = pool.map(lambda j: (j[2], shoot(args.bin, env, [j[2]], j[1], j[0], args.scale)), jobs)
		for path, error in errors:
			if error:
				print(f"{path.parent.name}/{path.stem} failed:\n{error}", file=sys.stderr)
	missing = 0
	for name in names:
		path = sheet(name, [p for p, _ in panels], args.out / name, args.width)
		missing += path is None
		print(path or f"{name}: no panel rendered", file=sys.stdout if path else sys.stderr)
	return 1 if missing else 0


if __name__ == "__main__":
	sys.exit(main())
