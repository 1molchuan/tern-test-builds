#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Generate the "Flowery Claude" pet skin from the cat pose library.

The skin is the cat rig with a reskinned head: for every pose we recolor the cat's
head white, drop the ears/whiskers, and add a terracotta petal crown centered on the
head's bounding box. Everything else (body, legs, tail, the eye rig, and therefore
every animation) is the cat's, so the skin inherits cursor/eye tracking, blink, the
typing paw-tap, scroll, jump, stretch and purr for free.

The pose libraries ship as protobuf (`assets/poses.pb`,
`assets/skins/flower-claude/flower-poses.pb`, `proto/assets.proto`); this
script edits their JSON form, so round-trip them:

    cargo run -p stencil-clawdi --example assets -- unpack /tmp/clawdi-assets
    uv run crates/clawdi/tools/gen-flower-skin.py /tmp/clawdi-assets
    cargo run -p stencil-clawdi --example assets -- pack /tmp/clawdi-assets

Input:  DIR/poses.json
Output: DIR/flower-poses.json
"""
import copy
import json
import math
import os
import re
import sys
from pathlib import Path

PETAL = "#c8552f"   # terracotta petal — same hex used for the tail
INK = "#241f1d"     # outline / mouth / pupil
FACE = "#ffffff"    # claude face / eye sclera
BODY = "#9b7cb8"    # canonical Claude shirt — vivid lavender, reads as purple even small/on textured wallpaper
TAIL = PETAL        # terracotta tail to match the petals (per Claude character)


def walk(node):
    yield node
    for child in node.get("children", []):
        yield from walk(child)


def find(root, node_id):
    return next((n for n in walk(root) if n.get("attrs", {}).get("id") == node_id), None)


def parent_of(root, target):
    return next((n for n in walk(root) if target in n.get("children", [])), None)


def remove_id(root, node_id):
    for node in walk(root):
        node["children"] = [c for c in node.get("children", []) if c.get("attrs", {}).get("id") != node_id]


def has_class(node, name):
    return name in (node.get("attrs", {}).get("class", "") or "").split()


def remove_patches(root):
    """Drop the user's cat-pattern spot groups; the flower skin owns its colors."""
    for node in walk(root):
        node["children"] = [c for c in node.get("children", []) if not has_class(c, "patches")]


VAR_TO_COLOR = {
    "eye-bg-color": FACE,
    "eye-color-left": INK,
    "eye-color-right": INK,
    "eye-color": INK,
    "cat-outline": INK,
    "cat-color": BODY,
}


def bake_colors(root):
    """Replace every `var(--name, …)` fill/stroke with this skin's fixed color, looked up by the
    outermost var name (the value the property is asking for; inner vars are CSS fallbacks)."""
    for node in walk(root):
        attrs = node.get("attrs", {})
        for key in ("fill", "stroke"):
            value = attrs.get(key)
            if not value:
                continue
            match = re.match(r"\s*var\(--([\w-]+)", value)
            if not match:
                continue
            mapped = VAR_TO_COLOR.get(match.group(1))
            if mapped:
                attrs[key] = mapped


def recolor_tail(root):
    """The procedural tail uses the node's `fill` if set, else `var(--cat-color)` (now baked to the
    body). Setting it explicitly here makes the tail terracotta to match the petals, like the
    canonical Claude character."""
    tail = next((n for n in walk(root) if n.get("attrs", {}).get("id") == "tail"), None)
    if tail is not None:
        tail["attrs"]["fill"] = TAIL


