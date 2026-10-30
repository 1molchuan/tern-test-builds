"""A `screen` app in the UI face with no CSS of its own: a panel head with
segmented tabs and a Refresh button, a stats well, a selectable table with
rich cells, a detail card for the selected row, an action bar and confirm
strips before consequential actions. Live numbers update every second.

Keys: ↑/↓ or j/k move, a approves the selected release, Enter opens (or
confirms a strip), r refreshes, Esc backs out one layer, q quits.
Outside Tern it prints the dashboard as plain text."""

from __future__ import annotations

import random
import time
from dataclasses import dataclass, field

import tern_sdk
from tern_sdk import ActionEvent, ActivateEvent, Key, SelectEvent, ui


@dataclass
class Service:
    """One deployed service and its live numbers."""

    id: str
    name: str
    region: str
    version: str
    status: str
    """`healthy`, `degraded`, `awaiting` (a release waiting for approval) or `down`."""
    cpu: float
    p95: float
    history: list[float] = field(default_factory=list)


TONES: dict[str, ui.Tone] = {"healthy": "success", "degraded": "warning", "awaiting": "pending", "down": "error"}


@dataclass
class Confirm:
    """A confirm strip waiting for an answer: `act` (`approve` or `remove`) on service `id`."""

    act: str
    id: str


@dataclass
class State:
    """Everything the view draws."""

    services: list[Service]
    tab: str = "all"
    selected: str | None = None
    confirm: Confirm | None = None
    opened: str | None = None
    refreshed: float = field(default_factory=time.monotonic)

    def visible(self) -> list[Service]:
        if self.tab == "attention":
            return [s for s in self.services if s.status != "healthy"]
        return self.services

    def current(self) -> Service | None:
        return next((s for s in self.visible() if s.id == self.selected), None)

    def find(self, id: str | None) -> Service | None:
        return next((s for s in self.services if s.id == id), None)

    def move(self, by: int) -> None:
        rows = self.visible()
        if not rows:
            self.selected = None
            return
        ids = [s.id for s in rows]
        at = ids.index(self.selected) if self.selected in ids else (-1 if by > 0 else len(ids))
        self.selected = ids[min(max(at + by, 0), len(ids) - 1)]


def seed() -> list[Service]:
    rng = random.Random(7)
    raw = [
        ("api", "api-gateway", "us-east-1", "v4.12.0", "healthy"),
        ("auth", "auth", "us-east-1", "v2.3.1", "healthy"),
        ("search", "search-indexer", "eu-west-1", "v1.9.4", "degraded"),
        ("billing", "billing", "us-west-2", "v3.0.0-rc.2", "awaiting"),
        ("media", "media-transcode", "eu-west-1", "v0.18.2", "healthy"),
        ("ledger", "ledger", "us-west-2", "v1.4.0", "awaiting"),
        ("notify", "notifications", "ap-south-1", "v5.1.0", "down"),
    ]
    out = []
    for id, name, region, version, status in raw:
        history = [rng.uniform(40, 160) for _ in range(16)]
        out.append(Service(id, name, region, version, status, rng.uniform(0.1, 0.9), history[-1], history))
    return out


def tick(state: State, rng: random.Random) -> None:
    """Moves every live number a little."""
    for s in state.services:
        if s.status == "down":
            s.cpu = 0.0
            continue
        s.cpu = min(max(s.cpu + rng.uniform(-0.06, 0.06), 0.02), 0.98)
        s.p95 = min(max(s.p95 + rng.uniform(-12, 12), 20), 400)
        s.history = [*s.history[1:], s.p95]


def table_rows(state: State) -> list[ui.TableRow]:
    rows: list[ui.TableRow] = []
    for s in state.visible():
        status: ui.TextCell = {"text": s.status, "dot": TONES[s.status]}
        cells: dict[str, ui.TableCell] = {
            "name": s.name,
            "status": status,
            "region": {"text": s.region, "icon": "globe"},
            "version": {"badge": {"text": s.version, "tone": "pending" if s.status == "awaiting" else "neutral"}},
            "p95": {"spark": {"values": s.history, "tone": TONES[s.status]}},
            "ms": f"{s.p95:.0f} ms",
            "cpu": {"meter": {"value": s.cpu}},
        }
        if s.status == "awaiting":
            # One primary per view: only the selected row's action is primary and shows its key.
            approve: ui.ButtonCellProps = {"text": "Approve", "act": "approve"}
            if s.id == state.selected:
                approve["variant"] = "primary"
                approve["keys"] = ["a"]
            cells["act"] = {"button": approve}
        row: ui.TableRow = {"id": s.id, "cells": cells, "menu": ["restart", "remove"]}
        if s.status == "down":
            row["title"] = "No heartbeat for 4 minutes"
        rows.append(row)
    return rows


