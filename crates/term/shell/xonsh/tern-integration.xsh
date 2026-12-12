# Tern's xonsh shell integration: OSC 133/7 marks, and the native prompt (`tbr;`)
# drawn by Tern around prompt_toolkit's line editor.
def _ksi_setup():
	import json, os, select, socket, sys, time, urllib.parse
	from xonsh.built_ins import XSH
	from xonsh.environ import xonshrc_context
	from xonsh.events import events

	env = XSH.env
	flags = str(env.get("KITTY_SHELL_INTEGRATION", "")).split()
	env_keys = [k for k in str(env.get("TERN_PROMPT_ENV", "")).split(":") if k]
	path_first = []
	for e in str(env.get("TERN_PATH_PREPEND", "")).split(os.pathsep):
		if e and e not in path_first:
			path_first.append(e)
	for name in ("KITTY_SHELL_INTEGRATION", "TERN_PROMPT_COLUMNS", "TERN_PROMPT_ENV",
				"TERN_PROMPT_FILE", "TERN_PATH_PREPEND", "TERN_RESUME_FILE"):
		if env.is_manually_set(name):
			del env[name]

	# Tern takes the keys typed until the first prompt and shows its header;
	# a shell that ends up without the native prompt says so (`tbr;q`, see
	# decide()).
	starting = ("no-bridge" not in flags and os.name == "posix" and sys.stdin.isatty() and sys.stdout.isatty()
		and not (os.environ.get("TMUX") or os.environ.get("STY") or os.environ.get("ZELLIJ")))
	if starting:
		sys.stdout.write("\x1b_tbr;s;xonsh\x1b\\"); sys.stdout.flush()

	loaded = xonshrc_context(
		rcfiles=env.get("XONSHRC"), rcdirs=env.get("XONSHRC_DIR"),
		execer=XSH.execer, ctx=XSH.ctx, env=env, login=env.get("XONSH_LOGIN", True),
	)
	@events.on_post_rc
	def _ksi_rc(**_):
		XSH.rc_files = list(loaded)

	if path_first:
		env["PATH"] = path_first + [e for e in env["PATH"] if e not in path_first]

	marks = "no-prompt-mark" not in flags
	cwd_on = "no-cwd" not in flags
	title_on = "no-title" not in flags
	cursor_on = "no-cursor" not in flags
	bridge_on = "no-bridge" not in flags
	host = socket.gethostname()

	# Straight to the terminal; on Windows, where "/dev/tty" names a file
	# (`C:\dev\tty`), through standard output.
	def emit(text):
		if os.name == "posix":
			try:
				with open("/dev/tty", "w", encoding="utf-8") as tty:
					tty.write(text)
				return
			except OSError:
				pass
		out = sys.__stdout__
		if out is not None:
			out.write(text); out.flush()

	def report_cwd():
		if not cwd_on:
			return
		p = str(env.get("PWD") or os.getcwd())
		if os.sep == "\\":
			p = p.replace("\\", "/")
			if not p.startswith("/"): p = "/" + p
		emit("\x1b]7;file://" + host + urllib.parse.quote(p, safe="/") + "\x07")

	def set_title(t):
		if title_on:
			emit("\x1b]2;" + "".join(c for c in str(t) if ord(c) >= 32 and ord(c) != 127) + "\x07")

	def unesc(s):
		if "\\" not in s: return s
		out, i, n = [], 0, len(s)
		while i < n:
			if s[i] == "\\" and i + 1 < n:
				i += 1
				out.append({"\\": "\\", "n": "\n", "r": "\r", "t": "\t"}.get(s[i], "\\" + s[i]))
			else:
				out.append(s[i])
			i += 1
		return "".join(out)

	raw_active = [False]; drawn = []; hooked = []; shown = []
	def prompt_app():
		return getattr(getattr(XSH.shell, "prompter", None), "app", None)
	def rendered(app):
		if drawn:
			drawn.clear(); app.output.write_raw("\x1b]133;B\x07"); app.output.flush()
	def unmark():
		drawn.clear()
		while shown:
			ws, p = shown.pop()
			if ws: env["PROMPT"] = p
			elif env.is_manually_set("PROMPT"): del env["PROMPT"]

	@events.on_pre_prompt_format
	def _ksi_pf(**_):
		decide()
		if st["native"]: claim(); return
		if not raw_active[0] or shown or not marks or prompt_app() is not None: return
		p = env.get("PROMPT", "")
		shown.append((env.is_manually_set("PROMPT"), p))
		env["PROMPT"] = (lambda: str(p()) + "\001\x1b]133;B\x07\002") if callable(p) else str(p) + "\001\x1b]133;B\x07\002"

	@events.on_post_prompt
	def _ksi_pp(**_):
		if raw_active[0]: unmark()

	@events.on_precommand
	def _ksi_pre(cmd="", **_):
		if not raw_active[0]: return
		unmark(); line = str(cmd).rstrip("\n")
		if marks: emit("\x1b]133;C;cmdline_url=" + urllib.parse.quote(line, safe="") + "\x07")
		set_title(line)
		if cursor_on: emit("\x1b[2 q")

	@events.on_postcommand
	def _ksi_post(rtn=0, **_):
		if raw_active[0] and marks:
			emit("\x1b]133;D;%d\x07" % (rtn if isinstance(rtn, int) else 0))

	@events.on_chdir
	def _ksi_cd(**_):
		report_cwd()

	def emit_raw_prompt():
		report_cwd()
		if cursor_on: emit("\x1b[5 q")
		if marks:
			emit("\x1b]133;A\x07")
			app = prompt_app()
			if app is not None:
				if app not in hooked: app.after_render += rendered; hooked.append(app)
				drawn[:] = [True]

	# The native prompt: prompt_toolkit edits every line, with the user's key
	# bindings and completions. The prompt is two rows prompt_toolkit knows
	# of and repaints by row: the header's (`tern_header=1`: Tern draws the
	# header there, `tbr;r` before it) and the input row. Tern answers each
	# accepted line with how to run it (`tbr;x`).
	# prompt_toolkit writes an escape with the cell after it, when that cell
	# changes, and draws nothing on the header's row. Tern paints the input
	# row's frame into its first two cells at B, so the escape goes out
	# after prompt_toolkit wrote them (blank, but colored: it skips plain
	# blanks), before the third: it marks the row above (cleared first) and,
	# a cell on, where the input starts.
	line_prompt = "\n\x1b[38;5;8m  \001\x1b7\x1b[A\r\x1b[K\x1b]133;A;tern_header=1\x07\x1b8\x1b7\x1b[C\x1b]133;B\x07\x1b8\002 \x1b[39m"
	st = {"native": False, "ptk": None, "status": 0, "dur": 0, "ran": False, "prev_a": None,
		"user": {}, "line": None, "exec": None, "hist": None, "alias": None}
	uid = os.geteuid() if hasattr(os, "geteuid") else None

	def claim():
		# A theme's prompt (or the user's) gives way to the input row.
		for name, own in (("PROMPT", line_prompt), ("RIGHT_PROMPT", "")):
			if env.get(name, None) == own: continue
			st["user"][name] = (env.is_manually_set(name), env.get(name, ""))
			env[name] = own

	def report():
		cwd = str(env.get("PWD") or os.getcwd())
		report_cwd(); set_title(cwd)
		if cursor_on: emit("\x1b[5 q")
		ev = {k: str(env[k]) for k in env_keys if k in env}
		am = {k: (" ".join(v) if isinstance(v, (list, tuple)) else v)
			for k, v in XSH.aliases.items() if isinstance(v, (str, list, tuple))}
		msg = {"v": 2, "shell": "xonsh", "cwd": cwd, "status": st["status"], "pipestatus": [],
			"duration_ms": st["dur"] if st["ran"] else 0, "jobs": len(getattr(XSH, "all_jobs", {})), "env": ev}
		st["ran"] = False
		if uid is not None: msg["uid"] = uid
		if am != st["prev_a"]: msg["aliases"] = am; st["prev_a"] = dict(am)
		emit("\x1b_tbr;r;" + json.dumps(msg, separators=(",", ":")) + "\x1b\\")

	def read_keys(app, until, ms):
		"""Keys prompt_toolkit has read but not handled yet, then the
		terminal's, up to one in `until` (a frame's RS or its end), waiting
		at most `ms`. Returns (the KeyPresses taken from the queue, the text
		read from the terminal, the key found or None)."""
		queue = app.key_processor.input_queue
		taken = []
		while queue:
			k = queue.popleft()
			if k.data in until: return taken, "", k.data
			taken.append(k)
		fd = app.input.fileno()
		end = time.monotonic() + ms / 1000
		raw = b""
		found = None
		while True:
			left = end - time.monotonic()
			if left <= 0 or not select.select([fd], [], [], left)[0]: break
			b = os.read(fd, 1)
			if not b: break
			if b.decode("latin-1") in until:
				found = b.decode("latin-1"); break
			raw += b
		return taken, raw.decode("utf-8", "replace"), found

	def frame_text(taken, raw):
		return "".join(k.data for k in taken) + raw

	def answer(app, line):
		"""`_answer` with the terminal's echo off: prompt_toolkit can take a
		line from typeahead before it puts the terminal in raw mode, and the
		kernel would echo Tern's frame."""
		import termios
		fd = app.input.fileno()
		try:
			saved = termios.tcgetattr(fd)
		except (termios.error, OSError):
			return _answer(app, line)
		quiet = list(saved); quiet[3] &= ~(termios.ECHO | termios.ICANON)
		quiet[6] = list(saved[6]); quiet[6][termios.VMIN] = 1; quiet[6][termios.VTIME] = 0
		termios.tcsetattr(fd, termios.TCSANOW, quiet)
		try:
			return _answer(app, line)
		finally:
			termios.tcsetattr(fd, termios.TCSANOW, saved)

	def _answer(app, line):
		"""Asks Tern how to run `line`. Returns (kind, flags, line to run,
		the keys typed before the answer came)."""
		from prompt_toolkit.input.vt100_parser import Vt100Parser
		ahead = []
		req = "\x1b_tbr;x;" + json.dumps({"line": line}, separators=(",", ":")) + "\x1b\\"
		# The screen takes APC strings up to 256 KiB (the JSON is ASCII): a
		# longer request would never be answered, so that line runs as typed.
		if len(req) > 262000:
			return ("", "", "", ahead)
		emit(req)
		# Only a whole frame (up to its end of line) answering this very
		# line counts: one cut short, or forged by program output for another
		# line, is passed over.
		end = time.monotonic() + 5
		framed = False
		while True:
			if not framed:
				taken, raw, found = read_keys(app, {"\x1e"}, max(0, end - time.monotonic()) * 1000)
				ahead.extend(taken)
				Vt100Parser(ahead.append).feed_and_flush(raw)
				if not found:
					return ("", "", "", ahead)
			taken, raw, eol = read_keys(app, {"\r", "\n", "\x1e"}, max(0, end - time.monotonic()) * 1000)
			# Another frame starting cuts this one short.
			framed = eol == "\x1e"
			if framed:
				continue
			if not eol:
				return ("", "", "", ahead)
			f = frame_text(taken, raw).split("\t")
			if f[0] == "R" and len(f) == 4 and unesc(f[2]) == line:
				return ("R", f[1], unesc(f[3]), ahead)
			if f[0] == "L" and len(f) == 2 and unesc(f[1]) in ("", line):
				return ("L", "", unesc(f[1]), ahead)

	def first_word(cmd):
		for w in cmd.split():
			if "=" in w and w.split("=", 1)[0].lstrip("$").isidentifier(): continue
			return w.strip("'\"")
		return ""

	def install(buf, bindings):
		from prompt_toolkit.filters import Condition
		orig = buf.validate_and_handle

		# Enter (once the editor accepts: not a completion or an unfinished
		# block): what was typed goes to history and the title; Tern may run
		# it rewritten (agents as chats, lenses, ssh), or take a `?` question.
		# (Names unpacked here stay flat: xonsh runs a name it did not see
		# assigned, like `ex`, as a command.)
		def accept():
			line = buf.text
			if not st["native"] or not line.strip():
				return orig()
			app = prompt_app()
			got = answer(app, line)
			kind = got[0]; run_flags = got[1]; to_run = got[2]
			app.key_processor.input_queue.extend(got[3])
			if kind == "L":
				buf.text = to_run
				buf.cursor_position = len(to_run)
				return
			if kind == "R" and to_run != line:
				st["line"] = line; st["exec"] = to_run; st["hist"] = line
				if "a" in run_flags:
					word = first_word(to_run)
					if word in XSH.aliases:
						st["alias"] = (word, XSH.aliases[word])
						del XSH.aliases[word]
			return orig()
		buf.validate_and_handle = accept

		# Tern's frames reach the editor as keys after RS: leaving the native
		# prompt, or an answer that came after accept() stopped waiting.
		@bindings.add("c-^", filter=Condition(lambda: st["native"]))
		def _ksi_frame(event):
			taken, raw, end = read_keys(event.app, {"\r", "\n"}, 1000)
			if end and frame_text(taken, raw) == "E": leave(event.app)

	def leave(app):
		st["native"] = False
		emit("\x1b_tbr;q\x1b\\")
		for name, saved in st["user"].items():
			if saved[0]: env[name] = saved[1]
			elif env.is_manually_set(name): del env[name]
		st["user"] = {}
		raw_active[0] = True
		# The next prompt is the shell's own; what was typed goes along.
		text = app.current_buffer.text
		if text: env["XONSH_PROMPT_NEXT_CMD"] = text
		# Take the native rows (header, input) away with the editor: the
		# shell's own prompt draws in their place.
		app.erase_when_done = True
		app.exit(result="")

	@events.on_ptk_create
	def _ksi_ptk(prompter=None, bindings=None, **_):
		if st["ptk"] is None and prompter is not None and bindings is not None:
			st["ptk"] = prompter
			install(prompter.default_buffer, bindings)

	@events.on_transform_command
	def _ksi_transform(cmd="", **_):
		if st["exec"] is not None and cmd.rstrip("\n") == st["line"]:
			return st["exec"] + "\n"
		return cmd

	@events.on_precommand
	def _ksi_line_pre(cmd="", **_):
		if not st["native"]: return
		hist = st["hist"] if st["exec"] is not None else str(cmd).rstrip("\n")
		st["line"] = st["exec"] = None
		if cursor_on: emit("\x1b[2 q")
		# One character can occupy 12 URL bytes. Keep OSC below 256 KiB.
		if len(hist) > 20000:
			emit("\x1b]133;C\x07")
		else:
			set_title(hist)
			emit("\x1b]133;C;cmdline_url=" + urllib.parse.quote(hist, safe="") + "\x07")
		if st["hist"] is not None:
			# History keeps what was typed, not the command Tern rewrote it to.
			sh = XSH.shell.shell
			add = type(sh)._append_history
			def typed(tee_out=None, **info):
				del sh._append_history
				info["inp"] = hist + "\n"
				return add(sh, tee_out=tee_out, **info)
			sh._append_history = typed
			st["hist"] = None

	@events.on_postcommand
	def _ksi_line_post(rtn=0, ts=None, **_):
		if st["alias"] is not None:
			w, a = st["alias"]; st["alias"] = None
			XSH.aliases[w] = a
		if not st["native"]: return
		st["status"] = rtn if isinstance(rtn, int) else 0
		st["dur"] = max(0, int(((ts[1] or 0) - (ts[0] or 0)) * 1000)) if ts and len(ts) == 2 else 0
		st["ran"] = True
		emit(f"\x1b]133;D;{st['status']}\x07")

	# At the first prompt: the native prompt needs prompt_toolkit's editor,
	# and a terminal it can wait on for the answer (select() has none on
	# Windows).
	entered = [False]
	def decide():
		if entered[0]: return
		entered[0] = True
		if (bridge_on and os.name == "posix" and st["ptk"] is not None and sys.stdin.isatty() and sys.stdout.isatty() and not (
				os.environ.get("TMUX") or os.environ.get("STY") or os.environ.get("ZELLIJ"))):
			st["native"] = True
		else:
			raw_active[0] = True
			if starting: emit("\x1b_tbr;q\x1b\\")

	@events.on_pre_prompt
	def _ksi_prompt(**_):
		decide()
		if st["native"]: report()
		elif raw_active[0]: emit_raw_prompt()

_ksi_setup()
del _ksi_setup