def path_bbox(d):
    """Bounding box of an absolute orthogonal (M/L/H/V/Z) path."""
    tokens = re.findall(r"[MLHVZmlhvz]|-?\d*\.?\d+", d)
    xs, ys, cmd, cx, cy, i = [], [], None, 0.0, 0.0, 0
    while i < len(tokens):
        tok = tokens[i]
        if tok in "MLHVZmlhvz":
            cmd, i = tok, i + 1
            continue
        value = float(tok)
        if cmd in ("M", "L"):
            cx, cy = value, float(tokens[i + 1])
            xs.append(cx); ys.append(cy); i += 2
        elif cmd == "H":
            cx = value; xs.append(cx); ys.append(cy); i += 1
        elif cmd == "V":
            cy = value; xs.append(cx); ys.append(cy); i += 1
        else:
            i += 1
    return (min(xs), min(ys), max(xs), max(ys)) if xs else None


def translate_of(attrs):
    match = re.search(r"translate\(([^)]*)\)", attrs.get("transform", "") or "")
    if not match:
        return (0.0, 0.0)
    parts = [float(x) for x in re.split(r"[ ,]+", match.group(1).strip()) if x]
    return (parts[0], parts[1] if len(parts) > 1 else 0.0)


# Petal crown geometry — long, rounded daisy petals to match design/flowery-claude-ref.png.
# The app renderer (SVGPathParser) only supports M/L/H/V/Z, so each petal is a smooth teardrop
# traced as a fine polyline rather than a bezier/arc.
PETAL_COUNT = 13     # odd, with one petal pointing straight up like the reference
PETAL_INNER = 0.45   # base distance from head center, in head radii (petals tuck under the face)
PETAL_OUTER = 1.78   # tip distance from head center, in head radii (crown length)
PETAL_WIDTH = 0.19   # max half-width, in head radii (thin, blade-like)
PETAL_TAPER = 2.0    # teardrop sharpness: higher = narrower, more pointed base
PETAL_STEPS = 46     # polyline segments per petal outline

# Face geometry — the round white Claude head (design/flowery-claude-ref.png is a clean circle,
# not the cat's rounded square). Traced as a polygon for the line-only renderer.
FACE_RADIUS = 0.90   # face-circle radius as a fraction of the head radius (must cover the eye rig)
FACE_STEPS = 48      # polygon segments for the round face
FACE_STROKE = "0.7"  # dark face outline weight, like the reference


def teardrop(center, direction, perp, inner_r, outer_r, half_w, taper=PETAL_TAPER, steps=PETAL_STEPS):
    """One petal outline: a narrow rounded base near the head widening to a fat rounded tip outward.
    Traced from the teardrop curve x=cos(phi), y=sin(phi)*sin(phi/2)^taper, sampled as a polyline so
    the line-only renderer can draw it; phi=0 lands at the (pointed) base, phi=pi at the rounded tip."""
    norm = max(abs(math.sin(t) * abs(math.sin(t / 2)) ** taper)
               for t in (k * math.pi / 100 for k in range(201))) or 1.0
    pts = []
    for k in range(steps + 1):
        phi = 2 * math.pi * k / steps
        s = inner_r + (outer_r - inner_r) * (1 - math.cos(phi)) / 2
        w = math.sin(phi) * abs(math.sin(phi / 2)) ** taper / norm * half_w
        pts.append((center[0] + s * direction[0] + w * perp[0],
                    center[1] + s * direction[1] + w * perp[1]))
    return "M" + " L".join(f"{x:.2f} {y:.2f}" for x, y in pts) + " Z"


def petals(center, radius, count=PETAL_COUNT):
    inner_r, outer_r, half_w = radius * PETAL_INNER, radius * PETAL_OUTER, radius * PETAL_WIDTH
    leaves = []
    for i in range(count):
        theta = math.radians(-90 + i * 360 / count)   # one petal straight up, like the reference
        direction = (math.cos(theta), math.sin(theta))
        perp = (-math.sin(theta), math.cos(theta))
        d = teardrop(center, direction, perp, inner_r, outer_r, half_w)
        leaves.append({"tag": "path", "attrs": {
            "d": d, "fill": PETAL, "stroke": INK, "stroke-width": "0.5", "stroke-linejoin": "round",
        }, "children": []})
    return {"tag": "g", "attrs": {"id": "petals"}, "children": leaves}


