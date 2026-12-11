# Tern's xonsh shell integration: 3-opcode bridge (`tbr;`) + minimal OSC 133/7 fallback.
def _ksi_setup():
	import glob, json, os, shutil, socket, sys, time, urllib.parse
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

	def emit(text):
		try:
			with open("/dev/tty", "w", encoding="utf-8") as tty:
				tty.write(text)
		except OSError:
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

	def run_bridge():
		try: import termios
		except ImportError: termios = None
		st, dur, prev_a = 0, 0, None
		uid = os.geteuid() if hasattr(os, "geteuid") else None
		while True:
			cwd = str(env.get("PWD") or os.getcwd())
			report_cwd(); set_title(cwd)
			if cursor_on: emit("\x1b[5 q")
			if marks: emit("\x1b]133;A\x07")
			ev = {k: str(env[k]) for k in env_keys if k in env}
			am = {k: (" ".join(v) if isinstance(v, (list, tuple)) else v)
				for k, v in XSH.aliases.items() if isinstance(v, (str, list, tuple))}
			msg = {"v": 1, "shell": "xonsh", "cwd": cwd, "status": st, "duration_ms": dur,
				"jobs": len(getattr(XSH, "all_jobs", {})), "env": ev}
			if uid is not None: msg["uid"] = uid
			if am != prev_a: msg["aliases"] = am; prev_a = dict(am)
			emit("\x1b_tbr;r;" + json.dumps(msg, separators=(",", ":")) + "\x1b\\")
			while True:
				old = None
				try:
					if termios is not None:
						fd = sys.stdin.fileno(); old = termios.tcgetattr(fd)
						nt = list(old); nt[3] &= ~termios.ECHO
						termios.tcsetattr(fd, termios.TCSANOW, nt)
					line = sys.stdin.readline()
				except KeyboardInterrupt:
					continue
				finally:
					if termios is not None and old is not None:
						try: termios.tcsetattr(sys.stdin.fileno(), termios.TCSANOW, old)
						except OSError: pass
				if line == "": sys.exit(st)
				line = line.rstrip("\r\n")
				if line == "\x1eE":
					raw_active[0] = True; emit_raw_prompt(); return
				if line.startswith("\x1eC\t"):
					_, cid, cur, raw_l = line.split("\t", 3)
					cl = unesc(raw_l)[:int(cur)]; w = cl.rsplit(" ", 1)[-1]
					cands = [p for p in glob.glob(os.path.expanduser(w) + "*")[:201]]
					items = [{"w": p, "k": "dir", "s": "/"} if os.path.isdir(p) else {"w": p, "k": "file"} for p in cands[:200]]
					emit("\x1b_tbr;c;" + json.dumps({"id": int(cid), "items": items, "more": len(cands) > 200}, separators=(",", ":")) + "\x1b\\")
					continue
				if line.startswith("\x1eR\t"):
					_, fl, h, ex = line.split("\t", 3)
					hist, cmd = unesc(h), unesc(ex)
				else:
					fl, hist, cmd = "", line, line
				break
			if cursor_on: emit("\x1b[2 q")
			set_title(hist)
			if marks: emit("\x1b]133;C;cmdline_url=" + urllib.parse.quote(hist, safe="") + "\x07")
			t0 = time.monotonic()
			XSH.shell.shell.default(cmd)
			dur = max(0, int((time.monotonic() - t0) * 1000))
			st = int(getattr(XSH.history, "last_cmd_rtn", 0) or 0)
			if marks: emit(f"\x1b]133;D;{st}\x07")

	entered = [False]
	@events.on_pre_prompt
	def _ksi_prompt(**_):
		if not entered[0]:
			entered[0] = True
			can_bridge = bridge_on and sys.stdin.isatty() and sys.stdout.isatty() and not (
				os.environ.get("TMUX") or os.environ.get("STY") or os.environ.get("ZELLIJ"))
			if can_bridge:
				run_bridge(); return
			raw_active[0] = True
		if raw_active[0]: emit_raw_prompt()

_ksi_setup()
del _ksi_setup