COLS: list[ui.TableCol] = [
    {"id": "name", "head": "Service", "grow": 1},
    {"id": "status", "head": "Status"},
    {"id": "region", "head": "Region", "priority": 2},
    {"id": "version", "head": "Version", "mono": True, "priority": 1},
    {"id": "p95", "head": "Latency", "grow": 1, "priority": 3},
    {"id": "ms", "head": "p95", "align": "end", "mono": True},
    {"id": "cpu", "head": "CPU", "priority": 2},
    {"id": "act", "head": "", "align": "end"},
]


def detail(state: State) -> ui.Node:
    s = state.current()
    if s is None:
        return ui.card(ui.text("Select a service to see its details.", tone="muted"), head="Details", key="detail")
    # There is no `pending` span token: an awaiting status stays plain text.
    status = [ui.span(s.status)] if s.status == "awaiting" else [ui.span(s.status, TONES[s.status])]
    return ui.card(
        ui.kv(
            [
                ("Status", status),
                ("Region", s.region),
                ("Version", [ui.span(s.version, "mono")]),
                ("p95 latency", [ui.span(f"{s.p95:.0f} ms", "num")]),
                ("CPU", [ui.span(f"{s.cpu * 100:.0f}%", "num")]),
            ]
        ),
        head=s.name,
        icon="server",
        meta=s.id,
        key="detail",
    )


def confirm_strip(state: State, confirm: Confirm) -> ui.Node:
    """A destructive removal asks in an error strip with a `danger` button; an
    approval (consequential, not destructive) in an accent strip with a `primary` one."""
    target = state.find(confirm.id)
    name = target.name if target else confirm.id
    removing = confirm.act == "remove"
    question = (
        f"Remove {name}? Its traffic is dropped and its history is lost."
        if removing
        else f"Approve {name} {target.version if target else ''}? It rolls out to production now."
    )
    return ui.card(
        head=question,
        end=ui.row(
            ui.button("Cancel", variant="quiet", keys=["esc"], key="cancel", on_click=lambda _: cancel(state)),
            ui.button(
                "Remove" if removing else "Approve",
                variant="danger" if removing else "primary",
                keys=["enter"],
                key="ok",
                on_click=lambda _: confirmed(state),
            ),
            gap="sm",
        ),
        tone="error" if removing else "accent",
        key="confirm",
    )


def actions(state: State) -> ui.Node:
    if state.confirm is not None:
        return confirm_strip(state, state.confirm)
    s = state.current()
    none = s is None
    reason = "Select a service" if none else None
    return ui.row(
        ui.button("Open", icon="open", keys=["enter"], disabled=reason, key="open",
                  on_click=lambda _: open_selected(state)),  # fmt: skip
        ui.button("Restart", icon="redo", disabled=reason, key="restart", on_click=lambda _: None),
        # A destructive trigger may be `danger`: it only opens the confirm strip.
        ui.button("Remove", icon="trash", variant="danger", disabled=reason, key="remove",
                  on_click=lambda _: ask(state, "remove", state.selected)),  # fmt: skip
        gap="sm",
        key="bar",
    )


def ask(state: State, act: str, id: str | None) -> None:
    if id is None:
        return
    if act == "approve" and (s := state.find(id)) is not None and s.status != "awaiting":
        return
    state.selected = id
    state.confirm = Confirm(act, id)


def cancel(state: State) -> None:
    state.confirm = None


def confirmed(state: State) -> None:
    confirm, state.confirm = state.confirm, None
    if confirm is None:
        return
    if confirm.act == "remove":
        state.services = [s for s in state.services if s.id != confirm.id]
        if state.selected == confirm.id:
            state.selected = None
    else:
        for s in state.services:
            if s.id == confirm.id:
                s.status = "healthy"


