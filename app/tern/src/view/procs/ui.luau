-- The task-manager block: sorting, filtering, tree-building/grouping/folding,
-- selection, inspector drawer, ports & file-locks view, performance & history
-- view, column/meter/detail/page formatting, and command routing in Luau over
-- the thin `procs` capability (`ui.cap`). `ui.vlist` pages only the visible
-- rows from `Table`; all presentation and logic live here.

local kit = tern.kit

local LOOK = table.freeze({ icon = "bi", caption = "bl", inline = false, seg = "", tab = "kit-tab", chipX = "chip-x" })
local CHIP = table.freeze({ icon = "bi", caption = "pr-chl" })
local PILL = table.freeze({ icon = "", caption = "bp-l" })
local SWIPED = table.freeze({ icon = "", caption = "" })
local DETAIL = table.freeze({ row = "pr-ft", name = "pr-fn", facts = "pr-ff", detail = "pr-fcmd" })
local FACTS = table.freeze({ row = "ps-row pr-fact", label = "ps-lbl", value = "ps-val pr-fv" })
local METERS = table.freeze({ "cpu", "memory", "gpu" })
local COLUMNS = table.freeze({ "pid", "user", "cpu", "memory", "gpu", "threads", "disk" })
local CELL = table.freeze({
	pid = "pr-c pid",
	user = "pr-c user",
	cpu = "pr-c cpu",
	memory = "pr-c memory",
	gpu = "pr-c gpu",
	threads = "pr-c threads",
	disk = "pr-c disk",
})
local UNITS = table.freeze({ "B", "KB", "MB", "GB", "TB" })
local INTERVALS = table.freeze({ 500, 1000, 2000, 5000 })
local BAR = table.freeze({ cpu = 1, memory = 2 })
local METER_TRACE = 26
local INSP_TRACE = 44
local PERF_TRACE = 72
local PERF_GPU_TRACE = 56
local PAGE_TRACE = 64
local HISTORY = 60
local PAGE_ROWS = 16
local ROW_HEIGHT = 25
local PHONE_ROW_HEIGHT = 56
local ROW_ICON_SIZE = 14
local INSP_ICON_SIZE = 24
local PHONE_ICON_SIZE = 30
local FOOT_ICON_SIZE = 30
local PROJECTED_ROWS = 500
local MAX_PORT_ROWS = 250
local MAX_FILE_ROWS = 200
local MAX_SPIKE_ROWS = 24
local STEPS = table.freeze({ "up", "down", "home", "end", "pageup", "pagedown" })
local FILTER_KEYS = table.freeze({ down = "table", enter = "table", escape = "clear" })
local PORT_FILTER_KEYS = table.freeze({ escape = "clear" })
local LOCK_KEYS = table.freeze({ enter = "submit", escape = "clear" })
local DEFAULT_QUIT_KEYS = table.freeze({ "⌫" })
local DEFAULT_FORCE_KEYS = table.freeze({ "⌘", "⌫" })
local SWIPE = table.freeze({ left = "quit", reveal = table.freeze({ left = 160 }), commit = 0.6 })
local CLOSE = table.freeze({ left = "quit", reveal = table.freeze({ left = 160 }), commit = 0.6, open = false })
local HISTORY_WINDOWS = table.freeze({
	table.freeze({ id = "120", secs = 120, label = "Live" }),
	table.freeze({ id = "600", secs = 600, label = "10m" }),
	table.freeze({ id = "3600", secs = 3600, label = "1h" }),
	table.freeze({ id = "86400", secs = 86400, label = "24h" }),
	table.freeze({ id = "604800", secs = 604800, label = "7d" }),
})

local v = kit.view()
local labels: { [string]: any } = {}
local quitKeys: { string } = DEFAULT_QUIT_KEYS
local forceKeys: { string } = DEFAULT_FORCE_KEYS
local columns: { any } = {}
local colByCode: { [string]: any } = {}
local handle: any = nil
local snap: any = nil
local frame: any = {}
local typed = ""
local swiped: string? = nil
local keymaps: { [number]: any } = {}
local tabs: any = nil
local modes: any = nil
local phoneModes: any = nil
local historyWindows: any = nil
local rowActions: any = nil
local rowOn: any = nil
local lastMirrorJson = ""
local lastSyncedRows = ""

-- View state owned in Luau.
local st = {
	selected = {} :: { [number]: number | string }, -- pid -> born
	cursor = nil :: number?,
	anchor = nil :: number?,
	shut = {} :: { [number]: boolean },
	groupShut = {} :: { [string]: boolean }, -- false = expanded; nil/true = folded
	query = "",
	typing = false,
	tab = "processes" :: string, -- "processes" | "ports" | "perf"
	group = false,
	scope = "all" :: string, -- "all" | "tern" | "listening"
	inspectorOpen = false,
	inspectorTab = "overview" :: string, -- "overview" | "ports" | "files"
	inspectedPid = nil :: number?,
	procTrace = {} :: { [number]: { cpu: { number }, mem: { number } } },
	historyWindow = 120,
	lockPath = "",
	lockTyping = false,
	page = nil :: { pid: number, name: string, cpu: { number }, seq: number, gone: boolean }?,
	lastSeq = nil :: number?,
	lastPops = 0,
	lastFilterSeq = 0,
	lastBlockTree = false,
}

-- Computed arrangement & lookups for current snapshot + settings.
local arranged: { any } = {}
local rowOfPid: { [number]: number } = {}
local procByPid: { [number]: any } = {}
local listeningPortsByPid: { [number]: { number } } = {}
local allPortsByPid: { [number]: { any } } = {}
local anomalyByPid: { [number]: any } = {}
local paneByPid: { [number]: any } = {}
local groupTotalsByLeaderPid: { [number]: any } = {}
local scopeCounts = { all = 0, tern = 0, listening = 0 }

-- ------------------------------------------------------------------- json

local JSON_ESC = table.freeze({
	['"'] = '\\"',
	["\\"] = "\\\\",
	["\b"] = "\\b",
	["\f"] = "\\f",
	["\n"] = "\\n",
	["\r"] = "\\r",
	["\t"] = "\\t",
})

local function jsonStr(s: string): string
	return '"' .. string.gsub(s, '[%z\1-\31\\"]', function(ch)
		return JSON_ESC[ch] or string.format("\\u%04x", string.byte(ch))
	end) .. '"'
end

local function isArray(t: { [any]: any }): boolean
	local n = 0
	for k in pairs(t) do
		if type(k) ~= "number" or k < 1 or k % 1 ~= 0 then
			return false
		end
		n += 1
	end
	return n == #t
end

local function jsonEncode(val: any): string
	local ty = type(val)
	if val == nil then
		return "null"
	elseif ty == "boolean" or ty == "number" then
		return tostring(val)
	elseif ty == "string" then
		return jsonStr(val)
	elseif ty == "table" then
		local out = {}
		if isArray(val) then
			for i = 1, #val do
				out[i] = jsonEncode(val[i])
			end
			return "[" .. table.concat(out, ",") .. "]"
		end
		for k, valItem in pairs(val) do
			if valItem ~= nil then
				table.insert(out, jsonStr(tostring(k)) .. ":" .. jsonEncode(valItem))
			end
		end
		return "{" .. table.concat(out, ",") .. "}"
	end
	return "null"
end

local function jsonDecode(src: string): any
	local pos = 1
	local len = #src
	local parseVal

	local function skipWs()
		local _, nxt = string.find(src, "^[ \t\r\n]+", pos)
		if nxt then
			pos = nxt + 1
		end
	end

	local function parseString(): string
		pos += 1
		local chunks = {}
		while pos <= len do
			local ch = string.sub(src, pos, pos)
			if ch == '"' then
				pos += 1
				return table.concat(chunks)
			elseif ch == "\\" then
				pos += 1
				local esc = string.sub(src, pos, pos)
				pos += 1
				if esc == '"' or esc == "\\" or esc == "/" then
					table.insert(chunks, esc)
				elseif esc == "n" then
					table.insert(chunks, "\n")
				elseif esc == "r" then
					table.insert(chunks, "\r")
				elseif esc == "t" then
					table.insert(chunks, "\t")
				elseif esc == "b" then
					table.insert(chunks, "\b")
				elseif esc == "f" then
					table.insert(chunks, "\f")
				elseif esc == "u" then
					local hex = string.sub(src, pos, pos + 3)
					pos += 4
					local code = tonumber(hex, 16)
					if code then
						table.insert(chunks, utf8.char(code))
					end
				end
			else
				local nxt = string.find(src, '[\\"]', pos)
				if not nxt then
					table.insert(chunks, string.sub(src, pos))
					pos = len + 1
					break
				end
				if nxt > pos then
					table.insert(chunks, string.sub(src, pos, nxt - 1))
				end
				pos = nxt
			end
		end
		return table.concat(chunks)
	end

	local function parseObj()
		pos += 1
		local obj = {}
		skipWs()
		if string.sub(src, pos, pos) == "}" then
			pos += 1
			return obj
		end
		while pos <= len do
			skipWs()
			local k = parseString()
			skipWs()
			if string.sub(src, pos, pos) == ":" then
				pos += 1
			end
			obj[k] = parseVal()
			skipWs()
			local ch = string.sub(src, pos, pos)
			if ch == "," then
				pos += 1
			elseif ch == "}" then
				pos += 1
				break
			else
				break
			end
		end
		return obj
	end

	local function parseArr()
		pos += 1
		local arr = {}
		skipWs()
		if string.sub(src, pos, pos) == "]" then
			pos += 1
			return arr
		end
		while pos <= len do
			table.insert(arr, parseVal())
			skipWs()
			local ch = string.sub(src, pos, pos)
			if ch == "," then
				pos += 1
			elseif ch == "]" then
				pos += 1
				break
			else
				break
			end
		end
		return arr
	end

	parseVal = function()
		skipWs()
		local ch = string.sub(src, pos, pos)
		if ch == "{" then
			return parseObj()
		elseif ch == "[" then
			return parseArr()
		elseif ch == '"' then
			return parseString()
		elseif ch == "t" then
			pos += 4
			return true
		elseif ch == "f" then
			pos += 5
			return false
		elseif ch == "n" then
			pos += 4
			return nil
		else
			local s, e = string.find(src, "^%-?%d+%.?%d*[eE]?[%+%-]?%d*", pos)
			if s and e then
				pos = e + 1
				return tonumber(string.sub(src, s, e))
			end
		end
		return nil
	end

	local ok, res = pcall(parseVal)
	return if ok then res else nil
end

-- ------------------------------------------------------------------- units & formatting

-- `text` in place of `slot`, as written: `%` is special in a `gsub`
-- replacement string, and translated labels, process names and filters hold it.
local function fill(tmpl: string, slot: string, text: string): string
	return (string.gsub(tmpl, slot, function()
		return text
	end))
end

local function trim(s: string): string
	return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

local function formatSize(bytes: number): string
	local value = math.max(0, bytes)
	local unit = 1
	while value >= 1024 and unit < #UNITS do
		value /= 1024
		unit += 1
	end
	if unit == 1 then
		local tmpl = labels.unitB or "__VAL__ B"
		return fill(tmpl, "__VAL__", tostring(math.floor(value)))
	elseif value < 10 then
		return string.format("%.1f %s", value, UNITS[unit])
	end
	return string.format("%.0f %s", value, UNITS[unit])
end

local function formatRate(bytes: number): string
	if bytes <= 0 then
		return ""
	end
	local tmpl = labels.unitRate or "__VAL__/s"
	return fill(tmpl, "__VAL__", formatSize(bytes))
end

local function formatRateAlways(bytes: number): string
	local tmpl = labels.unitRate or "__VAL__/s"
	return fill(tmpl, "__VAL__", formatSize(math.max(0, bytes)))
end

local function formatShare(pct: number): string
	return string.format("%.1f", math.max(0, pct))
end

local function formatPct(share: number): number
	return math.floor(math.clamp(share, 0, 1) * 100 + 0.5)
end

local function stateClass(state: string): string
	if state == "running" then
		return "run"
	elseif state == "stopped" then
		return "stop"
	elseif state == "zombie" then
		return "zombie"
	end
	return "rest"
end

local function stateLabel(state: string): string
	if state == "running" then
		return labels.stateRunning or "running"
	elseif state == "sleeping" then
		return labels.stateSleeping or "sleeping"
	elseif state == "idle" then
		return labels.stateIdle or "idle"
	elseif state == "stopped" then
		return labels.stateStopped or "stopped"
	elseif state == "zombie" then
		return labels.stateZombie or "zombie"
	end
	return labels.stateOther or "other"
end

local function pressureLabel(p: string?): string
	if p == "critical" then
		return labels.perfPressureCritical or "Critical"
	elseif p == "elevated" then
		return labels.perfPressureElevated or "Elevated"
	end
	return labels.perfPressureNormal or "Normal"
end

local function eventKindLabel(kind: string?): string
	if kind == "cpu_spike" then
		return "CPU spike"
	elseif kind == "memory_pressure" then
		return "Memory pressure"
	elseif kind == "memory_jump" then
		return "Memory jump"
	end
	return kind or "Spike"
end

local function socketStateLabel(s: string?): string
	if not s or s == "" then
		return ""
	end
	return string.upper(s)
end

local function formatAge(sec: number, compact: boolean): string
	local s = math.max(0, math.floor(sec))
	if s < 60 then
		return if compact then "now" else "just now"
	elseif s < 3600 then
		local m = math.floor(s / 60)
		return if compact then tostring(m) .. "m" elseif m == 1 then "1 minute ago" else tostring(m) .. " minutes ago"
	elseif s < 86400 then
		local h = math.floor(s / 3600)
		return if compact then tostring(h) .. "h" elseif h == 1 then "1 hour ago" else tostring(h) .. " hours ago"
	elseif s < 604800 then
		local d = math.floor(s / 86400)
		return if compact then tostring(d) .. "d" elseif d == 1 then "yesterday" else tostring(d) .. " days ago"
	elseif s < 2592000 then
		local w = math.floor(s / 604800)
		return if compact then tostring(w) .. "w" elseif w == 1 then "1 week ago" else tostring(w) .. " weeks ago"
	elseif s < 31536000 then
		local mo = math.floor(s / 2592000)
		return if compact then tostring(mo) .. "mo" elseif mo == 1 then "1 month ago" else tostring(mo) .. " months ago"
	end
	local y = math.floor(s / 31536000)
	return if compact then tostring(y) .. "y" elseif y == 1 then "1 year ago" else tostring(y) .. " years ago"
end

