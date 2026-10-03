--!strict
-- longrun, window half: the "Show slow commands" command and its key, and a
-- status line segment with the focused pane's running command and how long
-- it has been running, ticking once a second.

local common = require("./common")

local BLOCK = "longrun.slow"
local ACTION = "plugin.longrun.show"
-- The segment appears once a command has run this long, so quick commands
-- don't flash it.
local SHOW_AFTER_MS = 1000

-- A command running in one of this window's panes.
type Run = {
	program: string,
	started: number, -- tern.now() when it started
}

-- Commands running now, by pane. Only commands this window half saw start:
-- one already running when the plugin loaded has no entry.
local running: { [number]: Run } = {}
-- The focused pane, as the last `focus` event (or `window_start`) said.
local focused: number? = nil
-- The pending tick, while one is scheduled.
local tick: TimerHandle? = nil

local function show(cx: WindowCx)
	-- Focus a Slow Commands block this window already shows, else open one.
	for _, pane in cx.session:panes() do
		if string.find(pane.title, "^Slow Commands") then
			cx.layout:focus(pane.pane)
			return
		end
	end
	if cx:new_block(BLOCK, nil, "tab") == nil then
		cx:toast("error", "Slow Commands is unavailable", "The longrun host half isn't loaded on this host.")
	end
end

tern.command({
	id = "show",
	title = "Show slow commands",
	icon = "clock",
	run = show,
})

tern.bind(if tern.runtime.os == "macos" then "cmd+alt+shift+l" else "ctrl+alt+shift+l", ACTION)

-- Redraws the segment once a second while the focused pane runs a command;
-- stops by itself when it no longer does.
local function schedule()
	if tick ~= nil or focused == nil or running[focused :: number] == nil then
		return
	end
	tick = tern.timer(1000, function()
		tick = nil
		if focused ~= nil and running[focused :: number] ~= nil then
			tern.chrome.refresh()
			schedule()
		end
	end)
end

tern.on("window_start", function(cx: WindowCx)
	focused = cx.session:focused()
	schedule()
end)

tern.on("focus", function(ev: FocusEvent, _cx: WindowCx)
	-- The formatter's input names the pane, so the segment follows focus on
	-- its own; only the clock needs starting.
	focused = ev.pane
	schedule()
end)

tern.on("command_started", function(ev: CommandStartedEvent, _cx: WindowCx)
	if common.interactive(ev.line) then
		return
	end
	running[ev.pane] = { program = common.program(ev.line) or ev.line, started = tern.now() }
	-- The formatter's last answer for this pane's input may be an earlier
	-- run's time; drop it.
	tern.chrome.refresh()
	schedule()
end)

tern.on("command_finished", function(ev: CommandFinishedEvent, _cx: WindowCx)
	if running[ev.pane] ~= nil then
		running[ev.pane] = nil
		tern.chrome.refresh()
	end
end)

tern.on("pane_closed", function(ev: PaneEvent, _cx: WindowCx)
	running[ev.pane] = nil
end)

-- Whole seconds under a minute, then as `common.duration` writes them.
local function elapsed(ms: number): string
	if ms < 60000 then
		return string.format("%ds", ms // 1000)
	end
	return common.duration(ms)
end

-- The formatter's answer depends on the clock, which is not part of its
-- input ({pane, cwd, program, title}), so Tern would keep showing its first
-- answer: the timer above calls `tern.chrome.refresh()` to drop it.
tern.chrome.status(function(pane: PaneInfo): { StatusSegment }?
	local run = running[pane.pane]
	if run == nil then
		return nil
	end
	local ms = tern.now() - run.started
	if ms < SHOW_AFTER_MS then
		return nil
	end
	return {
		{
			text = string.format("%s · %s", run.program, elapsed(ms)),
			icon = "clock",
			tone = "muted",
			command = ACTION,
		},
	}
end)