def open_selected(state: State) -> None:
    state.opened = state.selected


def refresh(state: State) -> None:
    state.refreshed = time.monotonic()


def back_out(state: State) -> bool:
    """Escape: closes the innermost layer (confirm strip, then an opened
    service); `False` when there is nothing to back out of."""
    if state.confirm is not None:
        state.confirm = None
    elif state.opened is not None:
        state.opened = None
    else:
        return False
    return True


def view(state: State) -> list[ui.Node]:
    services = state.services
    healthy = sum(s.status == "healthy" for s in services)
    awaiting = sum(s.status == "awaiting" for s in services)
    live = [s.p95 for s in services if s.status != "down"]
    p95 = max(live) if live else 0
    attention = len(services) - healthy
    age = int(time.monotonic() - state.refreshed)

    def on_action(ev: ActionEvent) -> None:
        if ev.act in ("approve", "remove"):
            ask(state, ev.act, ev.item)
        elif ev.act == "restart":
            state.selected = ev.item

    def on_select(ev: SelectEvent) -> None:
        state.selected = ev.item

    def on_activate(ev: ActivateEvent) -> None:
        state.selected = ev.item
        open_selected(state)

    head = ui.card(
        head="Deployments",
        icon="rocket",
        meta=f"production · refreshed {age}s ago",
        end=ui.row(
            ui.tabs(
                [{"id": "all", "label": "All"}, {"id": "attention", "label": f"Attention {attention}"}],
                active=state.tab,
                variant="segmented",
                on_select=lambda ev: setattr(state, "tab", ev.item or "all"),
            ),
            ui.button("Refresh", icon="repeat", keys=["r"], on_click=lambda _: refresh(state)),
            gap="sm",
            align="center",
        ),
        key="head",
    )
    waiting: ui.StatItem = {"label": "Awaiting approval", "value": str(awaiting)}
    if awaiting:
        waiting["tone"] = "pending"
    stats = ui.stats(
        [
            {"label": "Services", "value": str(len(services))},
            {"label": "Healthy", "value": str(healthy), "tone": "success", "sub": f"of {len(services)}"},
            waiting,
            {"label": "Worst p95", "value": f"{p95:.0f} ms", "sub": "last minute"},
        ],
        key="stats",
    )
    table = ui.table(
        COLS,
        table_rows(state),
        selectable=True,
        selected=state.selected,
        empty="Nothing needs attention.",
        key="table",
        on_select=on_select,
        on_activate=on_activate,
        on_action={"approve": on_action, "remove": on_action, "restart": on_action},
    )
    notice = (
        [ui.text([ui.span("Opened "), ui.span(state.opened, "mono")], tone="muted", key="opened")]
        if state.opened
        else []
    )
    return [ui.col(head, stats, table, detail(state), actions(state), *notice, gap="md", key="app")]


def main() -> None:
    state = State(seed())
    rng = random.Random()
    session = tern_sdk.connect(app="dashboard")
    if session is None:
        print(tern_sdk.plain(view(state)))
        return
    with session, session.open(mode="screen", title="Deployments", font="sans") as surface:
        surface.render(view(state))
        next_tick = time.monotonic() + 1
        while True:
            item = session.poll(max(next_tick - time.monotonic(), 0))
            if item is None and time.monotonic() < next_tick:
                break  # end of input
            if time.monotonic() >= next_tick:
                tick(state, rng)
                next_tick = time.monotonic() + 1
            if isinstance(item, Key):
                if (item.ctrl and item.name in ("c", "d")) or item.name == "q":
                    break
                if item.name == "escape":
                    if not back_out(state):
                        break
                elif item.name == "enter":
                    if state.confirm is not None:
                        confirmed(state)
                    else:
                        open_selected(state)
                elif state.confirm is not None:
                    pass  # a confirm strip takes only Enter or Escape
                elif item.name in ("down", "j"):
                    state.move(1)
                elif item.name in ("up", "k"):
                    state.move(-1)
                elif item.name == "a":
                    ask(state, "approve", state.selected)
                elif item.name == "r":
                    refresh(state)
            if surface.closed:
                break
            surface.render(view(state))


if __name__ == "__main__":
    main()
