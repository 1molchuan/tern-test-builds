#!/usr/bin/env python3
"""Stage AAPT string resources for notifications that run without Rust (Python 3.11+)."""
import re
import sys
import tomllib
from pathlib import Path
from xml.etree import ElementTree as ET

PLACEHOLDER = re.compile(r'\{([^{}]+)\}')
FORMAT_ARGS = {'count': '%1$d', 'error': '%1$s'}
ROOT = Path(__file__).resolve().parents[2]
PLATFORM = ROOT / 'crates/platform'


def catalog(path):
    with path.open('rb') as file:
        return tomllib.load(file)


def strings(path):
    tag = path.stem
    live = catalog(PLATFORM / 'locales' / f'{tag}.toml')['live_activity']['android']
    notices = catalog(ROOT / 'crates/tern/locales' / tag / 'phone.toml')['phone']['notices']
    shared = {
        **{f'live_{key}': value for key, value in live.items()},
        'push_needs_you': notices['needs_you'],
        'push_turn_finished': notices['turn_finished'],
    }
    dedicated = catalog(path)
    if overlap := shared.keys() & dedicated.keys():
        raise ValueError(f'{path}: duplicating shared notification keys {sorted(overlap)}')
    return shared | dedicated


def generate(out):
    locales = PLATFORM / 'src/android/locales'
    defaults = strings(locales / 'en.toml')
    for path in sorted(locales.glob('*.toml')):
        tag = path.stem
        if not re.fullmatch(r'[a-z]{2,3}(?:-[A-Z][a-z]{3})?(?:-[A-Z]{2}|-[0-9]{3})?', tag):
            raise ValueError(f'{path}: expected a BCP 47 language tag')
        translated = strings(path)
        if translated.keys() != defaults.keys():
            raise ValueError(f'{path}: notification keys differ from English')
        resources = ET.Element('resources')
        for key, value in sorted(translated.items()):
            # Android's string parser runs after XML parsing. Quote the whole value
            # to preserve whitespace and escape its backslash and double quote.
            args = PLACEHOLDER.findall(value)
            if not value.strip() or sorted(args) != sorted(PLACEHOLDER.findall(defaults[key])):
                raise ValueError(f'{path}: missing text or different placeholders in {key}')
            value = (value.replace('\\', '\\\\').replace('"', '\\"')
                     .replace('\n', '\\n').replace('\t', '\\t'))
            if args:
                value = PLACEHOLDER.sub(lambda match: FORMAT_ARGS[match[1]], value.replace('%', '%%'))
            ET.SubElement(resources, 'string', name=key).text = f'"{value}"'
        ET.indent(resources, space='    ')
        qualifier = 'values' if tag == 'en' else 'values-b+' + tag.replace('-', '+')
        directory = out / qualifier
        directory.mkdir(parents=True, exist_ok=True)
        ET.ElementTree(resources).write(directory / 'stencil_notifications.xml', encoding='utf-8', xml_declaration=True)


if __name__ == '__main__':
    generate(Path(sys.argv[1]))
