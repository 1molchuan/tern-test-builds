# /// script
# requires-python = ">=3.11"
# dependencies = ["fonttools[woff]>=4.53"]
# ///
"""Builds the fallback faces the web builds of the native apps register
(`stencil_theme_geist::GEIST`'s fallbacks on wasm32) into `crates/theme-geist/fonts/web/`.

A browser gives wasm none of its installed fonts, so whatever the page fonts
(Geist, Ioskeley Mono, Excalifont) lack would draw as `.notdef` boxes: keycaps
(⌘ ⌥ ⏎), check marks, spinner stars, arrows, Greek, emoji. Native builds find
those in the system's fonts.

- Inter (packages/ui/fonts, made static at weight 400): first, as the closest
  to the page's Geist.
- DejaVu Sans (the 2.37 release, downloaded and checked): the rest of the
  symbol blocks.
- Twemoji Mozilla (packages/ui/fonts): every emoji, as COLR color glyphs.

The cascade never walks the page fonts: a page family draws only text that
names it, so these faces must cover what any one of them lacks (a Greek letter
in Geist text, say, even though Ioskeley Mono maps it). The subsets drop only
the characters every page font maps, and each drops what the fallback faces
before it map, as the cascade tries them in order. CJK, Hangul and Indic
scripts stay out: no subset can cover them. Tern's web client asks `tern web
serve` for the host's installed faces of whatever these lack
(`crates/tern/src/web/fonts.rs`). Output is byte-reproducible; run with
`just web-fonts`.
"""

import hashlib
import urllib.request
import zipfile
from io import BytesIO
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

ROOT = Path(__file__).resolve().parents[3]
PAGE_FONTS = ROOT / 'crates/theme-geist/fonts'
SOURCES = ROOT / 'packages/ui/fonts'
OUT = PAGE_FONTS / 'web'
CACHE = ROOT / 'target/web-fonts'

# The page families `stencil_theme_geist` registers (one face each suffices: a
# family's faces map the same characters).
PAGE = ['GeistVariable.ttf', 'IoskeleyMonoTerm-Regular.ttf', 'Excalifont-Regular.ttf']

DEJAVU_URL = (
    'https://github.com/dejavu-fonts/dejavu-fonts/releases/download/'
    'version_2_37/dejavu-fonts-ttf-2.37.zip'
)
DEJAVU_SHA256 = '7576310b219e04159d35ff61dd4a4ec4cdba4f35c00e002a136f00e96a908b0a'
DEJAVU_MEMBER = 'dejavu-fonts-ttf-2.37/ttf/DejaVuSans.ttf'

# Latin supplements and extensions, IPA, combining marks, Greek, Cyrillic,
# Vietnamese, then every punctuation, symbol, arrow, math, technical, shape
# and dingbat block from General Punctuation to Misc Symbols and Arrows, and
# the replacement character.
RANGES = [
    (0x0080, 0x036F),
    (0x0370, 0x052F),
    (0x1E00, 0x1EFF),
    (0x2000, 0x2BFF),
    (0xFFFD, 0xFFFD),
]


def mapped(font: TTFont) -> set[int]:
    return set(font.getBestCmap())


def dejavu() -> BytesIO:
    archive = CACHE / DEJAVU_URL.rsplit('/', 1)[1]
    if not archive.is_file():
        CACHE.mkdir(parents=True, exist_ok=True)
        print(f'downloading {DEJAVU_URL}')
        urllib.request.urlretrieve(DEJAVU_URL, archive)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    if digest != DEJAVU_SHA256:
        raise SystemExit(f'{archive}: sha256 {digest}, expected {DEJAVU_SHA256}')
    with zipfile.ZipFile(archive) as files:
        return BytesIO(files.read(DEJAVU_MEMBER))


def subsetted(font: TTFont, unicodes: set[int]) -> TTFont:
    options = subset.Options()
    options.layout_features = ['*']
    options.name_IDs = ['*']  # keeps the license notices
    options.hinting = False
    options.notdef_outline = True
    subsetter = subset.Subsetter(options)
    subsetter.populate(unicodes=unicodes)
    subsetter.subset(font)
    return font


def save(font: TTFont, name: str) -> None:
    font.flavor = None
    path = OUT / name
    font.save(path)
    print(f'{path.relative_to(ROOT)}: {len(mapped(font))} characters, {path.stat().st_size / 1024:.0f} kB')


def main() -> None:
    wanted = set()
    for lo, hi in RANGES:
        wanted.update(range(lo, hi + 1))
    wanted -= set.intersection(*(mapped(TTFont(PAGE_FONTS / name)) for name in PAGE))
    OUT.mkdir(exist_ok=True)

    # Instance after subsetting: limiting axes first leaves gvar without
    # entries for delta-less glyphs, which the subsetter chokes on.
    inter = subsetted(TTFont(SOURCES / 'InterVariable.woff2', recalcTimestamp=False), wanted)
    inter = instancer.instantiateVariableFont(inter, {'wght': 400, 'opsz': 14})
    save(inter, 'Inter-Fallback.ttf')
    wanted -= mapped(inter)

    save(subsetted(TTFont(dejavu(), recalcTimestamp=False), wanted), 'DejaVuSans-Fallback.ttf')

    save(TTFont(SOURCES / 'TwemojiMozilla.woff2', recalcTimestamp=False), 'Twemoji.ttf')


if __name__ == '__main__':
    main()
