-- The host half of the hello fixture: the `greet` lens, the `counter`
-- block and two pane hooks.

local tern = require("tern")
local ui = tern.ui

-- Lens `greet` (`tern-hello *`): each output line becomes a row of a
-- three-column table, under a badge that flips when clicked.

local function words(text: string): { string }
	local out = {}
	for word in string.gmatch(text, "%S+") do
		table.insert(out, word)
	end
	return out
end

local function badge(text: string, tone: string, action: string)
	local node = ui.badge(text, tone)
	node.p = node.p or {}
	node.p.actions = { click = action }
	return node
end

tern.lens.define("greet", {
	open = function(run, _cx)
		return { args = run.args, rows = {}, flipped = false, status = nil }
	end,
	line = function(state, l)
		local w = words(l.text)
		table.insert(state.rows, { w[1] or "", w[2] or "", w[3] or "" })
	end,
	finish = function(state, status)
		state.status = status
	end,
	view = function(state)
		local cols = {
			{ id = "a", head = "First" },
			{ id = "b", head = "Second" },
			{ id = "c", head = "Third" },
		}
		local label = if state.flipped then "Goodbye" else "Hello"
		return ui.col({
			badge(label, if state.flipped then "warning" else "accent", "flip"),
			ui.table(cols, state.rows),
		})
	end,
	event = function(state, ev, cx)
		if ev.ev == "action" and ev.act == "flip" then
			state.flipped = not state.flipped
			cx:toast("info", if state.flipped then "Goodbye" else "Hello", "hello.greet")
		end
	end,
})

-- Block `counter`: `+`/`-` change the count; ←/→ pick a button and Enter
-- presses it (clicks do too); a control `change` sets it to the form's `n`
-- plus its checked `tags` (when no radio `pick` is checked); `t` starts a
-- one-second timer that adds a "Rang" badge. The count persists through
-- `save`.

tern.block.define("counter", {
	init = function(_cx, args, saved)
		local count = if saved and saved.count then saved.count else tonumber(args[1]) or 0
		return { count = count, selected = "+", source = args[1], rang = false }
	end,
	title = function(state)
		return string.format("Counter %d", state.count)
	end,
	view = function(state, _cx)
		local function button(label: string)
			return badge(label, if state.selected == label then "accent" else "muted", label)
		end
		local buttons = { button("-"), button("+") }
		if state.rang then
			table.insert(buttons, badge("Rang", "warning", "rang"))
		end
		local children = {
			ui.text({ ui.span("Count: ", "muted"), ui.span(tostring(state.count), "strong num") }),
			ui.row(buttons),
		}
		if state.source and tonumber(state.source) == nil then
			table.insert(children, ui.text({ ui.path(state.source) }))
		end
		return { main = ui.col(children) }
	end,
	key = function(state, key, cx)
		local press = key.text or key.name
		if press == "+" or press == "-" then
			state.count += if press == "+" then 1 else -1
			return true
		elseif press == "t" then
			tern.timer(1000, function()
				state.rang = true
				cx:render()
			end)
			return true
		elseif key.name == "left" or key.name == "right" then
			state.selected = if key.name == "left" then "-" else "+"
			return true
		elseif key.name == "enter" then
			state.count += if state.selected == "+" then 1 else -1
			return true
		end
		return false
	end,
	event = function(state, ev, _cx)
		if ev.ev == "action" and (ev.act == "+" or ev.act == "-") then
			state.selected = ev.act
			state.count += if ev.act == "+" then 1 else -1
		elseif ev.ev == "change" and ev.values and ev.values.pick == nil then
			state.count = tonumber(ev.values.n) + #ev.values.tags
		end
	end,
	save = function(state)
		return { count = state.count }
	end,
})

-- Hooks: remember the last finished command; mark shells with HELLO=1
-- (slowly when HELLO_SLOW=1, which the 50 ms spawn budget skips).

tern.on("command_finished", function(ev, _cx)
	tern.kv.set("last", { line = ev.line, status = ev.status })
end)

tern.on("spawn", function(spec)
	if spec.env.HELLO_SLOW == "1" then
		local started = tern.now()
		while tern.now() - started < 200 do
		end
	end
	spec.env.HELLO = "1"
	return spec
end)
