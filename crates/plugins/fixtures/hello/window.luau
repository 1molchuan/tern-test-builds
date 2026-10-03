-- The window half of the hello fixture: a command, a key bind, an override,
-- routes, chrome formatters, CSS and a workspace.

local tern = require("tern")

tern.command({
	id = "say_hi",
	title = "Say hi",
	icon = "sparkle",
	run = function(cx)
		cx:toast("info", "Hello from a plugin", "hello.say_hi")
	end,
})

tern.bind("ctrl+alt+shift+h", "plugin.hello.say_hi")

tern.override("new_tab", function(cx)
	cx:toast("info", "Hello opens a tab")
	cx:command("new_tab")
	return true
end)

tern.route.open(function(req, _cx)
	if string.sub(req.path, -5) == ".json" then
		return { block = "hello.counter", args = { req.path } }
	end
	return nil
end)

tern.route.link(function(link, cx)
	if string.sub(link.url, 1, 8) == "hello://" then
		cx:toast("info", "Hello link", link.url)
		return { handled = true }
	end
	return nil
end)

tern.chrome.tab_title(function(tab)
	if tab.panes == 1 then
		return "Hello · 1 pane"
	end
	return string.format("Hello · %d panes", tab.panes)
end)

tern.chrome.status(function(_pane)
	return {
		{ text = "hello", icon = "sparkle", tone = "accent", command = "plugin.hello.say_hi" },
	}
end)

tern.css("chrome", [[
#statusline .sl-plugin[data-plugin="hello"] {
	background: #f5c542;
	color: #2b2100;
	border-radius: 4px;
	padding: 0 6px;
}
]])

tern.on("window_start", function(cx)
	if tern.getenv("TERN_HELLO_WORKSPACE") ~= "1" then
		return
	end
	cx.layout:tab({ name = "Hello", split = "right", {}, {} })
end)

tern.command({
	id = "bench",
	title = "Hello bench",
	icon = "gauge",
	run = function(cx)
		local started = tern.now()
		local sum = 0
		for i = 1, 1000000 do
			sum = (sum + i * i) % 1000003
		end
		local took = tern.now() - started
		cx:toast("info", string.format("Bench: %.1f ms", took), string.format("sum %d · jit %s", sum, tostring(tern.runtime.jit)))
	end,
})
