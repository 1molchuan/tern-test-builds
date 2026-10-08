#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Derive the `sleep-curl` pose from the idle cat rig.

The nap pose is pure node surgery on `cat-idle-follow-v2` — no new bitmap
artwork: the body squashes into a wide loaf, the head settles down onto it,
the legs tuck away (removed), and the tail is re-authored as an on-grid band
wrapping the loaf's front. Because the rig hooks survive (breathe, tail-sway,
ear twitches, closed-eye lines, pattern patches), every runtime animation
keeps working, and the head/body pattern cells map 1:1: the pose's head, body
and ear cell mappings are `same_as` aliases of the idle pose's inside
`assets/cell-mappings.pb` (`proto/assets.proto`). The pose libraries ship as
protobuf too (`assets/poses.pb`); this script edits the JSON form of the cat's,
so round-trip the assets through JSON:

    cargo run -p stencil-clawdi --example assets -- unpack /tmp/clawdi-assets
    uv run crates/clawdi/tools/gen-sleep-pose.py /tmp/clawdi-assets
    uv run crates/clawdi/tools/gen-flower-skin.py /tmp/clawdi-assets  # skins re-derive from poses.json
    # to re-derive the aliases, edit /tmp/clawdi-assets/cell-mappings.json:
    # copy each cat-idle-follow-v2:<part> in MAPPED_PARTS to sleep-curl:<part>
    cargo run -p stencil-clawdi --example assets -- pack /tmp/clawdi-assets

`pack` stores any mapping identical to an earlier one of the same element as
an alias, so the copies cost nothing.

Idempotent: existing `sleep-curl` entries are replaced on each run.

Input:  DIR/poses.json
Output: the same file, with the `sleep-curl` pose added/refreshed.
"""
import copy
import json
import sys
from pathlib import Path

SOURCE = "cat-idle-follow-v2"
NAME = "sleep-curl"

# Tuning constants, in rig coordinates (idle viewBox: -8 -10 50 50, y-down; head x 3-25 / y 5-23,
# body x 3-25 / y 19-34, ground y≈34). Node transforms compose in the same frame as the path
# geometry — "move down 8" is translate(0 8).
BODY_TRANSFORM = "translate(14 34) scale(1.18 0.74) translate(-14 -34)"  # squash into a loaf
FACE_TRANSFORM = "translate(1.5 5)"  # head settles down onto the loaf (chin clears the tail band)
# The idle tail is an up-curling hook behind the body; rotating that pixel art off-grid would
# read as a busted sprite. The nap tail is authored fresh: an on-grid band that wraps around the
# loaf's front-bottom with a stepped tip. No fill attribute — it inherits the tail group's
# var(--cat-color) so skin recolors (e.g. the flower's terracotta tail) keep working.
TAIL_PATH_D = "M24 31H8V32H6V33H5V34H24V31Z"
# The parts whose cell mappings alias the idle pose's (legs are tucked away, so theirs are not).
MAPPED_PARTS = ["head", "body", "ear-left", "ear-right"]


def walk(node):
    yield node
    for child in node.get("children", []):
        yield from walk(child)


def find_id(root, node_id):
    return next((n for n in walk(root) if n.get("attrs", {}).get("id") == node_id), None)


def remove_id(root, node_id):
    for node in walk(root):
        node["children"] = [
            c for c in node.get("children", []) if c.get("attrs", {}).get("id") != node_id
        ]


def move_tail_to_front(root):
    """The idle tail hides behind the body; the nap tail wraps the loaf's front, so its group
    (`hunting-tail-rise` > `tail-sway` > `tail`) moves to the end of the sibling list — document
    order is draw order in both render pipelines."""
    for node in walk(root):
        children = node.get("children", [])
        tail_groups = [
            c for c in children if "hunting-tail-rise" in (c.get("attrs", {}).get("class", "") or "")
        ]
        if tail_groups:
            node["children"] = [c for c in children if c not in tail_groups] + tail_groups
            return


def derive(idle):
    pose = copy.deepcopy(idle)
    pose["name"] = NAME
    pose["file"] = f"generated:{NAME}"
    root = pose["root"]
    find_id(root, "body")["attrs"]["transform"] = BODY_TRANSFORM
    find_id(root, "face-js")["attrs"]["transform"] = FACE_TRANSFORM
    tail = find_id(root, "tail")
    tail["children"] = [{"tag": "path", "attrs": {"d": TAIL_PATH_D}, "children": []}]
    tail["attrs"].pop("data-patch-frame", None)
    remove_id(root, "legs")
    move_tail_to_front(root)
    return pose


def main():
    if len(sys.argv) != 2:
        sys.exit(f"usage: {sys.argv[0]} DIR (a directory `assets -- unpack` wrote)")
    poses = Path(sys.argv[1]) / "poses.json"
    lib = json.load(open(poses))
    idle = next(p for p in lib["poses"] if p["name"] == SOURCE)
    lib["poses"] = [p for p in lib["poses"] if p["name"] != NAME] + [derive(idle)]
    # indent=2 matches `unpack`'s formatting, keeping the diff purely additive.
    json.dump(lib, open(poses, "w"), indent=2)

    print(f"wrote {NAME} into {poses}")


if __name__ == "__main__":
    main()