def face(center, radius):
    """The round white Claude face: a circle traced as a polygon (the renderer is line-only) with a
    dark outline, replacing the cat's rounded-square head. Drawn over the petal crown so the petals
    emerge from behind a clean outlined disc, as in the reference."""
    cx, cy = center
    pts = [(cx + radius * math.cos(2 * math.pi * k / FACE_STEPS),
            cy + radius * math.sin(2 * math.pi * k / FACE_STEPS)) for k in range(FACE_STEPS)]
    d = "M" + " L".join(f"{x:.2f} {y:.2f}" for x, y in pts) + " Z"
    return {"tag": "path", "attrs": {
        "d": d, "fill": FACE, "stroke": INK, "stroke-width": FACE_STROKE, "stroke-linejoin": "round",
    }, "children": []}


def mouth(center, radius):
    cx, cy, r = center[0], center[1], radius
    d = (f"M{cx - r * 0.32:.2f} {cy + r * 0.30:.2f} L{cx - r * 0.16:.2f} {cy + r * 0.5:.2f} "
         f"L{cx:.2f} {cy + r * 0.33:.2f} L{cx + r * 0.16:.2f} {cy + r * 0.5:.2f} "
         f"L{cx + r * 0.32:.2f} {cy + r * 0.30:.2f}")
    return {"tag": "path", "attrs": {
        "d": d, "fill": "none", "stroke": INK, "stroke-width": "0.85",
        "stroke-linecap": "round", "stroke-linejoin": "round",
    }, "children": []}


def reskin(pose):
    root = copy.deepcopy(pose["root"])
    head = find(root, "head")
    bbox = None
    if head:
        head["attrs"]["fill"] = FACE
        for child in head["children"]:
            if child["tag"] == "path" and "d" in child["attrs"]:
                box = path_bbox(child["attrs"]["d"])
                if box:
                    dx, dy = translate_of(child["attrs"])
                    box = (box[0] + dx, box[1] + dy, box[2] + dx, box[3] + dy)
                    bbox = box if bbox is None else (
                        min(bbox[0], box[0]), min(bbox[1], box[1]),
                        max(bbox[2], box[2]), max(bbox[3], box[3]))
    remove_id(root, "whiskers")
    remove_patches(root)          # the flower owns its colors; ignore the user's cat pattern spots
    if head and bbox:
        center = ((bbox[0] + bbox[2]) / 2, (bbox[1] + bbox[3]) / 2)
        radius = max(bbox[2] - bbox[0], bbox[3] - bbox[1]) * 0.5
        head["children"] = [face(center, radius * FACE_RADIUS)]      # round white disc, not the cat's square head
        parent = parent_of(root, head)
        idx = parent["children"].index(head)
        parent["children"].insert(idx, petals(center, radius))      # crown behind the head
        parent["children"].insert(idx + 2, mouth(center, radius))   # mouth in front of the head
    bake_colors(root)             # resolve every remaining var(--*) to this skin's fixed palette
    recolor_tail(root)            # then override the tail (must come after bake)
    return {"name": pose["name"], "file": pose["file"], "viewBox": pose["viewBox"], "root": root}


def main():
    if len(sys.argv) != 2:
        sys.exit(f"usage: {sys.argv[0]} DIR (a directory `assets -- unpack` wrote)")
    unpacked = Path(sys.argv[1])
    dst = unpacked / "flower-poses.json"
    cat = json.load(open(unpacked / "poses.json"))
    components = dict(cat["components"])
    components["earLeftPathD"] = ""   # claude has a petal crown, not cat ears
    components["earRightPathD"] = ""
    out = {
        "schemaVersion": cat.get("schemaVersion", 1),
        "components": components,
        "poses": [reskin(p) for p in cat["poses"]],
    }
    json.dump(out, open(dst, "w"), indent=2)
    print(f"wrote {dst} ({os.path.getsize(dst)} bytes, {len(out['poses'])} poses)")


if __name__ == "__main__":
    main()