local function formatArgs(cmd: { string }?): string
	if not cmd then
		return ""
	end
	local out = {}
	local totalLen = 0
	for i = 2, math.min(9, #cmd) do
		local arg = cmd[i]
		local short = arg
		if string.sub(arg, 1, 1) == "/" then
			short = string.match(arg, "([^/]+)$") or arg
		end
		if #out > 0 then
			totalLen += 1
		end
		totalLen += #short
		table.insert(out, short)
		if totalLen > 120 then
			break
		end
	end
	return table.concat(out, " ")
end

local function commandLine(p: any): string
	if p.cmd and #p.cmd > 0 then
		return table.concat(p.cmd, " ")
	end
	return p.exe or ""
end

local function formatEvery(ms: number): string
	if ms % 1000 == 0 then
		return fill(labels.everySec or "__VAL__ s", "__VAL__", tostring(math.floor(ms / 1000)))
	end
	return fill(labels.everyFrac or "__VAL__ s", "__VAL__", tostring(ms / 1000))
end

local function formatHelpers(n: number): string
	if n == 1 then
		return labels.oneHelper or "1 helper"
	end
	return fill(labels.nHelpers or "__N__ helpers", "__N__", tostring(n))
end

local function formatSpan(ms: number): string
	local secs = math.floor(HISTORY * ms / 1000)
	if secs == 60 then
		return labels.spanOneMin or "CPU · last minute"
	elseif secs >= 60 and secs % 60 == 0 then
		return fill(labels.spanMin or "__N__ min", "__N__", tostring(math.floor(secs / 60)))
	end
	return fill(labels.spanSec or "__N__ s", "__N__", tostring(secs))
end

local function formatPortList(ports: { number }?, limit: number?): string
	if not ports or #ports == 0 then
		return ""
	end
	local cap = limit or #ports
	local out = {}
	local n = math.min(#ports, cap)
	for i = 1, n do
		table.insert(out, ":" .. tostring(ports[i]))
	end
	local s = table.concat(out, " ")
	if #ports > cap then
		s ..= " +" .. tostring(#ports - cap)
	end
	return s
end

local function isListeningPort(pt: any): boolean
	local stUp = string.upper(pt.state or "")
	if stUp == "LISTEN" or stUp == "LISTENING" then
		return true
	end
	local protoUp = string.upper(pt.proto or "")
	if protoUp == "UDP" and (pt.remotePort == nil or pt.remotePort == 0) then
		return true
	end
	return false
end

local function appGroupOf(p: any): (string, string)
	local exe = p.exe
	if type(exe) == "string" and exe ~= "" then
		local bundle = string.match(exe, "/([^/]+)%.app/") or string.match(exe, "^([^/]+)%.app/")
		if bundle and bundle ~= "" then
			return "app:" .. string.lower(bundle), bundle
		end
		local base = string.match(exe, "([^/\\]+)$") or exe
		local stem = string.gsub(base, "%.[eE][xX][eE]$", "")
		if stem ~= "" then
			return "bin:" .. string.lower(stem), stem
		end
	end
	local name = p.name or ""
	local stem = string.gsub(name, "%.[eE][xX][eE]$", "")
	return "name:" .. string.lower(stem), stem
end

local function processFacts(p: any): string
	local out = { fill(labels.factPid or "PID __VAL__", "__VAL__", tostring(p.pid)) }
	if p.parent then
		local par = procByPid[p.parent]
		local pName = if par then " (" .. par.name .. ")" else ""
		local s = fill(labels.factParent or "parent __P____N__", "__P__", tostring(p.parent))
		s = fill(s, "__N__", pName)
		table.insert(out, s)
	end
	if p.user then
		table.insert(out, p.user)
	end
	table.insert(out, stateLabel(p.state))
	if p.started and p.started > 0 and snap and snap.now then
		local ago = formatAge(snap.now - p.started, false)
		table.insert(out, fill(labels.factStarted or "started __AGO__", "__AGO__", ago))
	end
	if p.threads then
		table.insert(out, fill(labels.factThreads or "__N__ threads", "__N__", tostring(p.threads)))
	end
	if p.gpuMemory and p.gpuMemory > 0 then
		table.insert(out, fill(labels.factGpuMem or "GPU __VAL__", "__VAL__", formatSize(p.gpuMemory)))
	end
	local diskSum = (p.diskRead or 0) + (p.diskWrite or 0)
	if diskSum > 0 then
		local s = fill(labels.factDisk or "disk __R__ / __W__", "__R__", formatSize(p.diskRead or 0))
		s = fill(s, "__W__", formatSize(p.diskWrite or 0))
		table.insert(out, s)
	end
	return table.concat(out, " · ")
end

-- ------------------------------------------------------------------- derived indices & query matching

local function rebuildIndices()
	procByPid = {}
	listeningPortsByPid = {}
	allPortsByPid = {}
	anomalyByPid = {}
	paneByPid = {}
	scopeCounts = { all = 0, tern = 0, listening = 0 }

	if not snap or not snap.procs then
		return
	end
	local procs = snap.procs
	scopeCounts.all = #procs

	local childrenByPid: { [number]: { number } } = {}
	for _, p in procs do
		procByPid[p.pid] = p
		if p.parent and p.parent ~= p.pid then
			local list = childrenByPid[p.parent]
			if not list then
				list = {}
				childrenByPid[p.parent] = list
			end
			table.insert(list, p.pid)
		end
	end

	-- Ports by PID (all + deduplicated listening ports)
	if snap.ports then
		local seenListen: { [number]: { [number]: boolean } } = {}
		for _, pt in snap.ports do
			local pid = pt.pid
			if pid then
				local allList = allPortsByPid[pid]
				if not allList then
					allList = {}
					allPortsByPid[pid] = allList
				end
				table.insert(allList, pt)
				if isListeningPort(pt) and pt.localPort and pt.localPort > 0 then
					local seen = seenListen[pid]
					if not seen then
						seen = {}
						seenListen[pid] = seen
					end
					if not seen[pt.localPort] then
						seen[pt.localPort] = true
						local lList = listeningPortsByPid[pid]
						if not lList then
							lList = {}
							listeningPortsByPid[pid] = lList
						end
						table.insert(lList, pt.localPort)
					end
				end
			end
		end
		for _, lList in pairs(listeningPortsByPid) do
			table.sort(lList)
		end
	end

	-- Anomalies by PID
	if snap.anomalies then
		for _, a in snap.anomalies do
			local p = a.pid and procByPid[a.pid]
			if p and a.memRising and (a.born == nil or a.born == 0 or p.born == a.born) then
				anomalyByPid[a.pid] = a
			end
		end
	end

	-- Tern pane membership by walking snap.paneRoots down the process tree
	if snap.paneRoots then
		local rootSet: { [number]: any } = {}
		for _, pr in snap.paneRoots do
			if pr.pid then
				rootSet[pr.pid] = pr
			end
		end
		for _, pr in snap.paneRoots do
			if pr.pid and procByPid[pr.pid] then
				paneByPid[pr.pid] = pr
				local queue = { pr.pid }
				local head = 1
				while head <= #queue do
					local cur = queue[head]
					head += 1
					local kids = childrenByPid[cur]
					if kids then
						for _, cpid in kids do
							if not rootSet[cpid] and not paneByPid[cpid] then
								paneByPid[cpid] = pr
								table.insert(queue, cpid)
							end
						end
					end
				end
			end
		end
	end

	-- Scope counts
	local ternCount, listenCount = 0, 0
	for _, p in procs do
		if paneByPid[p.pid] then
			ternCount += 1
		end
		local lp = listeningPortsByPid[p.pid]
		if lp and #lp > 0 then
			listenCount += 1
		end
	end
	scopeCounts.tern = ternCount
	scopeCounts.listening = listenCount
end

local function pidHasPortMatch(pid: number, needle: string): boolean
	local pts = allPortsByPid[pid]
	if not pts then
		return false
	end
	for _, pt in pts do
		if pt.localPort and string.sub(tostring(pt.localPort), 1, #needle) == needle then
			return true
		end
		if pt.remotePort and string.sub(tostring(pt.remotePort), 1, #needle) == needle then
			return true
		end
	end
	return false
end

local function parseThreshold(raw: string, isMem: boolean): number?
	local numStr, suffix = string.match(raw, "^(%d+%.?%d*)([kmgt]?i?b?)$")
	if not numStr then
		return nil
	end
	local n = tonumber(numStr)
	if not n then
		return nil
	end
	if not isMem then
		return n
	end
	if suffix == "g" or suffix == "gb" or suffix == "gib" then
		return n * 1024 * 1024 * 1024
	elseif suffix == "k" or suffix == "kb" or suffix == "kib" then
		return n * 1024
	elseif suffix == "t" or suffix == "tb" or suffix == "tib" then
		return n * 1024 * 1024 * 1024 * 1024
	end
	-- Default unit for mem>N is MiB
	return n * 1024 * 1024
end

local function procMatchesToken(p: any, tok: string): boolean
	-- Structured filters
	local portVal = string.match(tok, "^port:(.+)$")
	if portVal then
		return pidHasPortMatch(p.pid, portVal)
	end
	local cwdVal = string.match(tok, "^cwd:(.+)$")
	if cwdVal then
		return type(p.cwd) == "string" and string.find(string.lower(p.cwd), cwdVal, 1, true) ~= nil
	end
	local userVal = string.match(tok, "^user:(.+)$")
	if userVal then
		return type(p.user) == "string" and string.find(string.lower(p.user), userVal, 1, true) ~= nil
	end
	local stateVal = string.match(tok, "^state:(.+)$")
	if stateVal then
		local stRaw = string.lower(p.state or "")
		local stLbl = string.lower(stateLabel(p.state or ""))
		return string.find(stRaw, stateVal, 1, true) ~= nil or string.find(stLbl, stateVal, 1, true) ~= nil
	end
	local pidVal = string.match(tok, "^pid:(.+)$")
	if pidVal then
		local pidStr = tostring(p.pid)
		return string.sub(pidStr, 1, #pidVal) == pidVal
	end
	local cpuOp, cpuRaw = string.match(tok, "^cpu(>=?)(.+)$")
	if cpuOp and cpuRaw then
		local thr = parseThreshold(cpuRaw, false)
		if thr ~= nil then
			local val = p.cpu or 0
			return if cpuOp == ">=" then val >= thr else val > thr
		end
	end
	local memOp, memRaw = string.match(tok, "^mem(>=?)(.+)$")
	if memOp and memRaw then
		local thr = parseThreshold(memRaw, true)
		if thr ~= nil then
			local val = p.memory or 0
			return if memOp == ">=" then val >= thr else val > thr
		end
	end

	-- Leading `:3000` shorthand for port matching
	local colonPort = string.match(tok, "^:(%d+)$")
	if colonPort and pidHasPortMatch(p.pid, colonPort) then
		return true
	end
	if string.match(tok, "^%d+$") then
		local pidStr = tostring(p.pid)
		if string.sub(pidStr, 1, #tok) == tok then
			return true
		end
		if pidHasPortMatch(p.pid, tok) then
			return true
		end
	end
	if string.find(string.lower(p.name), tok, 1, true) then
		return true
	end
	if p.user and string.find(string.lower(p.user), tok, 1, true) then
		return true
	end
	if type(p.cwd) == "string" and string.find(string.lower(p.cwd), tok, 1, true) then
		return true
	end
	if p.cmd then
		for _, arg in p.cmd do
			if string.find(string.lower(arg), tok, 1, true) then
				return true
			end
		end
	end
	return false
end

local function procMatches(p: any, q: string): boolean
	if q == "" then
		return true
	end
	local anyToken = false
	for tok in string.gmatch(q, "%S+") do
		anyToken = true
		if not procMatchesToken(p, tok) then
			return false
		end
	end
	return anyToken
end

local function procInScope(p: any): boolean
	if st.scope == "tern" then
		return paneByPid[p.pid] ~= nil
	elseif st.scope == "listening" then
		local lp = listeningPortsByPid[p.pid]
		return lp ~= nil and #lp > 0
	end
	return true
end

-- ------------------------------------------------------------------- arrange (sort, filter, tree, group)

local function makeComparator(procs: { any }, block: any)
	local sortCol = block.sort or "cpu"
	local desc = block.descending ~= false
	local names: { [number]: string } = {}
	if sortCol == "name" then
		for i, p in procs do
			names[i] = string.lower(p.name)
		end
	end
	return function(ia: number, ib: number): boolean
		local a, b = procs[ia], procs[ib]
		local cmp = 0
		if sortCol == "name" then
			if names[ia] ~= names[ib] then
				cmp = if names[ia] < names[ib] then -1 else 1
			end
		elseif sortCol == "pid" then
			if a.pid ~= b.pid then
				cmp = if a.pid < b.pid then -1 else 1
			end
		elseif sortCol == "user" then
			local ua, ub = a.user, b.user
			if ua ~= ub then
				if ua == nil then
					cmp = -1
				elseif ub == nil then
					cmp = 1
				else
					cmp = if ua < ub then -1 else 1
				end
			end
		elseif sortCol == "cpu" then
			if a.cpu ~= b.cpu then
				cmp = if a.cpu < b.cpu then -1 else 1
			end
		elseif sortCol == "memory" then
			if a.memory ~= b.memory then
				cmp = if a.memory < b.memory then -1 else 1
			end
		elseif sortCol == "gpu" then
			local ga, gb = a.gpu or -1.0, b.gpu or -1.0
			if ga ~= gb then
				cmp = if ga < gb then -1 else 1
			end
		elseif sortCol == "threads" then
			local ta, tb = a.threads, b.threads
			if ta ~= tb then
				if ta == nil then
					cmp = -1
				elseif tb == nil then
					cmp = 1
				else
					cmp = if ta < tb then -1 else 1
				end
			end
		elseif sortCol == "disk" then
			local da = (a.diskRead or 0) + (a.diskWrite or 0)
			local db = (b.diskRead or 0) + (b.diskWrite or 0)
			if da ~= db then
				cmp = if da < db then -1 else 1
			end
		end
		if cmp ~= 0 then
			if desc then
				return cmp > 0
			end
			return cmp < 0
		end
		return a.pid < b.pid
	end
end

local function makeGroupComparator(block: any)
	local sortCol = block.sort or "cpu"
	local desc = block.descending ~= false
	return function(ga: any, gb: any): boolean
		local cmp = 0
		if sortCol == "name" then
			if ga.lowerLabel ~= gb.lowerLabel then
				cmp = if ga.lowerLabel < gb.lowerLabel then -1 else 1
			end
		elseif sortCol == "pid" then
			if ga.leader.pid ~= gb.leader.pid then
				cmp = if ga.leader.pid < gb.leader.pid then -1 else 1
			end
		elseif sortCol == "user" then
			local ua, ub = ga.leader.user, gb.leader.user
			if ua ~= ub then
				if ua == nil then
					cmp = -1
				elseif ub == nil then
					cmp = 1
				else
					cmp = if ua < ub then -1 else 1
				end
			end
		elseif sortCol == "cpu" then
			if ga.cpu ~= gb.cpu then
				cmp = if ga.cpu < gb.cpu then -1 else 1
			end
		elseif sortCol == "memory" then
			if ga.memory ~= gb.memory then
				cmp = if ga.memory < gb.memory then -1 else 1
			end
		elseif sortCol == "gpu" then
			local va = if ga.hasGpu then ga.gpu else -1.0
			local vb = if gb.hasGpu then gb.gpu else -1.0
			if va ~= vb then
				cmp = if va < vb then -1 else 1
			end
		elseif sortCol == "threads" then
			local ta = if ga.hasThreads then ga.threads else nil
			local tb = if gb.hasThreads then gb.threads else nil
			if ta ~= tb then
				if ta == nil then
					cmp = -1
				elseif tb == nil then
					cmp = 1
				else
					cmp = if ta < tb then -1 else 1
				end
			end
		elseif sortCol == "disk" then
			if ga.disk ~= gb.disk then
				cmp = if ga.disk < gb.disk then -1 else 1
			end
		end
		if cmp ~= 0 then
			if desc then
				return cmp > 0
			end
			return cmp < 0
		end
		return ga.leader.pid < gb.leader.pid
	end
end

local function computeArrangement()
	arranged = {}
	rowOfPid = {}
	groupTotalsByLeaderPid = {}
	rebuildIndices()
	if not snap or not snap.procs or #snap.procs == 0 then
		return
	end
	local procs = snap.procs
	local block = (snap.settings and snap.settings.block) or { sort = "cpu", descending = true, tree = false }
	local q = st.query
	local filtered = q ~= ""
	local orderCmp = makeComparator(procs, block)
	local matched = {}
	for i, p in procs do
		matched[i] = procInScope(p) and procMatches(p, q)
	end

	-- Group mode (desktop, when not tree)
	if st.group and not block.tree then
		local byKey: { [string]: { key: string, label: string, indices: { number } } } = {}
		local groupList: { any } = {}
		for i = 1, #procs do
			if matched[i] then
				local p = procs[i]
				local gKey, gLabel = appGroupOf(p)
				local bucket = byKey[gKey]
				if not bucket then
					bucket = { key = gKey, label = gLabel, indices = {} }
					byKey[gKey] = bucket
					table.insert(groupList, bucket)
				end
				table.insert(bucket.indices, i)
			end
		end
		local groups: { any } = {}
		for _, bucket in groupList do
			local indices = bucket.indices
			table.sort(indices, orderCmp)
			local memberPids: { [number]: boolean } = {}
			for _, idx in indices do
				memberPids[procs[idx].pid] = true
			end
			-- Prefer a root member (whose parent is outside this group) as leader
			local leaderIdx = indices[1]
			for _, idx in indices do
				local par = procs[idx].parent
				if not par or not memberPids[par] then
					leaderIdx = idx
					break
				end
			end
			local leader = procs[leaderIdx]
			local cpuSum, memSum, gpuSum, diskSum, threadSum = 0, 0, 0, 0, 0
			local hasGpu, hasThreads = false, false
			local portSet: { [number]: boolean } = {}
			local ports: { number } = {}
			local anyAnomaly = false
			for _, idx in indices do
				local m = procs[idx]
				cpuSum += m.cpu or 0
				memSum += m.memory or 0
				if m.gpu ~= nil then
					hasGpu = true
					gpuSum += m.gpu
				end
				diskSum += (m.diskRead or 0) + (m.diskWrite or 0)
				if m.threads ~= nil then
					hasThreads = true
					threadSum += m.threads
				end
				local lp = listeningPortsByPid[m.pid]
				if lp then
					for _, pn in lp do
						if not portSet[pn] then
							portSet[pn] = true
							table.insert(ports, pn)
						end
					end
				end
				if anomalyByPid[m.pid] then
					anyAnomaly = true
				end
			end
			table.sort(ports)
			local gObj = {
				key = bucket.key,
				label = bucket.label,
				lowerLabel = string.lower(bucket.label),
				leader = leader,
				leaderIdx = leaderIdx,
				indices = indices,
				count = #indices,
				cpu = cpuSum,
				memory = memSum,
				gpu = gpuSum,
				hasGpu = hasGpu,
				disk = diskSum,
				threads = threadSum,
				hasThreads = hasThreads,
				ports = ports,
				anyAnomaly = anyAnomaly,
			}
			if #indices > 1 then
				groupTotalsByLeaderPid[leader.pid] = gObj
			end
			table.insert(groups, gObj)
		end
		table.sort(groups, makeGroupComparator(block))
		for _, g in groups do
			local hasKids = g.count > 1
			local isShut = hasKids and (not filtered) and (st.groupShut[g.key] ~= false)
			local rIdx = #arranged + 1
			arranged[rIdx] = {
				proc = g.leader,
				pid = g.leader.pid,
				depth = 0,
				kids = hasKids,
				helpers = g.count - 1,
				shut = isShut,
				context = false,
				groupKey = if hasKids then g.key else nil,
			}
			rowOfPid[g.leader.pid] = rIdx
			if hasKids and not isShut then
				for _, idx in g.indices do
					if idx ~= g.leaderIdx then
						local m = procs[idx]
						local cIdx = #arranged + 1
						arranged[cIdx] = {
							proc = m,
							pid = m.pid,
							depth = 1,
							kids = false,
							helpers = 0,
							shut = false,
							context = false,
						}
						rowOfPid[m.pid] = cIdx
					end
				end
			end
		end
		return
	end

	-- Flat list mode
	if not block.tree then
		local list = {}
		for i = 1, #procs do
			if matched[i] then
				table.insert(list, i)
			end
		end
		table.sort(list, orderCmp)
		for idx, i in list do
			local p = procs[i]
			arranged[idx] = {
				proc = p,
				pid = p.pid,
				depth = 0,
				kids = false,
				helpers = 0,
				shut = false,
				context = false,
			}
			rowOfPid[p.pid] = idx
		end
		return
	end

	-- Tree mode
	local indexByPid = {}
	for i, p in procs do
		indexByPid[p.pid] = i
	end
	local function parentOf(i: number): number?
		local pp = procs[i].parent
		if pp and pp ~= procs[i].pid then
			return indexByPid[pp]
		end
		return nil
	end
	local kept = {}
	for i = 1, #procs do
		kept[i] = matched[i]
	end
	if filtered or st.scope ~= "all" then
		for i = 1, #procs do
			if matched[i] then
				local at = parentOf(i)
				local steps = 0
				while at and not kept[at] and steps < #procs do
					kept[at] = true
					at = parentOf(at)
					steps += 1
				end
			end
		end
	end
	local kids: { [number]: { number } } = {}
	local roots = {}
	for i = 1, #procs do
		kids[i] = {}
	end
	for i = 1, #procs do
		if kept[i] then
			local p = parentOf(i)
			if p and kept[p] then
				table.insert(kids[p], i)
			else
				table.insert(roots, i)
			end
		end
	end
	table.sort(roots, orderCmp)
	for i = 1, #procs do
		if #kids[i] > 1 then
			table.sort(kids[i], orderCmp)
		end
	end

	local seen = {}
	local function walk(rootIdx: number)
		local stack = { { rootIdx, 0, true } }
		while #stack > 0 do
			local item = table.remove(stack) :: { any }
			local i, depth, shown = item[1], item[2], item[3]
			if not seen[i] then
				seen[i] = true
				local p = procs[i]
				local klist = kids[i]
				local hasKids = #klist > 0
				local isShut = hasKids and (not filtered) and (st.shut[p.pid] == true)
				if shown then
					local idx = #arranged + 1
					arranged[idx] = {
						proc = p,
						pid = p.pid,
						depth = depth,
						kids = hasKids,
						helpers = #klist,
						shut = isShut,
						context = not matched[i],
					}
					rowOfPid[p.pid] = idx
				end
				local open = shown and (filtered or not (st.shut[p.pid] == true))
				for k = #klist, 1, -1 do
					table.insert(stack, { klist[k], depth + 1, open })
				end
			end
		end
	end
	for _, r in roots do
		walk(r)
	end
	local stray = {}
	for i = 1, #procs do
		if kept[i] and not seen[i] then
			table.insert(stray, i)
		end
	end
	if #stray > 0 then
		table.sort(stray, orderCmp)
		for _, i in stray do
			walk(i)
		end
	end
end

local function descendantsOf(pid: number): { any }
	if not snap or not snap.procs then
		return {}
	end
	local children: { [number]: { any } } = {}
	for _, p in snap.procs do
		if p.parent and p.parent ~= p.pid then
			if not children[p.parent] then
				children[p.parent] = {}
			end
			table.insert(children[p.parent], p)
		end
	end
	local out = {}
	local seen = { [pid] = true }
	local queue = { pid }
	local head = 1
	while head <= #queue do
		local cur = queue[head]
		head += 1
		local list = children[cur]
		if list then
			for _, child in list do
				if not seen[child.pid] then
					seen[child.pid] = true
					table.insert(out, child)
					table.insert(queue, child.pid)
				end
			end
		end
	end
	return out
end

-- ------------------------------------------------------------------- selection & actions

local function selectedPids(): { number }
	local out = {}
	for pid in pairs(st.selected) do
		if rowOfPid[pid] then
			table.insert(out, pid)
		end
	end
	table.sort(out)
	return out
end

local function pickedProcs(): { any }
	local indices = {}
	for pid in pairs(st.selected) do
		local idx = rowOfPid[pid]
		if idx then
			table.insert(indices, idx)
		end
	end
	table.sort(indices)
	local out = {}
	for _, idx in indices do
		table.insert(out, arranged[idx].proc)
	end
	return out
end

local function recordProcTrace(pid: number, p: any)
	local tr = st.procTrace[pid]
	if not tr then
		tr = { cpu = {}, mem = {} }
		st.procTrace[pid] = tr
	end
	table.insert(tr.cpu, p.cpu or 0)
	if #tr.cpu > HISTORY then
		table.remove(tr.cpu, 1)
	end
	table.insert(tr.mem, p.memory or 0)
	if #tr.mem > HISTORY then
		table.remove(tr.mem, 1)
	end
end

local function reconcileSample()
	if not snap then
		st.selected = {}
		st.cursor = nil
		st.anchor = nil
		st.inspectedPid = nil
		return
	end
	local byPid = {}
	for _, p in snap.procs do
		byPid[p.pid] = p
	end
	if st.lastSeq ~= snap.seq then
		st.lastSeq = snap.seq
		for pid, born in pairs(st.selected) do
			local p = byPid[pid]
			if not p or (born ~= 0 and p.born ~= born) then
				st.selected[pid] = nil
			end
		end
		if st.cursor and not byPid[st.cursor] then
			st.cursor = nil
		end
		if st.anchor and not byPid[st.anchor] then
			st.anchor = nil
		end
		if st.inspectedPid and not byPid[st.inspectedPid] then
			st.inspectedPid = nil
		end
		-- Prune dead PIDs from procTrace and append fresh readings for every live
		-- process so opening the Inspector immediately shows a live CPU trace.
		for pid in pairs(st.procTrace) do
			if not byPid[pid] then
				st.procTrace[pid] = nil
			end
		end
		for _, p in snap.procs do
			recordProcTrace(p.pid, p)
		end
		if st.page then
			local p = byPid[st.page.pid]
			if p then
				table.insert(st.page.cpu, p.cpu)
				if #st.page.cpu > HISTORY then
					table.remove(st.page.cpu, 1)
				end
				st.page.seq = snap.seq
				st.page.gone = false
			else
				st.page.gone = true
			end
		end
	end
	local settings = snap.settings
	if settings then
		local blockTree = settings.block ~= nil and settings.block.tree == true
		if blockTree and not st.lastBlockTree then
			st.group = false
		end
		st.lastBlockTree = blockTree
		if settings.pops and settings.pops > st.lastPops then
			st.lastPops = settings.pops
			st.page = nil
		end
		if settings.filter and settings.filter[1] > st.lastFilterSeq then
			st.lastFilterSeq = settings.filter[1]
			st.query = string.lower(settings.filter[2] or "")
			typed = settings.filter[2] or ""
			st.typing = false
		end
	end
end

local function pick(pid: number, mode: string)
	local p = procByPid[pid]
	if not p or not rowOfPid[pid] then
		return
	end
	if mode == "replace" then
		st.selected = { [pid] = p.born }
		st.cursor = pid
		st.anchor = pid
		if not st.procTrace[pid] then
			recordProcTrace(pid, p)
		end
	elseif mode == "toggle" then
		if st.selected[pid] then
			st.selected[pid] = nil
		else
			st.selected[pid] = p.born
			if not st.procTrace[pid] then
				recordProcTrace(pid, p)
			end
		end
		st.cursor = pid
		st.anchor = pid
	elseif mode == "extend" then
		local toIdx = rowOfPid[pid]
		local fromIdx = (st.anchor and rowOfPid[st.anchor]) or toIdx
		local lo = math.min(fromIdx, toIdx)
		local hi = math.max(fromIdx, toIdx)
		st.selected = {}
		for i = lo, hi do
			local r = arranged[i]
			if r then
				st.selected[r.pid] = r.proc.born
			end
		end
		st.cursor = pid
	end
end

local function syncToCapAndWindow(ui)
	computeArrangement()
	-- The table's rows, packed as `pid:depth:helpers:flags` (kids 1, shut 2,
	-- context 4, on 8, cur 16) and joined by commas. Sent only when they
	-- change: a new sample restamps the host's rows by itself.
	local packed = table.create(#arranged)
	local readRows = {}
	for i, r in arranged do
		local on = st.selected[r.pid] ~= nil
		local cur = st.cursor == r.pid
		local flags = (if r.kids then 1 else 0)
			+ (if r.shut then 2 else 0)
			+ (if r.context then 4 else 0)
			+ (if on then 8 else 0)
			+ (if cur then 16 else 0)
		packed[i] = string.format("%d:%d:%d:%d", r.pid, r.depth, r.helpers, flags)
		if i <= PROJECTED_ROWS then
			local p = r.proc
			table.insert(readRows, {
				pid = p.pid,
				parent = p.parent,
				name = p.name,
				user = p.user,
				state = p.state,
				cpu = p.cpu,
				memory = p.memory,
				threads = p.threads,
				depth = r.depth,
			})
		end
	end
	local rows = table.concat(packed, ",")
	if rows ~= lastSyncedRows then
		lastSyncedRows = rows
		ui.cap.call("procs", "sync", { rows = rows })
	end
	local picked = pickedProcs()
	local first = picked[1]
	local selList = selectedPids()
	local settings = (snap and snap.settings) or {}
	local block = settings.block or { sort = "cpu", descending = true, tree = false }
	local mirror = {
		sampled = snap and snap.sampled == true or false,
		sort = block.sort or "cpu",
		descending = block.descending ~= false,
		tree = block.tree == true,
		group = st.group == true,
		tab = st.tab,
		scope = st.scope,
		inspectorOpen = st.inspectorOpen == true,
		inspectorTab = st.inspectorTab,
		filter = st.query,
		total = #arranged,
		selected = selList,
		selectedCount = #picked,
		first = if first then { pid = first.pid, born = first.born, name = first.name } else nil,
		totals = snap and snap.totals,
		rows = readRows,
		page = if st.page then { st.page.pid, st.page.name } else nil,
	}
	local encoded = jsonEncode(mirror)
	if encoded ~= lastMirrorJson then
		lastMirrorJson = encoded
		ui.publish.sync(encoded)
	end
end

-- ------------------------------------------------------------------- frame builders

local function buildMeters(): any
	if not snap or not snap.totals then
		return nil
	end
	local t = snap.totals
	local history = snap.history or {}
	local still = #history < 2
	local function sortByLabel(colCode: string): string
		local col = colByCode[colCode]
		local lbl = if col then string.gsub(col.label, "^%% ", "") else colCode
		return fill(labels.sortByCard or "Sort by __VAL__", "__VAL__", lbl)
	end
	local function traceAt(idx: number): { number }
		local out = {}
		local skip = math.max(0, #history - HISTORY)
		for i = skip + 1, #history do
			local val = math.clamp(history[i][idx] or 0, 0, 1)
			table.insert(out, math.floor(val * 1000 + 0.5) / 1000)
		end
		return out
	end
	local used = formatSize(t.memoryUsed)
	local total = formatSize(t.memoryTotal)
	local memShare = if #history > 0 then (history[#history][3] or 0) elseif t.memoryTotal > 0 then (t.memoryUsed / t.memoryTotal) else 0
	local swapStr = ""
	if t.swapTotal and t.swapTotal > 0 then
		local s = fill(labels.swapOf or "__U__ / __T__", "__U__", formatSize(t.swapUsed or 0))
		swapStr = fill(s, "__T__", formatSize(t.swapTotal))
	end
	local memTitle = fill(labels.memTitle or "__USED__ __SWAP__", "__USED__", used .. " / " .. total)
	memTitle = fill(memTitle, "__SWAP__", swapStr)
	local pressure = t.pressure
	if pressure and pressure ~= "normal" then
		memTitle ..= " · " .. string.lower(pressureLabel(pressure))
	end

	-- Stacked memory segments when totals.memoryParts is provided
	local memParts = nil
	if t.memoryParts and t.memoryTotal and t.memoryTotal > 0 then
		local mp = t.memoryParts
		local app = math.clamp((mp.app or 0) / t.memoryTotal, 0, 1)
		local wired = math.clamp((mp.wired or 0) / t.memoryTotal, 0, math.max(0, 1 - app))
		local comp = math.clamp((mp.compressed or 0) / t.memoryTotal, 0, math.max(0, 1 - app - wired))
		if app + wired + comp > 0 then
			memParts = {
				app = math.floor(app * 1000 + 0.5) / 10,
				wired = math.floor(wired * 1000 + 0.5) / 10,
				compressed = math.floor(comp * 1000 + 0.5) / 10,
			}
		end
	end

	local sum = fill(labels.procsCount or "__N__ processes", "__N__", tostring(#snap.procs))
	if t.load then
		sum ..= string.format(" · load %.2f %.2f %.2f", t.load[1], t.load[2], t.load[3])
	end
	local sumTitle: string? = nil
	if t.uptime and t.uptime >= 60 then
		sumTitle = fill(labels.upTitle or "up __VAL__", "__VAL__", formatAge(t.uptime, true))
	end
	local cpuTitle = fill(labels.cpuTitle or "__VAL__% of __C__ cores", "__VAL__", string.format("%.1f", t.cpu))
	cpuTitle = fill(cpuTitle, "__C__", tostring(t.cores or 0))
	local gpuObj = nil
	if t.gpu ~= nil then
		gpuObj = {
			value = string.format("%.0f", t.gpu),
			title = fill(labels.gpuTitle or "GPU __VAL__%", "__VAL__", string.format("%.1f", t.gpu)),
			share = math.clamp(t.gpu, 0, 100),
			still = still,
			trace = traceAt(2),
			sortBy = sortByLabel("gpu"),
		}
	end
	local memHigh = memShare >= 0.9 or pressure == "elevated" or pressure == "critical"
	return {
		cpu = {
			value = string.format("%.0f", t.cpu),
			title = cpuTitle,
			share = math.clamp(t.cpu, 0, 100),
			still = still,
			trace = traceAt(1),
			sortBy = sortByLabel("cpu"),
		},
		memory = {
			value = used,
			sub = fill(labels.ofTotal or "of __VAL__", "__VAL__", total),
			title = memTitle,
			share = memShare * 100,
			fill = memShare,
			high = memHigh,
			critical = pressure == "critical",
			parts = memParts,
			sortBy = sortByLabel("memory"),
		},
		gpu = gpuObj,
		sum = sum,
		sumTitle = sumTitle,
		pressure = pressure,
	}
end

local function buildDetail(picked: { any }): any
	if not snap or #picked == 0 then
		return nil
	end
	local first = picked[1]
	local allStopped = true
	for _, p in picked do
		if p.state ~= "stopped" then
			allStopped = false
			break
		end
	end
	if #picked == 1 then
		local helpers = descendantsOf(first.pid)
		return {
			count = 1,
			pid = first.pid,
			icon = first.icon,
			appIcon = first.appIcon,
			name = first.name,
			facts = processFacts(first),
			line = commandLine(first),
			stopped = allStopped,
			helperCount = #helpers,
		}
	end
	local cpuSum, memSum = 0, 0
	local names = {}
	for i, p in picked do
		cpuSum += p.cpu
		memSum += p.memory
		if i <= 12 then
			table.insert(names, p.name)
		end
	end
	local factsStr = fill(labels.selFacts or "__C__% CPU · __M__", "__C__", formatShare(cpuSum))
	factsStr = fill(factsStr, "__M__", formatSize(memSum))
	return {
		count = #picked,
		icon = first.icon,
		appIcon = first.appIcon,
		name = fill(labels.procsCount or "__N__ processes", "__N__", tostring(#picked)),
		facts = factsStr,
		line = table.concat(names, ", "),
		stopped = allStopped,
		helperCount = 0,
	}
end

local function buildInspector(picked: { any }, settings: any): any
	if not st.inspectorOpen or settings.phone or not snap or #picked ~= 1 then
		return nil
	end
	local p = picked[1]
	local helpers = descendantsOf(p.pid)
	local detail = if snap.detail and snap.detail.pid == p.pid then snap.detail else nil
	local tr = st.procTrace[p.pid]
	local rawCpu = if tr and #tr.cpu > 0 then tr.cpu else { p.cpu or 0 }
	local peak = 100.0
	for _, c in rawCpu do
		if c > peak then
			peak = c
		end
	end
	local trace = {}
	for _, c in rawCpu do
		table.insert(trace, math.floor(math.clamp(c / peak, 0, 1) * 1000 + 0.5) / 1000)
	end

	-- Merge listening ports from detail.ports or snapshot ports
	local ports = if detail and detail.ports then detail.ports else (allPortsByPid[p.pid] or {})
	local listenNums = {}
	local seenPort: { [number]: boolean } = {}
	for _, pt in ports do
		if isListeningPort(pt) and pt.localPort and pt.localPort > 0 and not seenPort[pt.localPort] then
			seenPort[pt.localPort] = true
			table.insert(listenNums, pt.localPort)
		end
	end
	if #listenNums == 0 and listeningPortsByPid[p.pid] then
		listenNums = listeningPortsByPid[p.pid]
	else
		table.sort(listenNums)
	end

	local openFiles = if detail and detail.openFiles then detail.openFiles else {}
	local openFilesTotal = if detail and detail.openFilesTotal then detail.openFilesTotal else #openFiles

	local parentProc = p.parent and procByPid[p.parent]
	local paneInfo = paneByPid[p.pid]
	local anomaly = anomalyByPid[p.pid]
	local cmd = commandLine(p)

	local metaParts = {
		fill(labels.factPid or "PID __VAL__", "__VAL__", tostring(p.pid)),
		stateLabel(p.state),
	}
	if #helpers > 0 then
		table.insert(metaParts, formatHelpers(#helpers))
	end

	return {
		pid = p.pid,
		born = p.born,
		name = p.name,
		icon = p.icon,
		appIcon = p.appIcon,
		meta = table.concat(metaParts, " · "),
		cpuText = formatShare(p.cpu or 0) .. "%",
		memText = formatSize(p.memory or 0),
		trace = trace,
		anomaly = anomaly,
		cwd = p.cwd,
		exe = p.exe,
		listenNums = listenNums,
		listenText = formatPortList(listenNums, 8),
		pane = paneInfo,
		parentPid = p.parent,
		parentName = parentProc and parentProc.name,
		parentLive = parentProc ~= nil,
		user = p.user,
		started = if p.started and p.started > 0 and snap.now then formatAge(snap.now - p.started, false) else nil,
		threads = p.threads,
		nice = detail and detail.nice,
		gpuMemory = if p.gpuMemory and p.gpuMemory > 0 then formatSize(p.gpuMemory) else nil,
		diskText = if ((p.diskRead or 0) + (p.diskWrite or 0)) > 0
			then formatRateAlways(p.diskRead or 0) .. " / " .. formatRateAlways(p.diskWrite or 0)
			else nil,
		cmd = cmd,
		ports = ports,
		portsCount = #ports,
		openFiles = openFiles,
		openFilesTotal = openFilesTotal,
		detailLoaded = detail ~= nil,
		canInspect = settings.can_inspect ~= false,
		helperCount = #helpers,
		stopped = p.state == "stopped",
		isRemote = snap.isRemote == true,
		carlyOffered = snap.carlyOffered == true,
		profile = settings.profile == true,
		subtab = st.inspectorTab,
	}
end

local function buildPorts(): any
	if not snap then
		return nil
	end
	local raw = snap.ports or {}
	local q = st.query
	local listeningCount = 0
	local matched = {}
	for _, pt in raw do
		local isL = isListeningPort(pt)
		if isL then
			listeningCount += 1
		end
		local ok = true
		if q ~= "" then
			for tok in string.gmatch(q, "%S+") do
				local portTok = string.match(tok, "^port:(.+)$") or string.match(tok, "^:(%d+)$")
				if portTok then
					local hit = (pt.localPort and string.sub(tostring(pt.localPort), 1, #portTok) == portTok)
						or (pt.remotePort and string.sub(tostring(pt.remotePort), 1, #portTok) == portTok)
					if not hit then
						ok = false
						break
					end
				else
					local hit = (pt.localPort and string.find(tostring(pt.localPort), tok, 1, true) ~= nil)
						or (pt.remotePort and string.find(tostring(pt.remotePort), tok, 1, true) ~= nil)
						or (pt.procName and string.find(string.lower(pt.procName), tok, 1, true) ~= nil)
						or (pt.proto and string.find(string.lower(pt.proto), tok, 1, true) ~= nil)
						or (pt.localAddr and string.find(string.lower(pt.localAddr), tok, 1, true) ~= nil)
						or (pt.remoteAddr and string.find(string.lower(pt.remoteAddr), tok, 1, true) ~= nil)
						or (pt.state and string.find(string.lower(pt.state), tok, 1, true) ~= nil)
						or (pt.pid and string.sub(tostring(pt.pid), 1, #tok) == tok)
					if not hit then
						ok = false
						break
					end
				end
			end
		end
		if ok then
			table.insert(matched, pt)
		end
	end
	table.sort(matched, function(a, b)
		local al, bl = isListeningPort(a), isListeningPort(b)
		if al ~= bl then
			return al
		end
		local ap, bp = a.localPort or 0, b.localPort or 0
		if ap ~= bp then
			return ap < bp
		end
		local apr, bpr = a.proto or "", b.proto or ""
		if apr ~= bpr then
			return apr < bpr
		end
		return (a.pid or 0) < (b.pid or 0)
	end)
	local totalMatched = #matched
	local rows = {}
	local cap = math.min(totalMatched, MAX_PORT_ROWS)
	for i = 1, cap do
		rows[i] = matched[i]
	end
	return {
		loaded = snap.portsLoaded == true,
		listeningCount = listeningCount,
		activeCount = #raw,
		totalMatched = totalMatched,
		rows = rows,
		fileLocks = snap.fileLocks,
	}
end

local function buildPerf(): any
	if not snap or not snap.totals then
		return nil
	end
	local t = snap.totals
	local hs = snap.historySeries
	local pts = hs and hs.points
	local liveHist = snap.history or {}

	local cpuTrace = {}
	local memTrace = {}
	local gpuTrace = {}
	if pts and #pts >= 2 then
		for _, pt in pts do
			table.insert(cpuTrace, math.clamp((pt.cpu or 0) / 100, 0, 1))
			local mTot = pt.memoryTotal or t.memoryTotal or 0
			local mShare = if mTot > 0 then math.clamp((pt.memoryUsed or 0) / mTot, 0, 1) else 0
			table.insert(memTrace, mShare)
			if pt.gpu ~= nil then
				table.insert(gpuTrace, math.clamp(pt.gpu / 100, 0, 1))
			end
		end
	else
		for _, h in liveHist do
			table.insert(cpuTrace, math.clamp(h[1] or 0, 0, 1))
			table.insert(gpuTrace, math.clamp(h[2] or 0, 0, 1))
			table.insert(memTrace, math.clamp(h[3] or 0, 0, 1))
		end
	end

	-- Disk & Network live rates
	local diskRead, diskWrite = 0, 0
	if pts and #pts > 0 and (pts[#pts].diskRead ~= nil or pts[#pts].diskWrite ~= nil) then
		diskRead = pts[#pts].diskRead or 0
		diskWrite = pts[#pts].diskWrite or 0
	elseif snap.procs then
		for _, p in snap.procs do
			diskRead += p.diskRead or 0
			diskWrite += p.diskWrite or 0
		end
	end
	local netRx = t.netRx
	local netTx = t.netTx
	if netRx == nil and pts and #pts > 0 then
		netRx = pts[#pts].netRx
	end
	if netTx == nil and pts and #pts > 0 then
		netTx = pts[#pts].netTx
	end

	-- Memory parts breakdown
	local parts = nil
	if t.memoryParts and t.memoryTotal and t.memoryTotal > 0 then
		local mp = t.memoryParts
		local total = t.memoryTotal
		local app = math.clamp((mp.app or 0) / total, 0, 1)
		local wired = math.clamp((mp.wired or 0) / total, 0, math.max(0, 1 - app))
		local comp = math.clamp((mp.compressed or 0) / total, 0, math.max(0, 1 - app - wired))
		local cached = math.clamp((mp.cached or 0) / total, 0, math.max(0, 1 - app - wired - comp))
		parts = {
			appPct = math.floor(app * 1000 + 0.5) / 10,
			wiredPct = math.floor(wired * 1000 + 0.5) / 10,
			compPct = math.floor(comp * 1000 + 0.5) / 10,
			cachedPct = math.floor(cached * 1000 + 0.5) / 10,
			appBytes = mp.app or 0,
			wiredBytes = mp.wired or 0,
			compBytes = mp.compressed or 0,
			cachedBytes = mp.cached or 0,
		}
	end

	-- Events (newest first, capped)
	local events = {}
	if hs and hs.events then
		local rawEv = hs.events
		local n = #rawEv
		local take = math.min(n, MAX_SPIKE_ROWS)
		for i = n, n - take + 1, -1 do
			table.insert(events, rawEv[i])
		end
	end

	local winLabel = "Live"
	for _, w in HISTORY_WINDOWS do
		if w.secs == st.historyWindow then
			winLabel = w.label
			break
		end
	end

	return {
		windowSecs = st.historyWindow,
		windowId = tostring(st.historyWindow),
		windowLabel = winLabel,
		hostName = snap.hostName or "",
		uptime = if t.uptime and t.uptime >= 60 then formatAge(t.uptime, true) else nil,
		cpu = t.cpu or 0,
		cores = t.cores or 0,
		coreLoads = t.coreLoads,
		load = t.load,
		cpuTrace = cpuTrace,
		memUsed = t.memoryUsed or 0,
		memTotal = t.memoryTotal or 0,
		swapUsed = t.swapUsed or 0,
		swapTotal = t.swapTotal or 0,
		pressure = t.pressure or "normal",
		memParts = parts,
		memTrace = memTrace,
		gpu = t.gpu,
		gpuMemory = t.gpuMemory,
		gpuCores = t.gpuCores,
		gpuTrace = gpuTrace,
		diskRead = diskRead,
		diskWrite = diskWrite,
		netRx = netRx or 0,
		netTx = netTx or 0,
		events = events,
		now = snap.now,
	}
end

local function buildPage(settings: any): any
	if not st.page or not snap then
		return nil
	end
	local page = st.page
	local p = procByPid[page.pid]
	local stopped = p ~= nil and p.state == "stopped"
	local sub, value, facts, extraFacts, line, title
	if p then
		local helpers = descendantsOf(p.pid)
		local mem = formatSize(p.memory)
		if #helpers > 0 then
			local allMem = p.memory
			for _, h in helpers do
				allMem += h.memory
			end
			local s = fill(labels.withHelpers or "__M__ (__ALL__ total)", "__M__", mem)
			mem = fill(s, "__ALL__", formatSize(allMem))
		end
		local none = "—"
		local ago = if p.started > 0 and snap.now then formatAge(snap.now - p.started, false) else none
		facts = {
			mem,
			tostring(#helpers),
			p.user or none,
			stateLabel(p.state),
			ago,
			if p.threads then tostring(p.threads) else none,
		}
		extraFacts = {}
		if type(p.cwd) == "string" and p.cwd ~= "" then
			table.insert(extraFacts, { id = "cwd", label = labels.cwd or "Working Directory", value = p.cwd })
		end
		local lp = listeningPortsByPid[p.pid]
		if lp and #lp > 0 then
			table.insert(extraFacts, { id = "ports", label = labels.listening or "Listening", value = formatPortList(lp, 6) })
		end
		if snap.detail and snap.detail.pid == p.pid and snap.detail.nice ~= nil then
			table.insert(extraFacts, { id = "nice", label = labels.nice or "Nice", value = tostring(snap.detail.nice) })
		end
		local s = fill(labels.pagePid or "PID __PID____ST__", "__PID__", tostring(p.pid))
		sub = fill(s, "__ST__", if stopped then " · stopped" else "")
		value = formatShare(p.cpu) .. "%"
		line = commandLine(p)
		title = processFacts(p)
	else
		sub = fill(fill(labels.pagePid or "PID __PID____ST__", "__PID__", tostring(page.pid)), "__ST__", "")
		value = ""
		facts = {}
		extraFacts = {}
		line = ""
		title = ""
	end
	local peak = 100.0
	for _, c in page.cpu do
		if c > peak then
			peak = c
		end
	end
	local trace = {}
	for _, c in page.cpu do
		table.insert(trace, math.floor(math.clamp(c / peak, 0, 1) * 1000 + 0.5) / 1000)
	end
	local ivIdx = math.clamp((settings.interval or 0) + 1, 1, #INTERVALS)
	return {
		pid = page.pid,
		name = page.name,
		sub = sub,
		value = value,
		span = formatSpan(INTERVALS[ivIdx]),
		trace = trace,
		facts = facts,
		extraFacts = extraFacts,
		line = line,
		title = title,
		gone = page.gone,
		stopped = stopped,
		profile = settings.profile == true,
	}
end

local function buildFrame(): any
	local settings = (snap and snap.settings) or {
		block = { sort = "cpu", descending = true, tree = false },
		paused = false,
		interval = 1,
		phone = false,
		profile = false,
		stoppable = true,
		window_copies = false,
		can_inspect = true,
	}
	local block = settings.block or { sort = "cpu", descending = true, tree = false }
	local picked = pickedProcs()
	local note = nil
	if snap and snap.sampled then
		if #arranged == 0 then
			note = labels.noMatch
		end
	else
		note = (snap and snap.note) or labels.reading
	end
	local found = 0
	for _, r in arranged do
		if not r.context then
			found += 1
		end
	end
	local sortCode = block.sort or "cpu"
	local col = colByCode[sortCode]
	local by = if col then string.gsub(col.label, "^%% ", "") else sortCode
	local sortTitle = fill(labels.sortByTitle or "Sort by __BY__ (__ORD__)", "__BY__", by)
	sortTitle = fill(sortTitle, "__ORD__", if block.descending ~= false then (labels.biggestFirst or "biggest first") else (labels.smallestFirst or "smallest first"))
	local ivIdx = math.clamp((settings.interval or 0) + 1, 1, #INTERVALS)
	local detail = buildDetail(picked)
	local inspector = if not settings.phone and st.tab == "processes" then buildInspector(picked, settings) else nil
	return {
		phone = settings.phone == true,
		stride = if settings.phone then PHONE_ROW_HEIGHT else ROW_HEIGHT,
		history = HISTORY,
		tab = if settings.phone then "processes" else st.tab,
		tree = block.tree == true,
		group = st.group == true and not (block.tree == true),
		scope = st.scope,
		scopeCounts = scopeCounts,
		inspectorOpen = st.inspectorOpen == true,
		inspector = inspector,
		ports = if not settings.phone and st.tab == "ports" then buildPorts() else nil,
		perf = if not settings.phone and st.tab == "perf" then buildPerf() else nil,
		hostName = snap and snap.hostName or "",
		isRemote = snap and snap.isRemote == true or false,
		sort = sortCode,
		descending = block.descending ~= false,
		query = st.query,
		found = found,
		typing = st.typing,
		note = note,
		every = formatEvery(INTERVALS[ivIdx]),
		paused = settings.paused == true,
		pauseLabel = if settings.paused then labels.resumeUpdates else labels.pauseUpdates,
		filterLabel = if st.query == "" then labels.filter else fill(labels.filterOf or "Filter: __VAL__", "__VAL__", st.query),
		sortLabel = by,
		sortTitle = sortTitle,
		meters = buildMeters(),
		detail = detail,
		count = #picked,
		profile = (detail ~= nil and detail.count == 1) and (settings.profile == true),
		stoppable = settings.stoppable ~= false,
		copyKeys = not (settings.window_copies == true),
		page = if settings.phone then buildPage(settings) else nil,
	}
end

-- ------------------------------------------------------------------- window sends (event handlers only!)

local function sendJson(ui, op: string, payload: any?)
	if payload == nil then
		ui.send("procs", op, "")
	elseif type(payload) == "table" then
		ui.send("procs", op, jsonEncode(payload))
	else
		ui.send("procs", op, tostring(payload))
	end
end

local function pointer(ev): { [string]: any }
	return { x = ev.clientX or 0, y = ev.clientY or 0 }
end

local function targetListFor(pids: { number }?): ({ any }, { [string]: any }?)
	local list = {}
	if pids then
		for _, pid in pids do
			local p = procByPid[pid]
			if p then
				table.insert(list, p)
			end
		end
	else
		list = pickedProcs()
	end
	if #list == 0 then
		return {}, nil
	end
	local first = list[1]
	local own = snap and snap.own
	local hasOwn = false
	local allStopped = true
	local targets = {}
	for _, p in list do
		if own and p.pid == own then
			hasOwn = true
		end
		if p.state ~= "stopped" then
			allStopped = false
		end
		table.insert(targets, { pid = p.pid, born = p.born, name = p.name })
	end
	local helpers = {}
	if #list == 1 then
		for _, h in descendantsOf(first.pid) do
			table.insert(helpers, { h.pid, h.name, h.born })
		end
	end
	local paneInfo = paneByPid[first.pid]
	return list, {
		count = #list,
		own = hasOwn,
		stopped = allStopped,
		first = {
			pid = first.pid,
			born = first.born,
			name = first.name,
			exe = first.exe,
			cwd = first.cwd,
			paneId = paneInfo and paneInfo.pane,
			cmd = commandLine(first),
		},
		helpers = helpers,
		targets = targets,
	}
end

local function sendQuit(ui, pids: { number }?, force: boolean, tree: boolean?)
	local _, payload = targetListFor(pids)
	if payload then
		payload.force = force
		if tree then
			payload.tree = true
		end
		sendJson(ui, "quit", payload)
	end
end

local function sendStop(ui, pids: { number }?)
	local _, payload = targetListFor(pids)
	if payload then
		sendJson(ui, "stop", payload)
	end
end

local function sendMenu(ui, pids: { number }?, ev: any)
	local _, payload = targetListFor(pids)
	if payload then
		payload.x = ev.clientX or 0
		payload.y = ev.clientY or 0
		sendJson(ui, "menu", payload)
	end
end

local function sendProfile(ui, pids: { number }?)
	local list = targetListFor(pids)
	if #list == 1 then
		sendJson(ui, "profile", { pid = list[1].pid, name = list[1].name })
	end
end

local function sendCopy(ui, pids: { number }?)
	local list = targetListFor(pids)
	if #list == 0 then
		return
	end
	local lines = {}
	for _, p in list do
		table.insert(lines, tostring(p.pid) .. "\t" .. p.name .. "\t" .. commandLine(p))
	end
	sendJson(ui, "copy", { text = table.concat(lines, "\n"), count = #lines })
end

local function syncInspect(ui)
	if not st.inspectorOpen or frame.phone then
		if st.inspectedPid ~= nil then
			st.inspectedPid = nil
			sendJson(ui, "inspect", { pid = 0, born = 0 })
		end
		return
	end
	local picked = pickedProcs()
	if #picked == 1 then
		local p = picked[1]
		if st.inspectedPid ~= p.pid then
			st.inspectedPid = p.pid
			if not st.procTrace[p.pid] then
				recordProcTrace(p.pid, p)
			end
			sendJson(ui, "inspect", { pid = p.pid, born = p.born })
		end
	elseif st.inspectedPid ~= nil then
		st.inspectedPid = nil
		sendJson(ui, "inspect", { pid = 0, born = 0 })
	end
end

local function askCarlyAbout(ui, insp: any)
	local parts = {
		string.format(
			'Diagnose process "%s" (PID %d, state %s, CPU %s, memory %s',
			insp.name,
			insp.pid,
			stateLabel(procByPid[insp.pid] and procByPid[insp.pid].state or "other"),
			insp.cpuText,
			insp.memText
		),
	}
	if insp.cwd and insp.cwd ~= "" then
		table.insert(parts, ", cwd: " .. insp.cwd)
	end
	if insp.listenText and insp.listenText ~= "" then
		table.insert(parts, ", listening: " .. insp.listenText)
	end
	if insp.cmd and insp.cmd ~= "" then
		local cmdShort = if #insp.cmd > 220 then string.sub(insp.cmd, 1, 220) .. "…" else insp.cmd
		table.insert(parts, ", cmd: " .. cmdShort)
	end
	table.insert(parts, "). Explain what it is doing and whether its resource usage looks normal.")
	sendJson(ui, "askCarly", { text = table.concat(parts) })
end

-- ------------------------------------------------------------------- interactions

local refreshAndRender

local function clearFilter(ui)
	typed = ""
	st.query = ""
	st.typing = false
	if v.has("filter") then
		v.field(ui, "filter", "")
	end
	if v.has("portFilter") then
		v.field(ui, "portFilter", "")
	end
	refreshAndRender(ui)
end

local function switchTab(ui, nextTab: string)
	if nextTab ~= "processes" and nextTab ~= "ports" and nextTab ~= "perf" then
		return
	end
	st.tab = nextTab
	if nextTab == "ports" then
		sendJson(ui, "refreshPorts", {})
	elseif nextTab == "perf" then
		sendJson(ui, "requestHistory", { windowSecs = st.historyWindow })
	end
	refreshAndRender(ui)
end

local function toggleInspector(ui, forceState: boolean?)
	local nextOpen = if forceState ~= nil then forceState else not st.inspectorOpen
	st.inspectorOpen = nextOpen
	if st.inspectorOpen and next(st.selected) == nil and arranged[1] then
		pick(arranged[1].pid, "replace")
	end
	syncInspect(ui)
	refreshAndRender(ui)
end

local function jumpToProcess(ui, pid: number?, fallbackName: string?)
	local p = pid and procByPid[pid]
	if p then
		st.tab = "processes"
		if st.scope ~= "all" and not procInScope(p) then
			st.scope = "all"
		end
		if st.query ~= "" and not procMatches(p, st.query) then
			st.query = ""
			typed = ""
			st.typing = false
			if v.has("filter") then
				v.field(ui, "filter", "")
			end
		end
		if st.group then
			local gKey = appGroupOf(p)
			st.groupShut[gKey] = false
		else
			-- Unfold ancestors in tree mode so target is visible
			local cur = p.parent
			local guard = 0
			while cur and guard < 64 do
				st.shut[cur] = nil
				local par = procByPid[cur]
				cur = par and par.parent
				guard += 1
			end
		end
		computeArrangement()
		pick(p.pid, "replace")
		st.inspectorOpen = true
		syncInspect(ui)
		refreshAndRender(ui)
		local idx = rowOfPid[p.pid]
		if idx then
			ui.reveal("list", idx - 1, "nearest")
		end
	elseif fallbackName and fallbackName ~= "" then
		st.tab = "processes"
		st.scope = "all"
		st.query = string.lower(fallbackName)
		typed = fallbackName
		st.typing = false
		refreshAndRender(ui)
	end
end

local function rowOf(target: string?): (number?, string?)
	if not target then
		return nil, nil
	end
	local key, pid = string.match(target, "^(list#(%d+))")
	if not pid then
		return nil, nil
	end
	return tonumber(pid), key
end

local function keymap(any: boolean, copy: boolean)
	local slot = (if any then 1 else 0) + (if copy then 2 else 0)
	local map = keymaps[slot]
	if map then
		return map
	end
	map = {}
	for _, step in STEPS do
		map[step] = step
		map["shift+" .. step] = step
	end
	map.left = "left"
	map.right = "right"
	map["/"] = { action = "find", label = labels.filterProcesses, category = labels.processes }
	map["i"] = { action = "inspect", label = labels.inspectToggle or "Inspector", category = labels.processes }
	if any then
		map.escape = "clear"
		map.backspace = { action = "quit", label = labels.quit, category = labels.processes }
		map.delete = "quit"
		map["cmd+backspace"] = { action = "force", label = labels.forceQuit, category = labels.processes }
		map["cmd+delete"] = "force"
	end
	if copy then
		map["cmd+c"] = { action = "copy", label = labels.copy, category = labels.processes }
	end
	keymaps[slot] = table.freeze(map)
	return keymaps[slot]
end

local function closeSwipe(ui)
	local was = swiped
	if was then
		swiped = nil
		if v.has(was) then
			ui.swipe(was, CLOSE)
		end
	end
end

local function stepSelection(ui, stepName: string, extend: boolean)
	if #arranged == 0 then
		return
	end
	local settings = (snap and snap.settings) or {}
	local page = if settings.page_rows and settings.page_rows > 0 then settings.page_rows else PAGE_ROWS
	local curIdx = (st.cursor and rowOfPid[st.cursor]) or nil
	local targetIdx = 1
	if stepName == "up" then
		targetIdx = if curIdx then math.max(1, curIdx - 1) else #arranged
	elseif stepName == "down" then
		targetIdx = if curIdx then math.min(#arranged, curIdx + 1) else 1
	elseif stepName == "pageup" then
		targetIdx = if curIdx then math.max(1, curIdx - page) else #arranged
	elseif stepName == "pagedown" then
		targetIdx = if curIdx then math.min(#arranged, curIdx + page) else 1
	elseif stepName == "home" then
		targetIdx = 1
	elseif stepName == "end" then
		targetIdx = #arranged
	end
	local r = arranged[targetIdx]
	if r then
		pick(r.pid, if extend then "extend" else "replace")
		syncInspect(ui)
		refreshAndRender(ui)
		ui.reveal("list", targetIdx - 1, "nearest")
	end
end

local function sideways(ui, right: boolean)
	local block = (snap and snap.settings and snap.settings.block) or {}
	local hierarchical = block.tree == true or st.group == true
	if not hierarchical or not st.cursor then
		return
	end
	local curIdx = rowOfPid[st.cursor]
	local r = curIdx and arranged[curIdx]
	if not r then
		return
	end
	if right then
		if r.kids and r.shut then
			if r.groupKey then
				st.groupShut[r.groupKey] = false
			else
				st.shut[r.pid] = nil
			end
			refreshAndRender(ui)
		elseif r.kids then
			local nxt = arranged[curIdx + 1]
			if nxt and nxt.depth > r.depth then
				pick(nxt.pid, "replace")
				syncInspect(ui)
				refreshAndRender(ui)
				ui.reveal("list", curIdx, "nearest")
			end
		end
	else
		if r.kids and not r.shut then
			if r.groupKey then
				st.groupShut[r.groupKey] = true
			else
				st.shut[r.pid] = true
			end
			refreshAndRender(ui)
		elseif r.depth > 0 then
			for i = curIdx - 1, 1, -1 do
				if arranged[i].depth < r.depth then
					pick(arranged[i].pid, "replace")
					syncInspect(ui)
					refreshAndRender(ui)
					ui.reveal("list", i - 1, "nearest")
					break
				end
			end
		end
	end
end

local function foldRow(ui, pid: number)
	local idx = rowOfPid[pid]
	local r = idx and arranged[idx]
	if not r or not r.kids then
		return
	end
	if r.groupKey then
		if st.groupShut[r.groupKey] ~= false then
			st.groupShut[r.groupKey] = false
		else
			st.groupShut[r.groupKey] = true
		end
	else
		if st.shut[pid] then
			st.shut[pid] = nil
		else
			st.shut[pid] = true
		end
	end
	refreshAndRender(ui)
end

local function openPage(ui, pid: number)
	local p = procByPid[pid]
	if not p then
		return
	end
	st.page = {
		pid = pid,
		name = p.name,
		cpu = { p.cpu },
		seq = if snap then snap.seq else 0,
		gone = false,
	}
	pick(pid, "replace")
	refreshAndRender(ui)
end

local function rowSwipe(ui, key: string, value: string)
	local pid = rowOf(key)
	local verb = string.match(value, "^(%a+)")
	if verb == "begin" and swiped and swiped ~= key then
		closeSwipe(ui)
	elseif verb == "open" then
		swiped = key
	elseif verb == "close" or verb == "cancel" then
		if swiped == key then
			swiped = nil
		end
	elseif verb == "commit" and pid then
		if swiped == key then
			swiped = nil
		end
		sendQuit(ui, { pid }, false)
	end
end

local function listClick(ui, ev)
	local pid, key = rowOf(ev.target)
	if not pid then
		return
	end
	if swiped then
		local was = swiped
		closeSwipe(ui)
		local which = ev.target and string.match(ev.target, "/sw/(%a)")
		if which and was == key then
			sendQuit(ui, { pid }, which == "f")
		end
		return
	end
	if ev.target and string.match(ev.target, "/tw$") then
		foldRow(ui, pid)
		return
	end
	if frame.phone then
		openPage(ui, pid)
		return
	end
	local mode = if ev.primary then "toggle" elseif ev.shift then "extend" else "replace"
	pick(pid, mode)
	syncInspect(ui)
	refreshAndRender(ui)
end

local function context(ui, ev)
	local t = ev.target or ""
	if
		t == "filter"
		or t == "portFilter"
		or t == "lockInput"
		or string.sub(t, 1, 7) == "root/bp"
		or string.sub(t, 1, 9) == "root/page"
	then
		return
	end
	local pid, key = rowOf(t)
	closeSwipe(ui)
	if not pid then
		sendJson(ui, "paneMenu", pointer(ev))
		return
	end
	local row = key and v.slot(key)
	if row and row.on then
		sendMenu(ui, nil, ev)
	else
		pick(pid, "replace")
		syncInspect(ui)
		refreshAndRender(ui)
		sendMenu(ui, { pid }, ev)
	end
end

local LIST_ON = table.freeze({
	click = listClick,
	dblclick = function(ui, ev)
		local pid = rowOf(ev.target)
		if not pid or frame.phone then
			return
		end
		local idx = rowOfPid[pid]
		local r = idx and arranged[idx]
		if r and r.kids then
			foldRow(ui, pid)
		else
			pick(pid, "replace")
			st.inspectorOpen = true
			syncInspect(ui)
			refreshAndRender(ui)
		end
	end,
	keydown = function(ui, ev)
		local key = ev.value
		if
			not ev.primary
			and not ev.secondary
			and not ev.alt
			and utf8.len(key) == 1
			and key ~= " "
			and key ~= "i"
			and key ~= "I"
		then
			ui.focus("filter")
		end
	end,
	shortcut = function(ui, ev)
		local a = ev.value
		if a == "find" then
			ui.focus("filter")
		elseif a == "inspect" then
			toggleInspector(ui, nil)
		elseif a == "quit" or a == "force" then
			sendQuit(ui, nil, a == "force")
		elseif a == "copy" then
			sendCopy(ui, nil)
		elseif a == "clear" then
			st.selected = {}
			st.cursor = nil
			st.anchor = nil
			syncInspect(ui)
			refreshAndRender(ui)
		elseif a == "left" or a == "right" then
			sideways(ui, a == "right")
		else
			stepSelection(ui, a, ev.shift == true)
		end
	end,
})

local FILTER_ON = table.freeze({
	input = function(ui, ev)
		if ev.value == "" and typed ~= "" then
			clearFilter(ui)
			ui.focus("list")
			return
		end
		typed = ev.value
		st.query = string.lower(ev.value)
		st.typing = true
		refreshAndRender(ui)
		if #arranged > 0 then
			ui.reveal("list", 0, "nearest")
		end
	end,
	focus = function(ui)
		st.typing = true
		refreshAndRender(ui)
	end,
	blur = function(ui)
		st.typing = false
		if typed ~= "" then
			sendJson(ui, "haptic", { kind = "light" })
		end
		refreshAndRender(ui)
	end,
	shortcut = function(ui, ev)
		if ev.value == "clear" then
			clearFilter(ui)
		elseif next(st.selected) == nil and arranged[1] then
			pick(arranged[1].pid, "replace")
			syncInspect(ui)
			refreshAndRender(ui)
		end
		ui.focus("list")
	end,
})

local PORT_FILTER_ON = table.freeze({
	input = function(ui, ev)
		typed = ev.value
		st.query = string.lower(ev.value)
		st.typing = true
		refreshAndRender(ui)
	end,
	focus = function(ui)
		st.typing = true
		refreshAndRender(ui)
	end,
	blur = function(ui)
		st.typing = false
		refreshAndRender(ui)
	end,
	shortcut = function(ui, ev)
		if ev.value == "clear" then
			clearFilter(ui)
		end
	end,
})

local LOCK_INPUT_ON = table.freeze({
	input = function(ui, ev)
		st.lockPath = ev.value
		st.lockTyping = true
		refreshAndRender(ui)
	end,
	focus = function(ui)
		st.lockTyping = true
		refreshAndRender(ui)
	end,
	blur = function(ui)
		st.lockTyping = false
		refreshAndRender(ui)
	end,
	shortcut = function(ui, ev)
		if ev.value == "submit" then
			local path = trim(st.lockPath)
			if path ~= "" then
				sendJson(ui, "fileLocks", { path = path })
			end
		elseif ev.value == "clear" then
			st.lockPath = ""
			st.lockTyping = false
			if v.has("lockInput") then
				v.field(ui, "lockInput", "")
			end
			sendJson(ui, "fileLocks", { path = "" })
			refreshAndRender(ui)
		end
	end,
})

-- ------------------------------------------------------------------- parts: meters & top bar

local function meter(parent, code: string, label: string, m)
	local c = m and m[code]
	local base = "pr-m tp-press " .. code
	local phone = frame.phone == true
	local cls = base
	if m ~= nil then
		if c == nil then
			cls ..= " none"
		else
			if c.still then cls ..= " still" end
			if c.high then cls ..= " high" end
			if c.critical then cls ..= " crit" end
		end
	end
	local node = kit.el(parent, code, "div", {
		class = cls,
		title = c and c.title,
		["--p"] = c and (c.share .. "%"),
		role = phone and "button",
		["aria-label"] = phone and c and c.sortBy,
		on = {
			click = function(ui)
				if frame.phone then
					sendJson(ui, "sort", { column = code })
				end
			end,
		},
	})
	local head = kit.el(node, "h", "span", { class = "pr-mh" })
	kit.el(head, "l", "span", { class = "pr-ml", text = label })
	kit.el(head, "v", "span", { class = "pr-mv", text = c and c.value })
	kit.el(head, "x", "span", { class = "pr-mx", text = c and c.sub })
	if code == "memory" then
		local track = kit.el(node, "bar", "div", { class = "pr-bar" })
		local hasParts = c ~= nil and c.parts ~= nil
		kit.el(track, "fill", "div", {
			class = if hasParts then "kit-meter-fill segd" else "kit-meter-fill",
			["--v"] = c and tostring(c.fill),
		})
		if hasParts then
			local segs = kit.el(track, "segs", "div", { class = "pr-msegs", ["aria-hidden"] = "true" })
			kit.el(segs, "app", "span", { class = "pr-mseg app", ["--w"] = c.parts.app .. "%" })
			kit.el(segs, "wired", "span", { class = "pr-mseg wired", ["--w"] = c.parts.wired .. "%" })
			kit.el(segs, "comp", "span", { class = "pr-mseg comp", ["--w"] = c.parts.compressed .. "%" })
		end
	elseif c and c.trace then
		kit.chart(node, "trace", { class = "pr-trace", ["aria-hidden"] = "true" }, c.trace, METER_TRACE, frame.history, "span")
	else
		kit.el(node, "trace", "span", { class = "pr-trace", ["aria-hidden"] = "true" })
	end
end

local function bar(top, f)
	local b = kit.el(top, "bar", "div", { class = "pr-bar-row" })
	local meters = kit.el(b, "meters", "div", { class = "pr-meters" })
	for _, code in METERS do
		meter(meters, code, labels[code], f.meters)
	end
	kit.el(b, "sp", "span", { class = "pr-sp" })
	kit.segmented(
		kit.el(b, "tabs", "span", { class = "pr-tabs" }),
		"seg",
		{ class = "seg mode-seg sm", ["aria-label"] = labels.views or "Views" },
		tabs,
		f.tab,
		switchTab
	)
	local acts = kit.el(b, "acts", "div", { class = "pr-bar-acts" })
	if f.tab ~= "perf" then
		kit.button(acts, "findbtn", {
			class = if (f.query or "") ~= "" then "icon-btn pr-find-btn on" else "icon-btn pr-find-btn",
			title = labels.filterProcesses,
			["aria-label"] = labels.filterProcesses,
			on = {
				click = function(ui)
					if st.tab == "ports" then
						ui.focus("portFilter")
					else
						st.typing = true
						refreshAndRender(ui)
						ui.focus("filter")
					end
				end,
			},
		}, "search")
	end
	if f.tab == "processes" then
		kit.button(acts, "inspbtn", {
			class = if f.inspectorOpen then "icon-btn pr-insp-btn on" else "icon-btn pr-insp-btn",
			title = labels.inspectToggle or "Inspector",
			["aria-label"] = labels.inspectToggle or "Inspector",
			["aria-pressed"] = if f.inspectorOpen then "true" else "false",
			on = {
				click = function(ui)
					toggleInspector(ui, nil)
				end,
			},
		}, "sidebar")
	end
	kit.button(acts, "speed", {
		class = "btn sm quiet pr-speed",
		["aria-label"] = labels.interval,
		text = f.every,
		on = {
			click = function(ui, ev)
				sendJson(ui, "interval", pointer(ev))
			end,
		},
	})
	kit.button(acts, "pause", {
		class = if f.paused then "icon-btn pr-pause on" else "icon-btn pr-pause",
		title = f.pauseLabel,
		["aria-label"] = f.pauseLabel,
		on = {
			click = function(ui)
				sendJson(ui, "pause")
			end,
		},
	}, if f.paused then "play" else "pause")
end

local function subbar(top, f)
	if f.phone or f.tab ~= "processes" then
		return
	end
	local sb = kit.el(top, "subbar", "div", { class = "pr-subbar" })
	local scopes = kit.el(sb, "scopes", "div", {
		class = "pr-scopes",
		role = "tablist",
		["aria-label"] = labels.scope or "Scope",
	})
	local items = {
		{ id = "all", label = labels.scopeAll or "All", count = nil },
		{ id = "tern", label = labels.scopeTern or "Tern", count = f.scopeCounts.tern },
		{ id = "listening", label = labels.scopeListening or "Listening", count = f.scopeCounts.listening },
	}
	for _, item in items do
		local on = f.scope == item.id
		local id = item.id
		local btn = kit.el(scopes, id, "button", {
			type = "button",
			role = "tab",
			class = if on then "pr-scope-tab on" else "pr-scope-tab",
			["aria-selected"] = if on then "true" else "false",
			on = {
				click = function(ui)
					st.scope = id
					if id == "listening" and snap and not snap.portsLoaded then
						sendJson(ui, "refreshPorts", {})
					end
					refreshAndRender(ui)
				end,
			},
		})
		kit.el(btn, "l", "span", { class = "pr-scope-l", text = item.label })
		if item.count and item.count > 0 then
			kit.el(btn, "n", "span", { class = "pr-scope-n", text = tostring(item.count) })
		end
	end
	kit.el(sb, "sp", "span", { class = "pr-sub-sp" })
	local sum = kit.el(sb, "sum", "span", {
		class = "pr-sum",
		text = f.meters and f.meters.sum,
		title = f.meters and f.meters.sumTitle,
	})
	local _ = sum
	local pressure = f.meters and f.meters.pressure
	if pressure == "elevated" or pressure == "critical" then
		kit.el(sb, "press", "span", {
			class = "pr-press-ind " .. pressure,
			text = pressureLabel(pressure),
		})
	end
	if f.isRemote and f.hostName ~= "" then
		local host = kit.el(sb, "host", "span", { class = "pr-host" })
		kit.glyph(host, "i", "server", "pr-host-ic")
		kit.el(host, "n", "span", { class = "pr-host-n", text = f.hostName })
	end
	local modeId = if f.group then "group" elseif f.tree then "tree" else "list"
	kit.segmented(
		kit.el(sb, "modes", "span", { class = "pr-modes" }),
		"seg",
		{ class = "seg mode-seg sm", ["aria-label"] = labels.showAs },
		modes,
		modeId,
		function(ui, mode)
			if mode == "group" then
				st.group = true
				sendJson(ui, "tree", { on = false })
			elseif mode == "tree" then
				st.group = false
				sendJson(ui, "tree", { on = true })
			else
				st.group = false
				sendJson(ui, "tree", { on = false })
			end
			refreshAndRender(ui)
		end
	)
end

local function chips(top, f, filtering: boolean)
	local row = kit.el(kit.toolbar(top, "chips", { class = "pr-chips", ["aria-label"] = labels.arrange }), "row", "div", { class = "pr-chrow" })
	kit.button(row, "filter", {
		class = if filtering then "pr-chip tp-press tp-btn on" else "pr-chip tp-press tp-btn",
		["aria-label"] = f.filterLabel,
		on = {
			click = function(ui)
				ui.focus("filter")
			end,
		},
	}, "search", if filtering then f.query else labels.filter, CHIP)
	kit.button(row, "clear", {
		class = "pr-chip pr-chip-x tp-press tp-btn",
		["aria-label"] = labels.clearFilter,
		hidden = not filtering,
		on = { click = clearFilter },
	}, "x")
	kit.button(row, "sort", {
		class = "pr-chip tp-press tp-btn",
		["aria-label"] = f.sortTitle,
		on = {
			click = function(ui, ev)
				sendJson(ui, "sortMenu", pointer(ev))
			end,
		},
	}, "list-ordered", f.sortLabel or "", CHIP)
	kit.el(row, "sp", "span", { class = "pr-chsp" })
	for i = #phoneModes, 1, -1 do
		local mode = phoneModes[i]
		local tree = mode.id == "tree"
		kit.toggle(row, mode.id, {
			class = "pr-chip pr-mode tp-press tp-btn",
			["aria-label"] = mode.label,
			on = {
				click = function(ui)
					st.group = false
					sendJson(ui, "tree", { on = tree })
				end,
			},
		}, tree == (f.tree == true), mode.id, mode.label, CHIP)
	end
end

-- ------------------------------------------------------------------- parts: process table

local function headers(parent, f)
	local head = kit.el(parent, "head", "div", { class = "pr-head", role = "row" })
	for _, c in columns do
		local code = c.code
		local on = code == f.sort
		kit.button(head, code, {
			class = "pr-h table-column " .. code .. (if on then " on" else "") .. (if on and not f.descending then " up" else ""),
			role = "columnheader",
			title = c.title,
			["aria-sort"] = if on then (if f.descending then "descending" else "ascending") else "none",
			on = {
				click = function(ui)
					sendJson(ui, "sort", { column = code })
				end,
			},
		}, "chev", c.label)
	end
	-- Each label at its natural width, never seen: the window sizes the
	-- columns by them (`watch_labels` in mod.rs).
	local probe = kit.el(head, "probe", "div", { class = "pr-probe", ["aria-hidden"] = "true" })
	for _, c in columns do
		if c.code ~= "name" then
			kit.el(probe, c.code, "span", { class = "pr-w " .. c.code, text = c.label })
		end
	end
end

local function tableOf(root, parent, f, filtering: boolean)
	local tbl = kit.el(parent, "table", "div", { class = "pr-table" })
	kit.place(root, "list", tbl, "div", {
		class = "pr-list",
		role = "grid",
		["aria-label"] = labels.processes,
		tabindex = "0",
		vlist = f.stride and { handle = handle, stride = f.stride },
		keys = keymap(f.detail ~= nil, f.copyKeys == true),
		on = LIST_ON,
	})
	kit.el(tbl, "note", "div", { class = "pr-note", text = f.note })
	local typing = f.typing == true
	local find = kit.search(tbl, "find", {
		class = "pr-find search-field" .. (if filtering or typing then " on" else "") .. (if typing then " typing" else ""),
	}, "filter", {
		class = "",
		type = "text",
		placeholder = labels.filterPlaceholder or labels.filter,
		["aria-label"] = labels.filterProcesses,
		value = if typing then nil else (f.query or ""),
		keys = FILTER_KEYS,
		on = FILTER_ON,
	}, nil, root)
	kit.el(find, "count", "span", { class = "pr-count", text = if filtering then tostring(f.found) else "" })
end

-- ------------------------------------------------------------------- parts: inspector drawer

local function inspectorKv(parent, key: string, label: string, value: string, extra)
	local row = kit.el(parent, key, "div", { class = "pr-kv-row" })
	kit.el(row, "k", "span", { class = "pr-kv-k", text = label })
	local valWrap = kit.el(row, "vw", "div", { class = "pr-kv-vw" })
	if extra then
		extra(valWrap)
	else
		kit.el(valWrap, "v", "span", { class = "pr-kv-v", text = value })
	end
end

local function inspectorView(parent, insp)
	local drawer = kit.el(parent, "insp", "aside", {
		class = "pr-insp",
		role = "complementary",
		["aria-label"] = labels.inspectToggle or "Inspector",
	})

	-- Header
	local head = kit.el(drawer, "h", "div", { class = "pr-insp-head" })
	if insp.appIcon then
		kit.el(head, "ic-img", "span", {
			class = "pr-insp-ic app",
			["aria-hidden"] = "true",
			canvas = { { "image", 0, 0, INSP_ICON_SIZE, INSP_ICON_SIZE, insp.appIcon, radius = 5 } },
		})
	else
		kit.el(head, "ic", "span", { class = "pr-insp-ic", ["aria-hidden"] = "true", icon = insp.icon })
	end
	local titleBox = kit.el(head, "t", "div", { class = "pr-insp-title" })
	kit.el(titleBox, "n", "div", { class = "pr-insp-name", text = insp.name, title = insp.name })
	kit.el(titleBox, "m", "div", { class = "pr-insp-meta", text = insp.meta })
	kit.button(head, "x", {
		class = "icon-btn pr-insp-x",
		title = labels.close or "Close",
		["aria-label"] = labels.close or "Close",
		on = {
			click = function(ui)
				toggleInspector(ui, false)
			end,
		},
	}, "x")

	-- Sub-tabs
	local itabs = kit.el(drawer, "tabs", "div", {
		class = "pr-itabs",
		role = "tablist",
	})
	local subItems = {
		{ id = "overview", label = labels.inspectOverview or "Overview", count = nil },
		{ id = "ports", label = labels.inspectPorts or "Ports", count = insp.portsCount },
		{ id = "files", label = labels.inspectFiles or "Files", count = insp.openFilesTotal },
	}
	for _, item in subItems do
		local on = insp.subtab == item.id
		local id = item.id
		local btn = kit.el(itabs, id, "button", {
			type = "button",
			role = "tab",
			class = if on then "pr-itab on" else "pr-itab",
			["aria-selected"] = if on then "true" else "false",
			on = {
				click = function(ui)
					st.inspectorTab = id
					refreshAndRender(ui)
				end,
			},
		})
		kit.el(btn, "l", "span", { class = "pr-itab-l", text = item.label })
		if item.count and item.count > 0 then
			kit.el(btn, "n", "span", { class = "pr-itab-n", text = tostring(item.count) })
		end
	end

	-- Scrollable body
	local body = kit.el(drawer, "body", "div", { class = "pr-insp-body" })
	if insp.subtab == "overview" then
		-- CPU sparkline + current figures
		local sec = kit.el(body, "sparksec", "div", { class = "pr-insp-sec" })
		local mrow = kit.el(sec, "mr", "div", { class = "pr-insp-metrics" })
		local leftM = kit.el(mrow, "l", "span", { class = "pr-insp-m" })
		kit.el(leftM, "k", "span", { class = "pr-insp-mk", text = labels.cpu or "CPU" })
		kit.el(leftM, "v", "span", { class = "pr-insp-mv", text = insp.cpuText })
		local rightM = kit.el(mrow, "r", "span", { class = "pr-insp-m" })
		kit.el(rightM, "k", "span", { class = "pr-insp-mk", text = labels.memory or "Memory" })
		kit.el(rightM, "v", "span", { class = "pr-insp-mv", text = insp.memText })
		kit.chart(sec, "spark", { class = "pr-insp-trace", ["aria-hidden"] = "true" }, insp.trace, INSP_TRACE, HISTORY, "div")
		if insp.anomaly and insp.anomaly.memRising then
			local warn = kit.el(sec, "warn", "div", { class = "pr-insp-warn" })
			kit.glyph(warn, "i", "warn", "pr-insp-wic")
			local msg = labels.memRising or "Memory rising"
			if insp.anomaly.memDelta and insp.anomaly.memDelta > 0 then
				msg ..= " (+" .. formatSize(insp.anomaly.memDelta) .. ")"
			end
			kit.el(warn, "t", "span", { text = msg })
		end

		-- Key-Value rows
		local kv = kit.el(body, "kv", "div", { class = "pr-insp-kv" })
		if type(insp.cwd) == "string" and insp.cwd ~= "" then
			local cwd = insp.cwd
			inspectorKv(kv, "cwd", labels.cwd or "Working Directory", cwd, function(wrap)
				kit.el(wrap, "p", "span", { class = "pr-kv-v pr-kv-path", text = cwd, title = cwd })
				if not insp.isRemote then
					kit.button(wrap, "open", {
						class = "icon-btn pr-kv-ibtn",
						title = labels.openTerminal or "Open Terminal Here",
						["aria-label"] = labels.openTerminal or "Open Terminal Here",
						on = {
							click = function(ui)
								sendJson(ui, "openCwd", { path = cwd })
							end,
						},
					}, "terminal")
					kit.button(wrap, "rev", {
						class = "icon-btn pr-kv-ibtn",
						title = labels.revealDir or "Reveal Folder",
						["aria-label"] = labels.revealDir or "Reveal Folder",
						on = {
							click = function(ui)
								sendJson(ui, "revealPath", { path = cwd })
							end,
						},
					}, "folder-go")
				end
			end)
		end
		if type(insp.exe) == "string" and insp.exe ~= "" then
			inspectorKv(kv, "exe", labels.executable or "Executable", insp.exe, function(wrap)
				kit.el(wrap, "p", "span", { class = "pr-kv-v pr-kv-path", text = insp.exe, title = insp.exe })
			end)
		end
		if insp.listenText ~= "" then
			inspectorKv(kv, "listen", labels.listening or "Listening", insp.listenText, function(wrap)
				kit.el(wrap, "v", "span", { class = "pr-kv-v pr-kv-port", text = insp.listenText })
			end)
		end
		if insp.pane then
			local pane = insp.pane
			local label = if pane.tab and pane.tab ~= "" and pane.title and pane.title ~= ""
				then pane.tab .. " · " .. pane.title
				elseif pane.title and pane.title ~= "" then pane.title
				else pane.tab or ("Pane " .. tostring(pane.pane))
			inspectorKv(kv, "pane", labels.ternPane or "Tern pane", label, function(wrap)
				kit.el(wrap, "v", "span", { class = "pr-kv-v", text = label })
				kit.button(wrap, "jump", {
					class = "btn sm quiet pr-kv-act",
					text = labels.jumpPane or "Jump to Pane",
					on = {
						click = function(ui)
							sendJson(ui, "jumpPane", { pane = pane.pane })
						end,
					},
				})
			end)
		end
		if insp.parentPid then
			local ppid = insp.parentPid
			local pText = if insp.parentName then (insp.parentName .. " (" .. tostring(ppid) .. ")") else tostring(ppid)
			if insp.parentLive then
				inspectorKv(kv, "parent", labels.parent or "Parent", pText, function(wrap)
					kit.button(wrap, "go", {
						class = "pr-kv-link",
						text = pText,
						on = {
							click = function(ui)
								jumpToProcess(ui, ppid, insp.parentName)
							end,
						},
					})
				end)
			else
				inspectorKv(kv, "parent", labels.parent or "Parent", pText)
			end
		end
		if insp.user then
			inspectorKv(kv, "user", labels.user or "User", insp.user)
		end
		if insp.started then
			inspectorKv(kv, "started", labels.started or "Started", insp.started)
		end
		if insp.threads then
			inspectorKv(kv, "threads", labels.threads or "Threads", tostring(insp.threads))
		end
		if insp.nice ~= nil then
			inspectorKv(kv, "nice", labels.nice or "Nice", tostring(insp.nice))
		end
		if insp.gpuMemory then
			inspectorKv(kv, "gpumem", labels.gpuMem or "GPU memory", insp.gpuMemory)
		end
		if insp.diskText then
			inspectorKv(kv, "disk", labels.perfDisk or "Disk I/O", insp.diskText)
		end

		-- Command block
		if insp.cmd ~= "" then
			local cmdSec = kit.el(body, "cmdsec", "div", { class = "pr-insp-cmd-sec" })
			local ch = kit.el(cmdSec, "h", "div", { class = "pr-insp-cmd-h" })
			kit.el(ch, "l", "span", { class = "pr-kv-k", text = labels.commandLine or "Command" })
			kit.button(ch, "copy", {
				class = "btn sm quiet pr-kv-act",
				text = labels.copy or "Copy",
				on = {
					click = function(ui)
						sendJson(ui, "copyLine", { text = insp.cmd })
					end,
				},
			})
			kit.el(cmdSec, "c", "div", { class = "pr-insp-cmd", text = insp.cmd })
		end
	elseif insp.subtab == "ports" then
		if #insp.ports > 0 then
			local list = kit.el(body, "iports", "div", { class = "pr-ilist" })
			local cap = math.min(#insp.ports, 100)
			for i = 1, cap do
				local pt = insp.ports[i]
				local row = kit.el(list, "p" .. i, "div", { class = "pr-iport-row" })
				local topLine = kit.el(row, "t", "div", { class = "pr-iport-top" })
				kit.el(topLine, "pr", "span", { class = "pr-iport-proto", text = string.upper(pt.proto or "") })
				local lAddr = (pt.localAddr or "*") .. ":" .. tostring(pt.localPort or 0)
				kit.el(topLine, "la", "span", { class = "pr-iport-addr", text = lAddr })
				local isL = isListeningPort(pt)
				kit.el(topLine, "st", "span", {
					class = if isL then "pr-iport-st listen" else "pr-iport-st",
					text = socketStateLabel(pt.state),
				})
				if pt.remoteAddr and pt.remoteAddr ~= "" and pt.remotePort and pt.remotePort > 0 then
					kit.el(row, "r", "div", {
						class = "pr-iport-rem",
						text = "→ " .. pt.remoteAddr .. ":" .. tostring(pt.remotePort),
					})
				end
			end
		elseif not insp.canInspect then
			kit.el(body, "empty", "div", { class = "pr-iempty", text = labels.inspectUnavailable or "Process inspection is unavailable" })
		elseif not insp.detailLoaded then
			kit.el(body, "empty", "div", { class = "pr-iempty", text = labels.loadingPorts or "Reading ports…" })
		else
			kit.el(body, "empty", "div", { class = "pr-iempty", text = labels.noPorts or "No open ports" })
		end
	elseif insp.subtab == "files" then
		if #insp.openFiles > 0 then
			local list = kit.el(body, "ifiles", "div", { class = "pr-ilist" })
			local cap = math.min(#insp.openFiles, MAX_FILE_ROWS)
			for i = 1, cap do
				local fl = insp.openFiles[i]
				local row = kit.el(list, "f" .. i, "div", { class = "pr-ifile-row" })
				local kindStr = if fl.fd ~= nil then (tostring(fl.fd) .. " · " .. (fl.kind or "")) else (fl.kind or "")
				kit.el(row, "k", "span", { class = "pr-ifile-kind", text = kindStr })
				kit.el(row, "p", "span", { class = "pr-ifile-path", text = fl.path or "", title = fl.path })
			end
			if insp.openFilesTotal > cap then
				local rem = insp.openFilesTotal - cap
				local moreText = if labels.openFilesMore
					then string.format("%d / %d (%s)", cap, insp.openFilesTotal, fill(labels.openFilesMore, "__N__", tostring(rem)))
					else string.format("Showing %d of %d open files", cap, insp.openFilesTotal)
				kit.el(list, "more", "div", {
					class = "pr-inote",
					text = moreText,
				})
			end
		elseif not insp.canInspect then
			kit.el(body, "empty", "div", { class = "pr-iempty", text = labels.inspectUnavailable or "Process inspection is unavailable" })
		elseif not insp.detailLoaded then
			kit.el(body, "empty", "div", { class = "pr-iempty", text = labels.loadingFiles or "Reading open files…" })
		else
			kit.el(body, "empty", "div", { class = "pr-iempty", text = labels.noFiles or "No open files" })
		end
	end

	-- Inspector action bar: separate utility tools from termination actions so buttons never wrap into an orphan line
	local actBar = kit.el(drawer, "foot", "div", { class = "pr-insp-foot" })
	if insp.profile or insp.carlyOffered then
		local tools = kit.el(actBar, "tools", "div", { class = "pr-insp-acts" })
		if insp.profile then
			kit.button(tools, "profile", {
				class = "btn sm quiet",
				on = {
					click = function(ui)
						sendProfile(ui, { insp.pid })
					end,
				},
			}, "flame", labels.profile)
		end
		if insp.carlyOffered then
			kit.button(tools, "carly", {
				class = "btn sm quiet",
				on = {
					click = function(ui)
						askCarlyAbout(ui, insp)
					end,
				},
			}, "sparkle", labels.askCarly or "Ask Carly")
		end
	end
	local quits = kit.el(actBar, "quits", "div", { class = "pr-insp-acts end" })
	if insp.helperCount > 0 then
		kit.button(quits, "qtree", {
			class = "btn sm quiet",
			text = labels.quitTree or "Quit Tree",
			on = {
				click = function(ui)
					sendQuit(ui, { insp.pid }, false, true)
				end,
			},
		})
	end
	kit.button(quits, "quit", {
		class = "btn sm quiet",
		text = labels.quit,
		on = {
			click = function(ui)
				sendQuit(ui, { insp.pid }, false)
			end,
		},
	})
	kit.button(quits, "force", {
		class = "btn sm quiet pr-danger",
		text = labels.forceQuit,
		on = {
			click = function(ui)
				sendQuit(ui, { insp.pid }, true)
			end,
		},
	})
end

-- ------------------------------------------------------------------- parts: dedicated Ports view

-- A socket or file lookup can outlive its owner. Only offer Quit for the
-- original process, and check again if a click arrives after a new sample.
local function quitOwnerButton(parent, owner, className: string)
	local pid = owner.pid
	local function current()
		local p = procByPid[pid]
		return p and owner.born and owner.born ~= 0 and p.born == owner.born
	end
	if not current() then
		return
	end
	kit.button(parent, "q", {
		class = className,
		text = labels.quit,
		on = {
			click = function(ui)
				if current() then
					sendQuit(ui, { pid }, false)
				end
			end,
		},
	})
end

local function portsView(root, parent, pv)
	local wrap = kit.el(parent, "ports", "div", { class = "pr-ports" })

	-- Top strip: summary + filter + refresh, and file lock lookup row
	local pbar = kit.el(wrap, "bar", "div", { class = "pr-pbar" })
	local topRow = kit.el(pbar, "top", "div", { class = "pr-pbar-top" })
	local sumText = if pv and pv.loaded
		then string.format("%d listening · %d active", pv.listeningCount, pv.activeCount)
		else (labels.loadingPorts or "Reading ports…")
	kit.el(topRow, "sum", "span", { class = "pr-pbar-sum", text = sumText })
	local pfind = kit.search(topRow, "pfind", { class = "pr-psearch" }, "portFilter", {
		class = "",
		type = "text",
		placeholder = labels.filterPortsPlaceholder or "Filter ports, process, address…",
		["aria-label"] = labels.filterPorts or "Filter ports",
		value = if st.typing then nil else (st.query or ""),
		keys = PORT_FILTER_KEYS,
		on = PORT_FILTER_ON,
	}, "search", root)
	if st.query ~= "" then
		kit.button(pfind, "clr", {
			class = "icon-btn pr-clr-ibtn",
			title = labels.clearFilter,
			["aria-label"] = labels.clearFilter,
			on = { click = clearFilter },
		}, "x")
	end
	kit.button(topRow, "ref", {
		class = "icon-btn",
		title = labels.refresh or "Refresh ports",
		["aria-label"] = labels.refresh or "Refresh ports",
		on = {
			click = function(ui)
				sendJson(ui, "refreshPorts", {})
			end,
		},
	}, "refresh")

	-- Inline File Lock Lookup row
	local lockRow = kit.el(pbar, "lock", "div", { class = "pr-lock-row" })
	local lockWell = kit.el(lockRow, "well", "div", { class = "pr-lock-well" })
	kit.glyph(lockWell, "ic", "lock", "pr-lock-ic")
	kit.field(lockWell, "lockInput", {
		class = "pr-lock-in",
		type = "text",
		placeholder = labels.fileLocksPlaceholder or "Check which process holds a file path…",
		["aria-label"] = labels.fileLocks or "File lock lookup",
		value = if st.lockTyping then nil else st.lockPath,
		keys = LOCK_KEYS,
		on = LOCK_INPUT_ON,
	}, false, root)
	if st.lockPath ~= "" then
		kit.button(lockWell, "clr", {
			class = "icon-btn pr-clr-ibtn",
			title = labels.clear or "Clear",
			["aria-label"] = labels.clear or "Clear",
			on = {
				click = function(ui)
					st.lockPath = ""
					st.lockTyping = false
					if v.has("lockInput") then
						v.field(ui, "lockInput", "")
					end
					sendJson(ui, "fileLocks", { path = "" })
					refreshAndRender(ui)
				end,
			},
		}, "x")
	end
	kit.button(lockRow, "go", {
		class = "btn sm",
		text = labels.fileLocksCheck or "Check Locks",
		on = {
			click = function(ui)
				local path = trim(st.lockPath)
				if path ~= "" then
					sendJson(ui, "fileLocks", { path = path })
				end
			end,
		},
	})

	-- File lock result list (inline)
	local fl = pv and pv.fileLocks
	if fl and type(fl.path) == "string" and fl.path ~= "" then
		local res = kit.el(pbar, "lres", "div", { class = "pr-lock-res" })
		local lhead = kit.el(res, "h", "div", { class = "pr-lock-rh" })
		kit.el(lhead, "p", "span", { class = "pr-lock-rpath", text = fl.path, title = fl.path })
		if fl.locks and #fl.locks > 0 then
			for i, lk in fl.locks do
				local lrow = kit.el(res, "l" .. i, "div", { class = "pr-lock-item" })
				local pid = lk.pid
				local pname = lk.procName or (procByPid[pid] and procByPid[pid].name) or ("PID " .. tostring(pid))
				kit.el(lrow, "n", "span", { class = "pr-lock-inm", text = pname })
				kit.el(lrow, "pid", "span", { class = "pr-lock-ipid", text = tostring(pid) })
				kit.el(lrow, "sp", "span", { class = "pr-sp" })
				kit.button(lrow, "go", {
					class = "btn sm quiet",
					text = labels.inspectToggle or "Inspector",
					on = {
						click = function(ui)
							jumpToProcess(ui, pid, pname)
						end,
					},
				})
				quitOwnerButton(lrow, lk, "btn sm quiet pr-danger")
			end
		else
			kit.el(res, "none", "div", {
				class = "pr-lock-none",
				text = labels.noLocks or "No process holds this path",
			})
		end
	end

	-- Ports table
	local ptbl = kit.el(wrap, "ptbl", "div", { class = "pr-ptable" })
	local phead = kit.el(ptbl, "ph", "div", { class = "pr-phead", role = "row" })
	kit.el(phead, "port", "span", { class = "pr-phc port", text = labels.portsColPort or "Port" })
	kit.el(phead, "proto", "span", { class = "pr-phc proto", text = labels.portsColProto or "Proto" })
	kit.el(phead, "addr", "span", { class = "pr-phc addr", text = labels.portsColAddr or "Address" })
	kit.el(phead, "state", "span", { class = "pr-phc state", text = labels.portsColState or "State" })
	kit.el(phead, "proc", "span", { class = "pr-phc proc", text = labels.portsColProc or "Process" })
	kit.el(phead, "act", "span", { class = "pr-phc act" })

	local plist = kit.el(ptbl, "pl", "div", { class = "pr-plist", role = "table" })
	if not pv or not pv.loaded then
		kit.el(plist, "empty", "div", { class = "pr-iempty", text = labels.loadingPorts or "Reading network ports…" })
	elseif #pv.rows == 0 then
		kit.el(plist, "empty", "div", {
			class = "pr-iempty",
			text = if st.query ~= "" then (labels.noMatch or "No matching ports") else (labels.noPorts or "No open ports"),
		})
	else
		for i, pt in pv.rows do
			local row = kit.el(plist, "r" .. i, "div", { class = "pr-prow", role = "row" })
			kit.el(row, "port", "span", {
				class = "pr-pc port",
				text = ":" .. tostring(pt.localPort or 0),
			})
			kit.el(row, "proto", "span", {
				class = "pr-pc proto",
				text = string.upper(pt.proto or ""),
			})
			local addrStr = pt.localAddr or "*"
			if pt.remoteAddr and pt.remoteAddr ~= "" and pt.remotePort and pt.remotePort > 0 then
				addrStr ..= " → " .. pt.remoteAddr .. ":" .. tostring(pt.remotePort)
			end
			kit.el(row, "addr", "span", { class = "pr-pc addr", text = addrStr, title = addrStr })
			local isL = isListeningPort(pt)
			kit.el(row, "state", "span", {
				class = if isL then "pr-pc state listen" else "pr-pc state",
				text = socketStateLabel(pt.state),
			})
			local pid = pt.pid
			local pname = pt.procName or (pid and procByPid[pid] and procByPid[pid].name) or ""
			local procCell = kit.el(row, "proc", "div", { class = "pr-pc proc" })
			if pid then
				local pbtn = kit.el(procCell, "go", "button", {
					type = "button",
					class = "pr-pproc-btn",
					on = {
						click = function(ui)
							jumpToProcess(ui, pid, pname)
						end,
					},
				})
				kit.el(pbtn, "n", "span", { class = "pr-pproc-n", text = if pname ~= "" then pname else ("PID " .. tostring(pid)) })
				kit.el(pbtn, "id", "span", { class = "pr-pproc-id", text = tostring(pid) })
			else
				kit.el(procCell, "n", "span", { class = "pr-pproc-id", text = "—" })
			end
			local actCell = kit.el(row, "act", "div", { class = "pr-pc act" })
			quitOwnerButton(actCell, pt, "btn sm quiet pr-prow-quit")
		end
		if pv.totalMatched > #pv.rows then
			kit.el(plist, "trunc", "div", {
				class = "pr-inote",
				text = string.format("Showing %d of %d sockets — filter to narrow", #pv.rows, pv.totalMatched),
			})
		end
	end
end

-- ------------------------------------------------------------------- parts: Performance & History view

local function perfView(parent, pf)
	local wrap = kit.el(parent, "perf", "div", { class = "pr-perf" })

	-- Top range bar
	local top = kit.el(wrap, "top", "div", { class = "pr-perf-bar" })
	kit.segmented(
		kit.el(top, "win", "span", { class = "pr-perf-win" }),
		"seg",
		{ class = "seg mode-seg sm", ["aria-label"] = labels.historyRange or "Time range" },
		historyWindows,
		if pf then pf.windowId else tostring(st.historyWindow),
		function(ui, winId)
			local secs = tonumber(winId) or 120
			st.historyWindow = secs
			sendJson(ui, "requestHistory", { windowSecs = secs })
			refreshAndRender(ui)
		end
	)
	local metaParts = {}
	if pf and pf.hostName ~= "" then
		table.insert(metaParts, pf.hostName)
	end
	if pf and pf.uptime then
		table.insert(metaParts, fill(labels.upTitle or "up __VAL__", "__VAL__", pf.uptime))
	end
	kit.el(top, "meta", "span", { class = "pr-perf-meta", text = table.concat(metaParts, " · ") })

	local scroll = kit.el(wrap, "scroll", "div", { class = "pr-perf-scroll" })
	if not pf then
		kit.el(scroll, "empty", "div", { class = "pr-iempty", text = labels.reading })
		return
	end
	local grid = kit.el(scroll, "grid", "div", { class = "pr-perf-grid" })

	-- Panel 1: CPU + per-core load bars
	local cpuPanel = kit.el(grid, "cpu", "section", { class = "pr-perf-panel" })
	local cpuH = kit.el(cpuPanel, "h", "div", { class = "pr-perf-ph" })
	local cpuL = kit.el(cpuH, "l", "div", { class = "pr-perf-pt" })
	kit.el(cpuL, "k", "span", { class = "pr-perf-pk", text = labels.perfCpu or labels.cpu or "CPU" })
	kit.el(cpuL, "v", "span", { class = "pr-perf-pv", text = formatShare(pf.cpu) .. "%" })
	local cpuSub = {}
	if pf.cores > 0 then
		table.insert(cpuSub, tostring(pf.cores) .. " cores")
	end
	if pf.load then
		table.insert(cpuSub, string.format("load %.2f %.2f %.2f", pf.load[1], pf.load[2], pf.load[3]))
	end
	kit.el(cpuH, "s", "span", { class = "pr-perf-ps", text = table.concat(cpuSub, " · ") })
	kit.chart(cpuPanel, "trace", { class = "pr-perf-trace", ["aria-hidden"] = "true" }, pf.cpuTrace, PERF_TRACE, math.max(2, #pf.cpuTrace), "div")
	if pf.coreLoads and #pf.coreLoads > 0 then
		local cores = kit.el(cpuPanel, "cores", "div", { class = "pr-cores" })
		for i, loadPct in pf.coreLoads do
			local pct = math.clamp(loadPct or 0, 0, 100)
			local tone = if pct >= 92 then " crit" elseif pct >= 75 then " high" else ""
			local cell = kit.el(cores, "c" .. i, "div", { class = "pr-core" .. tone })
			local ch = kit.el(cell, "h", "div", { class = "pr-core-h" })
			kit.el(ch, "n", "span", { class = "pr-core-n", text = "C" .. tostring(i) })
			kit.el(ch, "v", "span", { class = "pr-core-v", text = string.format("%.0f%%", pct) })
			local barEl = kit.el(cell, "b", "div", { class = "pr-core-bar" })
			kit.el(barEl, "f", "div", { class = "pr-core-fill", ["--w"] = string.format("%.1f%%", pct) })
		end
	end

	-- Panel 2: Memory + Pressure + Breakdown + Swap
	local memPanel = kit.el(grid, "mem", "section", { class = "pr-perf-panel" })
	local memH = kit.el(memPanel, "h", "div", { class = "pr-perf-ph" })
	local memL = kit.el(memH, "l", "div", { class = "pr-perf-pt" })
	kit.el(memL, "k", "span", { class = "pr-perf-pk", text = labels.perfMemory or labels.memory or "Memory" })
	kit.el(memL, "v", "span", {
		class = "pr-perf-pv",
		text = formatSize(pf.memUsed) .. " / " .. formatSize(pf.memTotal),
	})
	kit.el(memH, "pr", "span", {
		class = "pr-pressure " .. pf.pressure,
		text = pressureLabel(pf.pressure),
	})
	kit.chart(memPanel, "trace", { class = "pr-perf-trace", ["aria-hidden"] = "true" }, pf.memTrace, PERF_TRACE, math.max(2, #pf.memTrace), "div")
	if pf.memParts then
		local mp = pf.memParts
		local stack = kit.el(memPanel, "stack", "div", { class = "pr-mem-stack", ["aria-hidden"] = "true" })
		kit.el(stack, "app", "span", { class = "pr-mseg app", ["--w"] = mp.appPct .. "%" })
		kit.el(stack, "wired", "span", { class = "pr-mseg wired", ["--w"] = mp.wiredPct .. "%" })
		kit.el(stack, "comp", "span", { class = "pr-mseg comp", ["--w"] = mp.compPct .. "%" })
		kit.el(stack, "cached", "span", { class = "pr-mseg cached", ["--w"] = mp.cachedPct .. "%" })

		local legend = kit.el(memPanel, "leg", "div", { class = "pr-mem-legend" })
		local legItems = {
			{ id = "app", cls = "app", label = labels.perfMemApp or "App", val = formatSize(mp.appBytes) },
			{ id = "wired", cls = "wired", label = labels.perfMemWired or "Wired", val = formatSize(mp.wiredBytes) },
			{ id = "comp", cls = "comp", label = labels.perfMemCompressed or "Compressed", val = formatSize(mp.compBytes) },
			{ id = "cached", cls = "cached", label = labels.perfMemCached or "Cached", val = formatSize(mp.cachedBytes) },
		}
		for _, li in legItems do
			local item = kit.el(legend, li.id, "div", { class = "pr-mem-li" })
			kit.el(item, "sw", "span", { class = "pr-mem-sw " .. li.cls })
			kit.el(item, "k", "span", { class = "pr-mem-lk", text = li.label })
			kit.el(item, "v", "span", { class = "pr-mem-lv", text = li.val })
		end
	end
	if pf.swapTotal > 0 or pf.swapUsed > 0 then
		local swapRow = kit.el(memPanel, "swap", "div", { class = "pr-kv-row pr-perf-kv" })
		kit.el(swapRow, "k", "span", { class = "pr-kv-k", text = labels.perfSwap or "Swap" })
		kit.el(swapRow, "v", "span", {
			class = "pr-kv-v",
			text = formatSize(pf.swapUsed) .. " / " .. formatSize(pf.swapTotal),
		})
	end

	-- Panel 3: GPU & I/O
	local ioPanel = kit.el(grid, "io", "section", { class = "pr-perf-panel" })
	local ioH = kit.el(ioPanel, "h", "div", { class = "pr-perf-ph" })
	local ioL = kit.el(ioH, "l", "div", { class = "pr-perf-pt" })
	kit.el(ioL, "k", "span", {
		class = "pr-perf-pk",
		text = if pf.gpu ~= nil
			then ((labels.perfGpu or "GPU") .. " & " .. (labels.perfDisk or "I/O"))
			else ((labels.perfDisk or "Disk I/O") .. " & " .. (labels.perfNetwork or "Network")),
	})
	if pf.gpu ~= nil then
		kit.el(ioL, "v", "span", { class = "pr-perf-pv", text = formatShare(pf.gpu) .. "%" })
	end
	local gpuSub = {}
	if pf.gpuMemory and pf.gpuMemory > 0 then
		table.insert(gpuSub, formatSize(pf.gpuMemory))
	end
	if pf.gpuCores and pf.gpuCores > 0 then
		table.insert(gpuSub, tostring(pf.gpuCores) .. " GPU cores")
	end
	if #gpuSub > 0 then
		kit.el(ioH, "s", "span", { class = "pr-perf-ps", text = table.concat(gpuSub, " · ") })
	end
	if pf.gpu ~= nil and #pf.gpuTrace > 0 then
		kit.chart(ioPanel, "trace", { class = "pr-perf-trace gpu", ["aria-hidden"] = "true" }, pf.gpuTrace, PERF_GPU_TRACE, math.max(2, #pf.gpuTrace), "div")
	end
	local ioList = kit.el(ioPanel, "list", "div", { class = "pr-perf-iokv" })
	inspectorKv(ioList, "dr", (labels.perfDisk or "Disk I/O") .. " (R / W)", formatRateAlways(pf.diskRead) .. " / " .. formatRateAlways(pf.diskWrite))
	inspectorKv(ioList, "net", (labels.perfNetwork or "Network") .. " (RX / TX)", formatRateAlways(pf.netRx) .. " / " .. formatRateAlways(pf.netTx))

	-- Panel 4: History Spikes / Time-Travel
	local evPanel = kit.el(grid, "ev", "section", { class = "pr-perf-panel" })
	local evH = kit.el(evPanel, "h", "div", { class = "pr-perf-ph" })
	local evL = kit.el(evH, "l", "div", { class = "pr-perf-pt" })
	kit.el(evL, "k", "span", { class = "pr-perf-pk", text = labels.perfSpikes or "Notable Events" })
	kit.el(evH, "s", "span", {
		class = "pr-perf-ps",
		text = if #pf.events > 0 then (tostring(#pf.events) .. " · " .. pf.windowLabel) else pf.windowLabel,
	})
	if #pf.events == 0 then
		kit.el(evPanel, "empty", "div", {
			class = "pr-iempty",
			text = labels.perfNoSpikes or "No notable spikes in this window",
		})
	else
		local evList = kit.el(evPanel, "list", "div", { class = "pr-spike-list" })
		for i, ev in pf.events do
			local row = kit.el(evList, "e" .. i, "div", { class = "pr-spike-row" })
			local topL = kit.el(row, "t", "div", { class = "pr-spike-top" })
			local rawKind = ev.kind or "spike"
			local isBad = rawKind == "memory_pressure" or string.find(string.lower(rawKind), "crit", 1, true) ~= nil
			kit.el(topL, "k", "span", {
				class = if isBad then "pr-spike-kind crit" else "pr-spike-kind",
				text = eventKindLabel(rawKind),
			})
			if ev.peak ~= nil then
				kit.el(topL, "p", "span", {
					class = "pr-spike-peak",
					text = if type(ev.peak) == "number" then string.format("%.1f%%", ev.peak) else tostring(ev.peak),
				})
			end
			if ev.ts and pf.now then
				kit.el(topL, "a", "span", {
					class = "pr-spike-age",
					text = formatAge(pf.now - ev.ts, true),
				})
			end
			if ev.summary and ev.summary ~= "" then
				kit.el(row, "s", "div", { class = "pr-spike-sum", text = ev.summary })
			end
			if ev.top and #ev.top > 0 then
				local culprits = kit.el(row, "c", "div", { class = "pr-culprits" })
				local cap = math.min(#ev.top, 4)
				for j = 1, cap do
					local c = ev.top[j]
					local cpid = c.pid
					local cname = c.name or ("PID " .. tostring(cpid))
					local metric = if c.cpu and c.cpu > 0 then (formatShare(c.cpu) .. "%") elseif c.memory and c.memory > 0 then formatSize(c.memory) else ""
					local label = if metric ~= "" then (cname .. " " .. metric) else cname
					local live = cpid and procByPid[cpid] ~= nil
					kit.button(culprits, "p" .. j, {
						class = if live then "pr-culprit live" else "pr-culprit",
						text = label,
						on = {
							click = function(ui)
								jumpToProcess(ui, cpid, cname)
							end,
						},
					})
				end
			end
		end
	end
end

-- ------------------------------------------------------------------- parts: foot, phone pill & page

local function foot(top, f)
	local d = f.detail
	local showFoot = d ~= nil and f.tab == "processes"
	local box = kit.el(top, "foot", "div", { class = if showFoot then "pr-foot on" else "pr-foot" })
	if d and d.appIcon then
		kit.el(box, "ic-img", "span", {
			class = "pr-fic app",
			["aria-hidden"] = "true",
			canvas = { { "image", 0, 0, FOOT_ICON_SIZE, FOOT_ICON_SIZE, d.appIcon, radius = 6 } },
		})
	else
		kit.el(box, "ic", "span", { class = "pr-fic", ["aria-hidden"] = "true", icon = d and d.icon })
	end
	local main = kit.el(box, "main", "div", { class = "pr-fmain" })
	if d then
		kit.detail(main, "d", { name = d.name, facts = d.facts, detail = d.line }, DETAIL)
	end
	kit.button(box, "inspect", {
		class = if d and d.count == 1 then "icon-btn pr-finsp" else "icon-btn pr-finsp none",
		title = labels.inspectToggle or "Inspector",
		["aria-label"] = labels.inspectToggle or "Inspector",
		on = {
			click = function(ui)
				toggleInspector(ui, true)
			end,
		},
	}, "sidebar")
	kit.button(box, "profile", {
		class = if f.profile then "btn sm quiet" else "btn sm quiet none",
		title = labels.profileTitle,
		on = {
			click = function(ui)
				sendProfile(ui, nil)
			end,
		},
	}, "flame", labels.profile)
	kit.button(box, "stop", {
		class = if f.stoppable then "btn sm quiet" else "btn sm quiet none",
		title = if d and d.stopped then labels.continueTitle else labels.stopTitle,
		text = if d and d.stopped then labels.continue else labels.stop,
		on = {
			click = function(ui)
				sendStop(ui, nil)
			end,
		},
	})
	kit.button(box, "qtree", {
		class = if d and d.count == 1 and d.helperCount and d.helperCount > 0 then "btn sm quiet" else "btn sm quiet none",
		text = labels.quitTree or "Quit Tree",
		on = {
			click = function(ui)
				sendQuit(ui, nil, false, true)
			end,
		},
	})
	local quit = kit.button(box, "quit", {
		class = "btn sm quiet",
		title = labels.quitTitle,
		on = {
			click = function(ui)
				sendQuit(ui, nil, false)
			end,
		},
	}, nil, labels.quit)
	kit.kbds(quit, "k", quitKeys)
	local force = kit.button(box, "force", {
		class = "btn sm quiet pr-danger",
		title = labels.forceQuitTitle,
		on = {
			click = function(ui)
				sendQuit(ui, nil, true)
			end,
		},
	}, nil, labels.forceQuit)
	kit.kbds(force, "k", forceKeys)
end

local function pill(top, f)
	local acts = {}
	if f.page then
		local pid = f.page.pid
		table.insert(acts, {
			key = "profile",
			label = labels.profile,
			glyph = "flame",
			off = f.page.gone or not f.page.profile,
			press = function(ui)
				sendProfile(ui, { pid })
			end,
		})
		if f.stoppable then
			local stopped = f.page.stopped
			table.insert(acts, {
				key = "stop",
				label = if stopped then labels.continue else labels.stop,
				glyph = if stopped then "play" else "pause",
				off = f.page.gone,
				press = function(ui)
					sendStop(ui, { pid })
				end,
			})
		end
		table.insert(acts, {
			key = "quit",
			label = labels.quitPage,
			primary = true,
			off = f.page.gone,
			press = function(ui)
				sendQuit(ui, { pid }, false)
			end,
			hold = function(ui)
				sendQuit(ui, { pid }, true)
			end,
		})
	else
		table.insert(acts, {
			key = "pause",
			label = if f.paused then labels.resume else labels.pause,
			glyph = if f.paused then "play" else "pause",
			press = function(ui)
				sendJson(ui, "pause")
			end,
		})
		table.insert(acts, {
			key = "interval",
			label = f.every or "",
			glyph = "clock",
			press = function(ui, ev)
				sendJson(ui, "interval", pointer(ev))
			end,
		})
		table.insert(acts, { key = "live", note = if f.paused then labels.paused else labels.live })
	end
	local bp = kit.toolbar(top, "bp", { class = if #acts == 0 then "bp empty" else "bp", ["aria-label"] = labels.actions })
	local row = kit.el(kit.el(bp, "pill", "div", { class = "bp-pill" }), "acts", "div", { class = "bp-acts" })
	local gap = false
	for _, a in acts do
		if (a.note or a.primary) and not gap then
			kit.el(row, "gap", "span", { class = "bp-gap" })
			gap = true
		end
		if a.note then
			kit.el(row, a.key, "span", { class = "bp-note", role = "status", text = a.note })
		else
			kit.button(row, a.key, {
				class = "tp-press tp-btn " .. (if a.primary then "bp-go" else "bp-act") .. (if a.hold then " bp-hold" else ""),
				["aria-label"] = a.label,
				["data-key"] = a.key,
				disabled = a.off == true,
				on = if a.off then nil else { click = a.press, contextmenu = a.hold },
			}, a.glyph, a.label, PILL)
		end
	end
end

local function pageView(top, p)
	local box = kit.el(top, "page" .. p.pid, "div", {
		class = if p.gone then "pr-pin pr-in gone" else "pr-pin pr-in",
		role = "region",
		["aria-label"] = p.name,
		title = p.title,
	})
	local head = kit.el(box, "h", "div", { class = "pr-ph" })
	kit.el(head, "hs", "span", { class = "pr-phs" })
	local t = kit.el(head, "t", "div", { class = "pr-pt" })
	kit.el(t, "n", "h2", { class = "pr-pn", text = p.name })
	kit.el(t, "s", "span", { class = "pr-ps", text = p.sub })
	kit.button(head, "more", {
		class = "pr-pmore tp-press tp-btn",
		["aria-label"] = labels.more,
		on = {
			click = function(ui, ev)
				sendMenu(ui, { p.pid }, ev)
			end,
		},
	}, "more")
	local scroll = kit.el(box, "scroll", "div", { class = "pr-pscroll" })
	local card = kit.el(scroll, "card", "div", { class = "pr-pcard" })
	local ch = kit.el(card, "ch", "div", { class = "pr-pch" })
	kit.el(ch, "cl", "span", { class = "pr-pcl", text = p.span })
	kit.el(ch, "cv", "span", { class = "pr-pcv", text = p.value })
	kit.chart(card, "trace", { class = "pr-trace", ["aria-hidden"] = "true" }, p.trace, PAGE_TRACE, frame.history, "span")
	kit.el(scroll, "fh", "h3", { class = "ps-section", text = labels.facts })
	local facts = {}
	for i, label in labels.pageFacts do
		facts[i] = { id = i, label = label, value = p.facts[i] or "" }
	end
	if p.extraFacts then
		for _, ef in p.extraFacts do
			table.insert(facts, ef)
		end
	end
	kit.facts(scroll, "facts", { class = "ps-group", role = "group", ["aria-label"] = labels.facts }, facts, FACTS)
	local cmdh = kit.el(scroll, "cmdh", "div", { class = "pr-pcmdh" })
	kit.el(cmdh, "cmdt", "h3", { class = "ps-section", text = labels.commandLine })
	kit.button(cmdh, "copy", {
		class = "pr-copy tp-press tp-btn",
		["data-key"] = "copy-cmd",
		on = {
			click = function(ui)
				sendJson(ui, "copyLine", { text = p.line })
			end,
		},
	}, nil, labels.copy)
	kit.el(scroll, "cmd", "div", { class = "pr-pcmd", text = p.line })
end

-- ------------------------------------------------------------------- root draw & rows

local function draw(root, f)
	kit.style(root, LOOK)
	local phone = f.phone == true
	local filtering = (f.query or "") ~= ""
	local hierarchical = f.tree == true or f.group == true
	local inspShown = (not phone) and f.tab == "processes" and f.inspector ~= nil
	local topCls = "tn-procs"
		.. (if hierarchical then "" else " flat")
		.. (if phone then " ph" else "")
		.. (if f.note and f.tab == "processes" then " noted" else "")
		.. (if inspShown then " insp-open" else "")
	local top = kit.el(root, "root", "div", {
		class = topCls,
		role = "region",
		["aria-label"] = labels.processes,
		on = { contextmenu = context },
	})
	bar(top, f)
	subbar(top, f)
	chips(top, f, filtering)

	local main = kit.el(top, "main", "div", { class = "pr-main" })
	local stage = kit.el(main, "stage", "div", { class = "pr-stage" })
	-- Keep the process table wrap mounted across tab switches so column label
	-- probes (`watch_labels`) and virtual list scroll stay intact.
	local tw = kit.el(stage, "tw", "div", {
		class = if f.tab == "processes" then "pr-table-wrap" else "pr-table-wrap hidden",
	})
	headers(tw, f)
	tableOf(root, tw, f, filtering)
	if not phone and f.tab == "ports" then
		portsView(root, stage, f.ports)
	elseif not phone and f.tab == "perf" then
		perfView(stage, f.perf)
	end
	if inspShown then
		inspectorView(main, f.inspector)
	end

	foot(top, f)
	pill(top, f)
	if phone and f.page then
		pageView(top, f.page)
	end
end

local function render(ui, f)
	if type(f) == "table" then
		frame = f
	end
	v.render(ui, "", nil, draw, frame)
	if not frame.phone then
		swiped = nil
	end
end

refreshAndRender = function(ui)
	syncToCapAndWindow(ui)
	render(ui, buildFrame())
end

local function drawRow(rowEl, r)
	kit.slot(rowEl).on = r.on == true
	kit.glyph(rowEl, "tw", "chev", "tw")
	if r.appIcon then
		local sz = if frame.phone then PHONE_ICON_SIZE else ROW_ICON_SIZE
		kit.el(rowEl, "ic-img", "span", {
			class = "pr-ic",
			["aria-hidden"] = "true",
			canvas = { { "image", 0, 0, sz, sz, r.appIcon, radius = if frame.phone then 6 else 2 } },
		})
	else
		kit.glyph(rowEl, "ic", r.icon, "pr-ic")
	end

	-- When in Group mode and folded, display the group's aggregated totals.
	local gAgg = if frame.group and r.shut then groupTotalsByLeaderPid[r.pid] else nil
	local displayName = if gAgg then gAgg.label else r.name
	local cpuVal = if gAgg then gAgg.cpu else (r.cpu or 0)
	local memVal = if gAgg then gAgg.memory else (r.memory or 0)
	local gpuVal = if gAgg then (if gAgg.hasGpu then gAgg.gpu else nil) else r.gpu
	local threadsVal = if gAgg then (if gAgg.hasThreads then gAgg.threads else nil) else r.threads
	local diskVal = if gAgg then gAgg.disk else (r.disk or 0)

	local lbl = kit.el(rowEl, "lbl", "span", { class = "lbl", role = "gridcell" })
	kit.el(lbl, "n", "span", { class = "pr-n", text = displayName })

	-- Inline subtle desktop tags (group count, listening ports, Tern pane, mem rising)
	if not frame.phone then
		local grpTag = if gAgg
			then (if labels.nProcs then fill(labels.nProcs, "__N__", tostring(gAgg.count)) else (tostring(gAgg.count) .. " procs"))
			else nil
		local ports = if gAgg then gAgg.ports else listeningPortsByPid[r.pid]
		local portTag = if ports and #ports > 0 then formatPortList(ports, 2) else nil
		local paneInfo = paneByPid[r.pid]
		local paneTag = if paneInfo and (st.scope == "tern" or paneInfo.pid == r.pid)
			then (paneInfo.title and paneInfo.title ~= "" and paneInfo.title or paneInfo.tab)
			else nil
		local hasAnom = (if gAgg then gAgg.anyAnomaly else (anomalyByPid[r.pid] ~= nil))
		if grpTag or portTag or paneTag or hasAnom then
			local tags = kit.el(lbl, "tags", "span", { class = "pr-tags" })
			if grpTag then
				kit.el(tags, "g", "span", { class = "pr-tag pr-tag-grp", text = grpTag })
			end
			if portTag then
				kit.el(tags, "p", "span", { class = "pr-tag pr-tag-port", text = portTag })
			end
			if paneTag then
				kit.el(tags, "t", "span", { class = "pr-tag pr-tag-pane", text = paneTag })
			end
			if hasAnom then
				kit.el(tags, "w", "span", { class = "pr-tag pr-tag-warn", text = labels.memRisingShort or "mem rising" })
			end
		end
	end

	kit.el(lbl, "a", "span", { class = "pr-a", text = if gAgg then "" else formatArgs(r.cmd) })
	local helpersText = if r.shut and r.helpers and r.helpers > 0 then formatHelpers(r.helpers) else ""
	kit.el(lbl, "s", "span", { class = "pr-sub", text = helpersText })

	local memPct = if r.maxMemory and r.maxMemory > 0 then formatPct(memVal / r.maxMemory) else 0
	local bars = { formatPct(cpuVal / 100.0), memPct }
	local cells = {
		pid = tostring(r.pid),
		user = r.user or "",
		cpu = formatShare(cpuVal),
		memory = formatSize(memVal),
		gpu = if gpuVal ~= nil then formatShare(gpuVal) else "",
		threads = if threadsVal ~= nil then tostring(threadsVal) else "",
		disk = formatRate(diskVal),
	}
	for _, c in COLUMNS do
		local barIdx = BAR[c]
		kit.el(rowEl, c, "span", {
			class = CELL[c],
			role = "gridcell",
			text = cells[c],
			["--p"] = barIdx and (tostring(bars[barIdx]) .. "%"),
		})
	end
	if frame.phone then
		kit.swipeActions(rowEl, "sw", { class = "pr-swl" }, rowActions, SWIPED)
	end
end

local function renderRow(ui, key: string, pid: number, r)
	local helpersText = if r.shut and r.helpers and r.helpers > 0 then formatHelpers(r.helpers) else ""
	local cls = "tree-row pr-row tp-press " .. stateClass(r.state or "other")
	if r.on then cls ..= " on" end
	if r.cur then cls ..= " cur" end
	if not r.kids then cls ..= " leaf" end
	if r.shut then cls ..= " shut" end
	if r.context then cls ..= " dim" end
	if r.own then cls ..= " own" end
	if helpersText ~= "" then cls ..= " subbed" end
	v.render(ui, key, {
		class = cls,
		role = "row",
		["aria-selected"] = if r.on then "true" else "false",
		["data-pid"] = tostring(pid),
		["aria-level"] = tostring((r.depth or 0) + 1),
		["aria-expanded"] = r.kids and (if r.shut then "false" else "true"),
		["--depth"] = tostring(r.depth or 0),
		swipe = if frame.phone then SWIPE else nil,
		on = rowOn,
	}, drawRow, r)
end

-- ------------------------------------------------------------------- host events & lifecycle

local function handleHostEvent(ui, ev): boolean
	if ev.key ~= "procs" then
		return false
	end
	local msg = jsonDecode(ev.value)
	if type(msg) ~= "table" then
		return true
	end
	local cmd = msg.cmd
	if cmd == "select" and type(msg.pid) == "number" then
		local idx = rowOfPid[msg.pid]
		if idx then
			pick(msg.pid, "replace")
			syncInspect(ui)
			refreshAndRender(ui)
			ui.reveal("list", idx - 1, "nearest")
		end
	elseif cmd == "page" and type(msg.pid) == "number" then
		openPage(ui, msg.pid)
	elseif cmd == "pop_page" then
		if st.page then
			st.page = nil
			refreshAndRender(ui)
		end
	elseif cmd == "filter" and type(msg.text) == "string" then
		st.query = string.lower(msg.text)
		st.typing = false
		typed = msg.text
		refreshAndRender(ui)
	elseif cmd == "copy" then
		sendCopy(ui, nil)
	elseif cmd == "menu" then
		sendMenu(ui, nil, { clientX = msg.x or 0, clientY = msg.y or 0 })
	elseif cmd == "quit" then
		sendQuit(ui, nil, msg.force == true, msg.tree == true)
	elseif cmd == "tab" and type(msg.tab) == "string" then
		if msg.tab == "perf" and snap and snap.historySeries and snap.historySeries.windowSecs then
			st.historyWindow = snap.historySeries.windowSecs
		end
		switchTab(ui, msg.tab)
	elseif cmd == "mode" and type(msg.mode) == "string" then
		if msg.mode == "group" then
			st.group = true
			sendJson(ui, "tree", { on = false })
			refreshAndRender(ui)
		elseif msg.mode == "tree" then
			st.group = false
			sendJson(ui, "tree", { on = true })
			refreshAndRender(ui)
		elseif msg.mode == "list" then
			st.group = false
			sendJson(ui, "tree", { on = false })
			refreshAndRender(ui)
		end
	elseif cmd == "scope" and type(msg.scope) == "string" then
		if msg.scope == "all" or msg.scope == "tern" or msg.scope == "listening" then
			st.scope = msg.scope
			if msg.scope == "listening" then
				sendJson(ui, "refreshPorts", {})
			end
			refreshAndRender(ui)
		end
	elseif cmd == "inspector" then
		if msg.subtab == "overview" or msg.subtab == "ports" or msg.subtab == "files" then
			st.inspectorTab = msg.subtab
		end
		toggleInspector(ui, msg.open == true)
	elseif cmd == "historyWindow" and type(msg.windowSecs) == "number" then
		st.historyWindow = msg.windowSecs
		sendJson(ui, "requestHistory", { windowSecs = st.historyWindow })
		refreshAndRender(ui)
	elseif cmd == "fileLocks" and type(msg.path) == "string" then
		st.lockPath = msg.path
		st.lockTyping = false
		if msg.path ~= "" then
			st.tab = "ports"
		end
		refreshAndRender(ui)
	end
	return true
end

local function copyKeyList(src: any, fallback: { string }): { string }
	if type(src) ~= "table" or #src == 0 then
		return fallback
	end
	local out = {}
	for i = 1, #src do
		out[i] = tostring(src[i])
	end
	return table.freeze(out)
end

local function applyKeys(data: any)
	if data and data.keys then
		quitKeys = copyKeyList(data.keys.quit, DEFAULT_QUIT_KEYS)
		forceKeys = copyKeyList(data.keys.forceQuit, DEFAULT_FORCE_KEYS)
	end
end

local function mount(ui, data)
	labels = data.labels
	applyKeys(data)
	columns = data.columns
	for _, c in columns do
		colByCode[c.code] = c
	end
	tabs = table.freeze({
		table.freeze({ id = "processes", label = labels.tabProcesses or labels.processes or "Processes" }),
		table.freeze({ id = "ports", label = labels.tabPorts or "Ports" }),
		table.freeze({ id = "perf", label = labels.tabPerf or "Perf" }),
	})
	modes = table.freeze({
		table.freeze({ id = "group", label = labels.group or "Group" }),
		table.freeze({ id = "list", label = labels.list }),
		table.freeze({ id = "tree", label = labels.tree }),
	})
	phoneModes = table.freeze({
		table.freeze({ id = "list", label = labels.list }),
		table.freeze({ id = "tree", label = labels.tree }),
	})
	historyWindows = table.freeze({
		table.freeze({ id = "120", label = labels.winLive or "Live" }),
		table.freeze({ id = "600", label = "10m" }),
		table.freeze({ id = "3600", label = "1h" }),
		table.freeze({ id = "86400", label = "24h" }),
		table.freeze({ id = "604800", label = "7d" }),
	})
	rowActions = table.freeze({
		table.freeze({ id = "q", class = "pr-swq", label = labels.quitShort, icon = "x" }),
		table.freeze({ id = "f", class = "pr-swf", label = labels.force, icon = "bolt" }),
	})
	rowOn = table.freeze({
		swipe = function(u, ev)
			rowSwipe(u, ev.key, ev.value)
		end,
	})
	handle = ui.cap.open("procs", {})
	ui.cap.subscribe("procs")
	if data and data.settings then
		ui.cap.call("procs", "settings", data.settings)
	end
	snap = ui.cap.request("procs", "snapshot")
	reconcileSample()
	refreshAndRender(ui)
end

local function update(ui, data)
	applyKeys(data)
	if data and data.settings then
		ui.cap.call("procs", "settings", data.settings)
	end
	snap = ui.cap.request("procs", "snapshot")
	reconcileSample()
	refreshAndRender(ui)
end

return {
	mount = mount,
	update = update,
	event = function(ui, ev)
		if handleHostEvent(ui, ev) then
			return
		end
		v.event(ui, ev)
	end,
	row = function(ui, _list, rowKey, key, record, _index)
		renderRow(ui, rowKey, key, record)
	end,
	retire = function(_ui, _list, rowKey, _key)
		v.forget(rowKey)
		if swiped == rowKey then
			swiped = nil
		end
	end,
	changed = function(ui, _handle, _revision)
		snap = ui.cap.request("procs", "snapshot")
		reconcileSample()
		refreshAndRender(ui)
	end,
	reply = function(_ui, _ticket, _ok, _value)
	end,
}
