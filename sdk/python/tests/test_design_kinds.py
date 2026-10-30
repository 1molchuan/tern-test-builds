"""Design kinds and props: slot hoisting, `font`, the kinds order and plain fallbacks."""

from __future__ import annotations

from conftest import Term

import tern_sdk
from tern_sdk import ui, wire
from tern_sdk.reconcile import View
from tern_sdk.session import Session


def test_kinds_keep_terns_order_with_stats_and_button() -> None:
    kinds = list(wire.KINDS)
    assert len(kinds) == 48
    assert kinds[kinds.index("kv") + 1 : kinds.index("kv") + 3] == ["stats", "table"]
    assert kinds[kinds.index("input") + 1 : kinds.index("input") + 3] == ["button", "status"]
    assert "font" in wire.TERMINAL_FEATURES


def test_slot_nodes_become_children_named_by_derived_id() -> None:
    refresh = ui.button("Refresh", key="ignored")
    card = ui.card(ui.text("body"), head="Runs", end=refresh, key="runs")
    sheet = ui.overlay(ui.text("x"), foot=ui.row(ui.button("OK")), end=ui.badge("new"), key="o")
    nodes = View.build({"main": [card], "layer": [sheet]}).nodes()
    assert nodes["main.runs"].props["end"] == "main.runs.end"
    assert nodes["main.runs"].props["head"] == "Runs"
    assert nodes["main.runs.end"].kind == "button"
    assert nodes["layer.o"].props["foot"] == "layer.o.foot"
    assert nodes["layer.o"].props["end"] == "layer.o.end"
    assert ui.section(head=ui.text("h"), key="s").to_json()["p"]["head"] == "head"
    assert ui.card(end="main.x").props["end"] == "main.x"


def test_open_sends_font_only_when_given(connected: Session, term: Term) -> None:
    connected.open(mode="screen", font="sans")
    connected.open()
    assert [m.body.get("font") for m in term.messages() if m.verb == "o"] == ["sans", None]


def test_action_events_carry_the_row_item() -> None:
    ev = wire.decode_event({"ev": "action", "id": "main.t", "act": "approve", "item": "r1"})
    assert isinstance(ev, wire.ActionEvent) and ev.item == "r1"


def test_plain_fallbacks_for_new_kinds_and_cells() -> None:
    view = ui.card(
        ui.stats([{"label": "Runs", "value": "12", "sub": "today"}, {"label": "Failed", "value": "1"}]),
        ui.table(
            [{"id": "n", "head": "Name"}, {"id": "s"}, {"id": "v"}, {"id": "a"}],
            [
                {
                    "id": "r1",
                    "cells": {
                        "n": {"text": "api", "dot": "success"},
                        "s": {"spark": {"values": [0, 1]}},
                        "v": {"badge": {"text": "v2"}},
                        "a": {"button": {"text": "Approve", "act": "approve"}},
                    },
                }
            ],
            selected="r1",
        ),
        ui.table([{"id": "n", "head": "Name"}], [], empty="No runs"),
        head="Jobs",
        meta="prod",
        end=ui.button("Refresh"),
    )
    assert tern_sdk.plain(view).split("\n") == [
        "Jobs  prod  [Refresh]",
        "  Runs: 12 (today)  ·  Failed: 1",
        "     Name",
        "  >  ● api  ▁█  [v2]  [Approve]",
        "  Name",
        "  No runs",
    ]
