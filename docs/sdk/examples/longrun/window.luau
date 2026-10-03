--!strict
-- longrun, window half: the "Show slow commands" command and its key, and a
-- status line segment naming the command the focused pane is running.

local common = require("./common")

local BLOCK = "longrun.slow"
local ACTION = "plugin.longrun.show"

-- The login shell's name, which is what `pane.program` says at a prompt.
local SHELL = string.match(tern.getenv("SHELL") or "", "([^/]+)$") or ""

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

-- The formatter is pure: Tern caches its answer per input
-- ({pane, cwd, program, title}) and calls it again only when that changes,
-- so it can't show a clock that ticks. It names the running program instead
-- and opens the block, where the elapsed time is live.
tern.chrome.status(function(pane: PaneInfo): { StatusSegment }?
	local program = pane.program
	if program == "" or program == SHELL or common.INTERACTIVE[program] then
		return nil
	end
	return { { text = program, icon = "clock", tone = "muted", command = ACTION } }
end)
