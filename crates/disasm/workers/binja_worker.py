"""Tern Binary Ninja worker: drives one headless BinaryView over NDJSON v2 socket protocol.

Launched as `binja_worker.py --socket PATH` (Unix socket) or `binja_worker.py --port-file PATH`
(loopback TCP; the bound port is written to PATH). The supervisor connects, sends
`{"token": $OMP_DISASM_WORKER_TOKEN}` as its first line, then speaks:

Request:   {"id": int, "method": str, "params": dict}
Response:  {"id", "ok": true, "result", "dirty"} | {"id", "ok": false, "error": {"type", "message"}}
Interrupt: SIGINT, or `{"interrupt": id}` where the supervisor cannot signal one process

A dropped connection does not close the database: the supervisor reconnects after a restart, and a
new authenticated connection replaces the previous one. With no connection for `ORPHAN_S`, or on
SIGTERM, the worker saves, closes and exits at the next request boundary.

The listener is bound and the signal handlers are installed before `binaryninja` is imported, so
the supervisor can connect while the import runs. Requests run one at a time on the main thread.
Native calls cannot be interrupted, so every analysis wait goes through `wait_analysis()` instead
of `update_analysis_and_wait()`, and `abort_analysis()` is never called.
"""

import _thread
import ast
import bisect
import collections
import hashlib
import io
import json
import os
import re
import signal
import socket
import struct
import sys
import threading
import time
import traceback


# ---------------------------------------------------------------------------
# Socket protocol
# ---------------------------------------------------------------------------


def _listen(args):
    """Bind the protocol listener named by the command line."""
    if len(args) == 2 and args[0] == "--socket":
        try:
            os.unlink(args[1])
        except FileNotFoundError:
            pass
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.bind(args[1])
        sock.listen(4)
        return sock
    if len(args) == 2 and args[0] == "--port-file":
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.bind(("127.0.0.1", 0))
        sock.listen(4)
        tmp = args[1] + ".tmp"
        with open(tmp, "w") as f:
            f.write(str(sock.getsockname()[1]))
        os.replace(tmp, args[1])
        return sock
    raise SystemExit("usage: binja_worker.py --socket PATH | --port-file PATH")


def _error(e):
    message = "interrupted" if isinstance(e, KeyboardInterrupt) else str(e) or type(e).__name__
    return {"type": type(e).__name__, "message": message}


def _encode(frame):
    # A lone surrogate (bytes decoded from a binary) cannot be UTF-8; as `\udcXX` it is still valid JSON.
    return (json.dumps(frame, ensure_ascii=False, default=str) + "\n").encode("utf-8", "backslashreplace")


class _Request:
    """One request frame as the reader thread received it."""

    __slots__ = ("id", "method", "params", "problem")

    def __init__(self, frame):
        self.id = None
        self.method = None
        self.params = {}
        self.problem = None
        if isinstance(frame, dict):
            self.id = frame.get("id")
            self.method = frame.get("method")
            params = frame.get("params")
            if isinstance(params, dict):
                self.params = params
        else:
            self.problem = frame if isinstance(frame, Exception) else ValueError("request must be a JSON object")


_IDLE = "idle"
_STARTING = "starting"
_RUNNING = "running"
_HELD = "held"
_INTERRUPTED = "interrupted"
_FINISHING = "finishing"

_ORPHAN_S = 600.0


class _Transport:
    ORPHAN_S = _ORPHAN_S

    def __init__(self, args):
        self._token = os.environ.pop("OMP_DISASM_WORKER_TOKEN", "")
        self._listener = _listen(args)
        self._terminate = False
        self._requests = collections.deque()
        self._arrived = threading.Event()
        self._stage = _IDLE
        self._early = False
        self._held = False
        self._running_lock = threading.Lock()
        self._running_id = None
        self._interrupt_scheduled = False
        self._cancelled_id = None
        self._conn_lock = threading.Lock()
        self._conn = None
        self._disconnected_at = time.monotonic()
        self._methods = {}
        self._close = None
        self._dirty = None
        signal.signal(signal.SIGINT, self._on_sigint)
        signal.signal(signal.SIGTERM, self._on_sigterm)

    def _on_sigterm(self, signum, frame):
        self._terminate = True

    def _on_sigint(self, signum, frame):
        stage = self._stage
        if stage == _RUNNING:
            self._stage = _INTERRUPTED
            raise KeyboardInterrupt
        if stage == _HELD:
            self._held = True
        elif stage == _STARTING or (stage == _IDLE and self._requests):
            self._early = True

    def hold(self):
        if self._stage == _RUNNING:
            self._held = False
            self._stage = _HELD

    def release(self):
        if self._stage != _HELD:
            return
        self._stage = _RUNNING
        if self._held:
            self._stage = _INTERRUPTED
            raise KeyboardInterrupt

    def finish(self):
        self._stage = _FINISHING

    def serve(self, methods, close, dirty):
        self._methods = methods
        self._close = close
        self._dirty = dirty
        threading.Thread(target=self._accept_connections, name="omp-disasm-accept", daemon=True).start()
        while not self._terminate:
            if self._requests:
                self._answer()
                continue
            self._arrived.clear()
            if self._requests or self._arrived.wait(1.0):
                continue
            with self._conn_lock:
                orphaned = self._conn is None and time.monotonic() - self._disconnected_at > self.ORPHAN_S
            if orphaned:
                break
        ok, _ = self._run_close(True)
        sys.exit(0 if ok else 1)

    def _accept_connections(self):
        while True:
            try:
                conn, _ = self._listener.accept()
            except OSError:
                traceback.print_exc()
                return
            threading.Thread(target=self._read_requests, args=(conn,), name="omp-disasm-conn", daemon=True).start()

    def _read_requests(self, conn):
        authenticated = False
        try:
            for line in conn.makefile("r", encoding="utf-8", newline="\n"):
                try:
                    frame = json.loads(line)
                except ValueError as e:
                    frame = e
                if not authenticated:
                    if not isinstance(frame, dict) or frame.get("token") != self._token:
                        break
                    authenticated = True
                    with self._conn_lock:
                        previous, self._conn = self._conn, conn
                    if previous is not None:
                        try:
                            previous.shutdown(socket.SHUT_RDWR)
                        except OSError:
                            pass
                    continue
                if isinstance(frame, dict) and "interrupt" in frame:
                    self._interrupt(frame["interrupt"])
                    continue
                if line.strip():
                    self._requests.append(_Request(frame))
                    self._arrived.set()
        except (OSError, ValueError):
            pass
        with self._conn_lock:
            if self._conn is conn:
                self._conn = None
                self._disconnected_at = time.monotonic()
        conn.close()

    def _interrupt(self, req_id):
        with self._running_lock:
            if self._running_id is None or self._running_id != req_id:
                self._cancelled_id = req_id
                return
            if self._interrupt_scheduled:
                return
            self._interrupt_scheduled = True
            _thread.interrupt_main()

    def _send(self, frame):
        data = _encode(frame)
        with self._conn_lock:
            conn = self._conn
        if conn is None:
            return
        try:
            conn.sendall(data)
        except OSError:
            traceback.print_exc()

    def _answer(self):
        self._stage = _STARTING
        request = self._requests.popleft()
        with self._running_lock:
            self._running_id = request.id
            self._interrupt_scheduled = False
            if request.id is not None and self._cancelled_id == request.id:
                self._early = True
        closing = request.problem is None and request.method == "close"
        if request.problem is not None:
            ok, value = False, request.problem
        elif closing:
            save = bool(request.params.get("save"))
            ok, value = self._run_close(save)
            if ok:
                value = {"closed": True, "saved": save}
        else:
            ok, value = self._run(request)
        self._stage = _FINISHING
        with self._running_lock:
            self._running_id = None
        if ok:
            frame = {"id": request.id, "ok": True, "result": value}
            try:
                frame["dirty"] = False if closing else bool(self._dirty())
                self._send(frame)
            except Exception as e:
                traceback.print_exc()
                ok, value = False, e
        if not ok:
            self._send({"id": request.id, "ok": False, "error": _error(value)})
        if closing:
            sys.exit(0 if ok else 1)
        self._early = False
        self._stage = _IDLE

    def _run(self, request):
        handler = self._methods.get(request.method)
        if handler is None:
            return False, ValueError(f"unknown method: {request.method}")
        try:
            self._stage = _RUNNING
            if self._early:
                self._stage = _INTERRUPTED
                raise KeyboardInterrupt
            try:
                outcome = True, handler(request.params)
            except Exception as e:
                outcome = False, e
            self._stage = _FINISHING
        except KeyboardInterrupt as e:
            outcome = False, e
        return outcome

    def _run_close(self, save):
        try:
            self._close(save)
        except Exception as e:
            traceback.print_exc()
            return False, e
        return True, None


transport = _Transport(sys.argv[1:])

# The listener is bound; the supervisor can connect while this import runs.
import binaryninja  # noqa: E402
from binaryninja import (  # noqa: E402
    BranchType,
    Endianness,
    IntegerDisplayType,
    SectionSemantics,
    StringType,
    StructureVariant,
    Symbol,
    SymbolBinding,
    SymbolType,
    Type,
    TypeClass,
    VariableSourceType,
)

BV = None
NS = {}

_EXEC_FILE = "<binja-exec>"
_DATABASE_PATH = None
_INPUT_PATH = None
_INPUT_DIGESTS = None
_EXEC_SINCE_SAVE = False
# Original byte values captured before in-session patches (ea -> orig_byte).
_SESSION_PATCHES = {}
# Cached original file contents from database root snapshot (bytes or False when unavailable).
_ROOT_SNAPSHOT_CACHE = None
# Cached head-indexed linear view table; cleared on open and after mutations.
_LINEAR_INDEX = None


# ---------------------------------------------------------------------------
# Shared helpers (used by RPC handlers and preloaded into the exec namespace)
# ---------------------------------------------------------------------------


def _bv():
    if BV is None:
        raise RuntimeError("no Binary Ninja database open")
    return BV


def _invalidate_linear():
    global _LINEAR_INDEX
    _LINEAR_INDEX = None


def _text(lines):
    return "\n".join(str(line).expandtabs(4) for line in lines)


def _hex(ea):
    return f"0x{ea:x}"


def _regex(pattern):
    if not pattern:
        return None
    try:
        return re.compile(pattern, re.IGNORECASE)
    except re.error:
        return re.compile(re.escape(pattern), re.IGNORECASE)


def _wait_analysis(bv):
    done = threading.Event()
    binaryninja.AnalysisCompletionEvent(bv, done.set)
    bv.update_analysis()
    while not done.wait(0.05):
        pass


def wait_analysis():
    """Wait until analysis is complete (after bv.reanalyze() or edits); interruptible."""
    _wait_analysis(_bv())


def _symbol_address(bv, name):
    symbols = bv.get_symbols_by_name(name)
    owners = [(symbol, f) for symbol in symbols if (f := bv.get_function_at(symbol.address)) is not None]
    if owners:
        best = [f for symbol, f in owners if symbol.type == owners[0][0].type]
        return next((f for f in best if f.name == name), best[0]).start
    if symbols:
        return symbols[0].address
    for f in bv.get_functions_by_name(name):
        return f.start
    return None


def resolve(t):
    """Resolve a symbol name, '0x' address string or int address to an int address."""
    bv = _bv()
    if isinstance(t, bool):
        raise TypeError(f"invalid target: {t!r}")
    if isinstance(t, int):
        ea = t
    elif isinstance(t, str):
        s = t.strip()
        if s[:2].lower() == "0x":
            try:
                ea = int(s, 16)
            except ValueError:
                raise LookupError(f"unknown symbol or address: {s}") from None
        elif s.isdigit():
            ea = int(s, 10)
        else:
            for name in (s, "_" + s):
                ea = _symbol_address(bv, name)
                if ea is not None:
                    return ea
            raise LookupError(f"unknown symbol or address: {s}")
    else:
        raise TypeError(f"invalid target: {t!r}")
    if not bv.is_valid_offset(ea):
        raise LookupError(f"unknown symbol or address: {_hex(ea)}")
    return ea


def _function_containing(ea):
    bv = _bv()
    f = bv.get_function_at(ea)
    if f is not None:
        return f
    for f in bv.get_functions_containing(ea):
        return f
    return None


def func(t):
    """The binaryninja Function containing the target."""
    ea = resolve(t)
    f = _function_containing(ea)
    if f is None:
        raise LookupError(f"no function at 0x{ea:x}")
    return f


def _name_at(ea):
    bv = _bv()
    symbol = bv.get_symbol_at(ea)
    if symbol is not None:
        return symbol.name
    f = bv.get_function_at(ea)
    return f.name if f is not None else None


def _demangled_at(bv, ea, raw_name=None):
    symbol = bv.get_symbol_at(ea)
    if symbol is not None:
        full = getattr(symbol, "full_name", None)
        raw = getattr(symbol, "raw_name", None) or symbol.name
        if full and full != raw:
            return full
    name = raw_name or _name_at(ea)
    if not name or bv.arch is None:
        return None
    try:
        demangle_mod = getattr(binaryninja, "demangle", None)
        if demangle_mod is not None and hasattr(demangle_mod, "demangle_generic"):
            _, demangled = demangle_mod.demangle_generic(bv.arch, name, bv)
            if isinstance(demangled, list):
                text = "::".join(str(part) for part in demangled)
            elif demangled:
                text = str(demangled)
            else:
                text = ""
            if text and text != name:
                return text
    except Exception:
        pass
    return None


def name_of(ea):
    """Name at int address, or its hex address when unnamed."""
    return _name_at(ea) or _hex(ea)


def _func_name(ea):
    f = _function_containing(ea)
    return f.name if f is not None else None


def _func_end(f):
    return max((r.end for r in f.address_ranges), default=f.highest_address + 1)


def _blocks(f):
    return sorted(f.basic_blocks, key=lambda block: block.start)


def _asm_lines(f):
    return [
        f"0x{line.address:x}  {str(line).rstrip()}"
        for block in _blocks(f)
        for line in block.get_disassembly_text()
    ]


def asm(t):
    """Disassembly of the function containing the target."""
    return _text(_asm_lines(func(t)))


def _prototype(f):
    """The function's C prototype with its name, as pseudocode shows it."""
    return f"{f.type.get_string_before_name()} {f.name}{f.type.get_string_after_name()}"


def pseudocode(t):
    """Pseudo C of the function containing the target; falls back to disassembly."""
    f = func(t)
    header = f"// {f.name} @ 0x{f.start:x}-0x{_func_end(f):x}"
    try:
        hlil = f.hlil
        pseudo_c = f.pseudo_c
        if hlil is None or pseudo_c is None:
            why = f": Binary Ninja skipped analysis ({f.analysis_skip_reason.name})" if f.analysis_skipped else ""
            return _text([header, f"// decompilation unavailable{why}; showing disassembly", *_asm_lines(f)])
        prototype = _prototype(f)
        body = [str(line).rstrip() for line in pseudo_c.get_linear_lines(hlil.root)]
    except Exception as e:
        return _text([header, f"// decompilation failed: {e}; showing disassembly", *_asm_lines(f)])
    return _text([header, prototype, *body])


_JUMP_BRANCHES = (
    BranchType.UnconditionalBranch,
    BranchType.UnresolvedBranch,
    BranchType.IndirectBranch,
    BranchType.TrueBranch,
    BranchType.FalseBranch,
)


def _is_call(f, ea, arch=None):
    if f is None or not f.is_call_instruction(ea, arch):
        return False
    arch = arch or f.arch
    if arch is None:
        return True
    info = arch.get_instruction_info(_bv().read(ea, arch.max_instr_length), ea)
    return info is None or all(branch.type not in _JUMP_BRANCHES for branch in info.branches)


_EXPORTED = (SymbolBinding.GlobalBinding, SymbolBinding.WeakBinding)


def _plumbing(bv, f):
    entries, slots, inner = set(), set(), set()
    for own in bv.get_symbols(f.start, 1):
        if own.type == SymbolType.ImportedFunctionSymbol:
            if own.name != f.name:
                continue
            inner.add(f.start)
        elif own.type != SymbolType.FunctionSymbol or own.binding not in _EXPORTED:
            continue
        for other in bv.get_symbols_by_name(own.name, own.namespace):
            if other.type == SymbolType.ImportAddressSymbol:
                slots.add(other.address)
            elif other.type == SymbolType.ImportedFunctionSymbol and other.address != f.start:
                entry = bv.get_function_at(other.address)
                if entry is not None and entry.name == own.name:
                    entries.add(other.address)
    return entries, slots, inner | entries


def _code_refs(bv, ea):
    refs = list(bv.get_code_refs(ea))
    f = bv.get_function_at(ea)
    if f is not None:
        entries, slots, inner = _plumbing(bv, f)
        for entry in entries:
            refs += bv.get_code_refs(entry)
        for slot in slots:
            refs += (ref for ref in bv.get_code_refs(slot) if ref.function is None or ref.function.start not in inner)
    return sorted(refs, key=lambda ref: ref.address)


def _xref_count(bv, ea):
    return len(_code_refs(bv, ea)) + len(list(bv.get_data_refs(ea)))


def xrefs_to(t):
    """Cross-references to the target: [{'from', 'type', 'func'}], type CALL, CODE or DATA."""
    bv = _bv()
    ea = resolve(t)
    out = []
    for ref in _code_refs(bv, ea):
        f = ref.function
        call = f is not None and _is_call(f, ref.address, ref.arch)
        out.append({"from": ref.address, "type": "CALL" if call else "CODE", "func": f.name if f is not None else None})
    for source in bv.get_data_refs(ea):
        out.append({"from": source, "type": "DATA", "func": _func_name(source)})
    return sorted(out, key=lambda ref: ref["from"])


def _instructions(f):
    for block in _blocks(f):
        ea = block.start
        for _, length in block:
            yield ea, block.arch
            ea += length


def xrefs_from(t):
    """Cross-references from the target (whole body for a function start): [{'to', 'type', 'func'}]."""
    bv = _bv()
    ea = resolve(t)
    f = bv.get_function_at(ea)
    if f is not None:
        sources = [(source, f, arch) for source, arch in _instructions(f)]
    else:
        owner = _function_containing(ea)
        blocks = _blocks(owner) if owner is not None else ()
        sources = [(ea, owner, next((block.arch for block in blocks if block.start <= ea < block.end), None))]
    out = []
    for source, owner, arch in sources:
        if owner is not None:
            targets = bv.get_code_refs_from(source, owner, arch)
            kind = "CALL" if targets and _is_call(owner, source, arch) else "CODE"
            for target in targets:
                out.append({"to": target, "type": kind, "func": _func_name(target)})
        for target in bv.get_data_refs_from(source):
            out.append({"to": target, "type": "DATA", "func": _func_name(target)})
    return out


def _unique(names):
    return list(dict.fromkeys(name for name in names if name))


def callers(t):
    """Unique names of functions with code references to the target."""
    return _unique(ref.function.name for ref in _code_refs(_bv(), resolve(t)) if ref.function is not None)


def _callee_address(bv, ea):
    if ea & 1 and bv.get_function_at(ea) is None:
        target = bv.get_function_at(ea - 1)
        if target is not None and target.arch.name.startswith("thumb"):
            return ea - 1
    return ea


def callees(t):
    """Unique names of functions and imports called from the function body."""
    bv = _bv()
    return _unique(
        name_of(_callee_address(bv, ea)) for ea in func(t).callee_addresses if bv.is_valid_offset(ea)
    )


def _funcs():
    return sorted(_bv().functions, key=lambda f: f.start)


def functions(pattern=None):
    """[(ea, name)] of all functions, optionally filtered by case-insensitive regex."""
    rx = _regex(pattern)
    return [(f.start, f.name) for f in _funcs() if rx is None or rx.search(f.name)]


def _strings():
    bv = _bv()
    return [item for item in bv.strings if not bv.get_basic_blocks_at(item.start)]


def strings(pattern=None):
    """[(ea, text)] of all strings outside code, optionally filtered by case-insensitive regex."""
    rx = _regex(pattern)
    out = []
    for item in _strings():
        value = item.value
        if rx is None or rx.search(value):
            out.append((item.start, value))
    return out


_IMPORT_TYPES = (
    SymbolType.ImportAddressSymbol,
    SymbolType.ImportedFunctionSymbol,
    SymbolType.ImportedDataSymbol,
    SymbolType.ExternalSymbol,
)
_BUILTIN_NAMESPACES = ("BNINTERNALNAMESPACE", "BNEXTERNALNAMESPACE")


def imports(pattern=None):
    """[(ea, module, name)] of all imports, regex-filtered on 'module!name'."""
    bv = _bv()
    rx = _regex(pattern)
    versioned = bv.view_type == "ELF"

    def bare(name):
        return name.split("@", 1)[0] if versioned else name

    external = {bare(symbol.name) for symbol in bv.get_symbols_of_type(SymbolType.ExternalSymbol)}
    found = {}
    named = set()
    for kind in _IMPORT_TYPES:
        for symbol in bv.get_symbols_of_type(kind):
            name = bare(symbol.name)
            if name not in external:
                continue
            module = str(symbol.namespace or "")
            if module in _BUILTIN_NAMESPACES:
                module = ""
            if not module and kind == SymbolType.ExternalSymbol and name in named:
                continue
            found.setdefault((module, name), symbol.address)
        named.update(name for _, name in found)
    out = [(ea, module, name) for (module, name), ea in found.items() if rx is None or rx.search(f"{module}!{name}")]
    return sorted(out)


def _exports():
    bv = _bv()
    out = []
    for kind in (SymbolType.FunctionSymbol, SymbolType.DataSymbol):
        for symbol in bv.get_symbols_of_type(kind):
            if symbol.binding in _EXPORTED:
                out.append((symbol.address, symbol.name))
    entry = bv.entry_point
    if bv.get_function_at(entry) is not None and all(ea != entry for ea, _ in out):
        out.append((entry, name_of(entry)))
    return sorted(out)


def read_bytes(t, size):
    """Raw bytes at the target."""
    return _bv().read(resolve(t), int(size))


def hexdump(t, size=64):
    """Classic 16-bytes-per-line hex dump at the target."""
    ea = resolve(t)
    data = read_bytes(ea, size)
    lines = []
    for off in range(0, len(data), 16):
        chunk = data[off : off + 16]
        hexpart = " ".join(f"{b:02x}" for b in chunk)
        ascii_part = "".join(chr(b) if 32 <= b < 127 else "." for b in chunk)
        lines.append(f"0x{ea + off:x}  {hexpart:<47}  |{ascii_part}|")
    return _text(lines)


def rename(t, name):
    """Rename the target; returns {'ea', 'old', 'new'}."""
    bv = _bv()
    ea = resolve(t)
    old = _name_at(ea) or ""
    f = bv.get_function_at(ea)
    if f is not None:
        f.name = name
    elif name:
        bv.define_user_symbol(Symbol(SymbolType.DataSymbol, ea, name))
    else:
        sym = bv.get_symbol_at(ea)
        if sym is not None:
            bv.undefine_user_symbol(sym)
    _invalidate_linear()
    return {"ea": _hex(ea), "old": old, "new": name_of(ea)}


def comment(t, text, repeatable=False):
    """Set a comment at the target."""
    bv = _bv()
    ea = resolve(t)
    owner = _function_containing(ea)
    if owner is not None:
        owner.set_comment_at(ea, text)
        if owner.start == ea:
            owner.comment = text
    else:
        bv.set_comment_at(ea, text)
    return {"ea": _hex(ea)}


def set_type(t, decl):
    """Apply a C function prototype at a function start, or a data type elsewhere."""
    bv = _bv()
    ea = resolve(t)
    try:
        ty, _ = bv.parse_type_string(decl.strip().rstrip(";"))
    except SyntaxError as e:
        raise ValueError(f"cannot parse declaration: {decl}: {e}") from None
    f = bv.get_function_at(ea)
    if f is not None:
        if ty.type_class != TypeClass.FunctionTypeClass:
            raise ValueError(f"0x{ea:x} is a function start: expected a function prototype, got {ty}")
        f.type = ty
        _wait_analysis(bv)
        _invalidate_linear()
        return {"ea": _hex(ea), "type": _prototype(f)}
    if bv.define_user_data_var(ea, ty) is None:
        raise ValueError(f"cannot apply type at 0x{ea:x}")
    _wait_analysis(bv)
    _invalidate_linear()
    return {"ea": _hex(ea), "type": str(ty)}


def make_function(t):
    """Create a function at the target; returns {'ea', 'name'}."""
    bv = _bv()
    ea = resolve(t)
    if bv.create_user_function(ea) is None:
        raise ValueError(f"cannot create function at 0x{ea:x}")
    _wait_analysis(bv)
    _invalidate_linear()
    f = bv.get_function_at(ea)
    if f is None:
        raise ValueError(f"cannot create function at 0x{ea:x}")
    return {"ea": _hex(ea), "name": f.name}


def help_binja():
    """One line per preloaded helper."""
    return "\n".join(
        [
            "bv: binaryninja BinaryView of the open database; binaryninja: the API module",
            "a failing exec undoes its own undo-recorded edits; never call bv.abort_analysis()",
            *(f"{h.__name__}{_signature(h)}: {h.__doc__}" for h in _HELPERS),
        ]
    )


def _signature(fn):
    code = fn.__code__
    names = code.co_varnames[: code.co_argcount]
    defaults = fn.__defaults__ or ()
    first_default = len(names) - len(defaults)
    parts = [n if i < first_default else f"{n}={defaults[i - first_default]!r}" for i, n in enumerate(names)]
    return f"({', '.join(parts)})"


_HELPERS = (
    resolve,
    func,
    pseudocode,
    asm,
    xrefs_to,
    xrefs_from,
    callers,
    callees,
    functions,
    strings,
    imports,
    name_of,
    hexdump,
    read_bytes,
    rename,
    comment,
    set_type,
    make_function,
    wait_analysis,
    help_binja,
)


# ---------------------------------------------------------------------------
# Metadata, segments, digests, and token conversion
# ---------------------------------------------------------------------------


def _module():
    bv = _bv()
    return os.path.basename(bv.file.original_filename or bv.file.filename)


def _arch():
    arch = _bv().arch
    return arch.name if arch is not None else "unknown"


def _normalize_arch(name):
    low = (name or "").lower()
    if low in ("aarch64", "arm64"):
        return "arm64"
    if low == "arm64e":
        return "arm64e"
    if low in ("x86_64", "amd64"):
        return "x86_64"
    if low in ("x86", "i386", "i686"):
        return "x86"
    if low.startswith("armv7") or low.startswith("thumb"):
        return "arm"
    return name or "unknown"


def _digests(data_or_path):
    md5 = hashlib.md5()
    sha256 = hashlib.sha256()
    if isinstance(data_or_path, bytes):
        md5.update(data_or_path)
        sha256.update(data_or_path)
    else:
        with open(data_or_path, "rb") as f:
            for chunk in iter(lambda: f.read(1 << 20), b""):
                md5.update(chunk)
                sha256.update(chunk)
    return md5.hexdigest(), sha256.hexdigest()


def _original_contents(bv):
    global _ROOT_SNAPSHOT_CACHE
    if _ROOT_SNAPSHOT_CACHE is not None:
        return None if _ROOT_SNAPSHOT_CACHE is False else _ROOT_SNAPSHOT_CACHE
    database = bv.file.database
    snapshot = database.current_snapshot if database is not None else None
    while snapshot is not None and snapshot.first_parent is not None:
        snapshot = snapshot.first_parent
    if snapshot is None or not snapshot.has_contents:
        _ROOT_SNAPSHOT_CACHE = False
        return None
    data = bytes(snapshot.file_contents)
    _ROOT_SNAPSHOT_CACHE = data
    return data


def _sha256():
    global _INPUT_DIGESTS
    if _INPUT_DIGESTS is None:
        if _INPUT_PATH is not None and os.path.isfile(_INPUT_PATH):
            _INPUT_DIGESTS = _digests(_INPUT_PATH)
        else:
            original = _original_contents(_bv())
            if original is not None:
                _INPUT_DIGESTS = _digests(original)
    if _INPUT_DIGESTS is not None:
        return _INPUT_DIGESTS[1]
    bv = _bv()
    raw = bv.file.raw or bv
    _, sha256 = _digests(raw.read(0, raw.length))
    return sha256


_SECTION_CLASSES = {
    SectionSemantics.ReadOnlyCodeSectionSemantics: "CODE",
    SectionSemantics.ReadOnlyDataSectionSemantics: "CONST",
    SectionSemantics.ReadWriteDataSectionSemantics: "DATA",
    SectionSemantics.ExternalSectionSemantics: "EXTERN",
}


def _perm(segment):
    if segment is None:
        return "---"
    return "".join(
        c if enabled else "-"
        for c, enabled in (("r", segment.readable), ("w", segment.writable), ("x", segment.executable))
    )


def _file_offset_at(bv, ea):
    try:
        off = bv.get_data_offset_for_address(ea)
        if off is not None and off >= 0:
            return int(off)
    except Exception:
        pass
    seg = bv.get_segment_at(ea)
    if seg is not None and seg.data_length > 0:
        rel = ea - seg.start
        if rel < seg.data_length:
            return int(seg.data_offset + rel)
    return None


def _segments_list():
    """List of SegmentInfo dicts sorted by start_ea."""
    bv = _bv()
    bitness = bv.address_size * 8 if bv.address_size else 64
    sections = sorted(bv.sections.values(), key=lambda s: (s.start, s.name))
    out = []
    if sections:
        for s in sections:
            if s.end <= s.start:
                continue
            seg = bv.get_segment_at(s.start)
            sclass = _SECTION_CLASSES.get(s.semantics, "")
            if not sclass and seg is not None:
                if seg.data_length == 0 and seg.length > 0:
                    sclass = "BSS"
                else:
                    sclass = "CODE" if seg.executable else "DATA"
            out.append(
                {
                    "name": s.name,
                    "start_ea": int(s.start),
                    "end_ea": int(s.end),
                    "file_offset": _file_offset_at(bv, s.start),
                    "perm": _perm(seg),
                    "class": sclass,
                    "bitness": bitness,
                }
            )
    if not out:
        for i, s in enumerate(sorted(bv.segments, key=lambda seg: seg.start)):
            if s.end <= s.start:
                continue
            if s.data_length == 0 and s.length > 0:
                sclass = "BSS"
            else:
                sclass = "CODE" if s.executable else "DATA"
            out.append(
                {
                    "name": f"seg{i}",
                    "start_ea": int(s.start),
                    "end_ea": int(s.end),
                    "file_offset": int(s.data_offset) if s.data_length > 0 else None,
                    "perm": _perm(s),
                    "class": sclass,
                    "bitness": bitness,
                }
            )
    return out


def _seg_name_at(bv, ea):
    secs = bv.get_sections_at(ea)
    if secs:
        return secs[0].name
    seg = bv.get_segment_at(ea)
    if seg is not None:
        for i, s in enumerate(sorted(bv.segments, key=lambda item: item.start)):
            if s.start == seg.start and s.end == seg.end:
                return f"seg{i}"
    return ""


def _string_encoding(stype):
    name = getattr(stype, "name", "")
    if stype == StringType.AsciiString or name == "AsciiString":
        return "ascii"
    if stype == StringType.Utf8String or name == "Utf8String":
        return "utf8"
    if stype == StringType.Utf16String or name == "Utf16String":
        return "utf16be" if _bv().endianness == Endianness.BigEndian else "utf16le"
    if name == "Utf32String":
        return "utf32be" if _bv().endianness == Endianness.BigEndian else "utf32le"
    return "ascii"


_BRANCH_MNEMONICS = frozenset(
    {
        "jmp", "je", "jne", "jz", "jnz", "ja", "jae", "jb", "jbe", "jg", "jge", "jl", "jle",
        "jo", "jno", "js", "jns", "jp", "jnp", "jpe", "jpo", "jc", "jnc", "jcxz", "jecxz", "jrcxz",
        "call", "ret", "retn", "retf", "iret", "iretd", "iretq", "syscall", "sysret", "int", "ud2",
        "b", "bl", "blr", "br", "bx", "blx", "cbz", "cbnz", "tbz", "tbnz",
        "b.eq", "b.ne", "b.cs", "b.hs", "b.cc", "b.lo", "b.mi", "b.pl", "b.vs", "b.vc",
        "b.hi", "b.ls", "b.ge", "b.lt", "b.gt", "b.le", "b.al",
        "beq", "bne", "blt", "bge", "bltu", "bgeu", "jal", "jalr", "jr", "j", "ecall", "ebreak",
    }
)


_C_KEYWORDS = frozenset(
    {
        "auto", "break", "case", "const", "continue", "default", "do", "else", "enum", "extern",
        "for", "goto", "if", "inline", "register", "restrict", "return", "sizeof", "static",
        "struct", "switch", "typedef", "union", "volatile", "while", "true", "false", "NULL", "nullptr",
    }
)
_C_TYPE_WORDS = frozenset(
    {
        "void", "bool", "_Bool", "char", "short", "int", "long", "signed", "unsigned", "float", "double",
        "int8_t", "uint8_t", "int16_t", "uint16_t", "int32_t", "uint32_t", "int64_t", "uint64_t",
        "size_t", "ssize_t", "ptrdiff_t", "intptr_t", "uintptr_t", "__int8", "__int16", "__int32", "__int64",
        "BYTE", "WORD", "DWORD", "QWORD", "BOOL", "HANDLE", "PVOID", "LPVOID",
    }
)
_C_CHUNK_RE = re.compile(
    r'("(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|0x[0-9a-fA-F]+[uUlL]*|\b[0-9]+[uUlL]*\b|[A-Za-z_][A-Za-z0-9_]*|::|->|<<|>>|<=|>=|==|!=|&&|\|\||\s+|.)'
)


def _strip_ctrl(text):
    """Strip any stray ASCII control bytes (< 0x20 except tab) from emitted token text."""
    s = str(text)
    if not s or all(ord(c) >= 0x20 or c == "\t" for c in s):
        return s
    return "".join(c for c in s if ord(c) >= 0x20 or c == "\t")


def _tokenize_c_text(text, default_ident_kind="plain"):
    """Tokenize a C signature/fragment into semantic tokens."""
    out = []
    after_member = False
    for m in _C_CHUNK_RE.finditer(_strip_ctrl(text)):
        part = m.group(0)
        if not part:
            continue
        if part.isspace():
            out.append({"text": part, "kind": "plain"})
            continue
        if part in (".", "->"):
            out.append({"text": part, "kind": "punctuation"})
            after_member = True
            continue
        if part[0] in ('"', "'"):
            out.append({"text": part, "kind": "string_lit"})
            after_member = False
            continue
        if part[0].isdigit():
            out.append({"text": part, "kind": "immediate"})
            after_member = False
            continue
        if part[0].isalpha() or part[0] == "_":
            if after_member:
                out.append({"text": part, "kind": "field", "ident": f"field:{part}"})
            elif part in _C_KEYWORDS:
                out.append({"text": part, "kind": "keyword"})
            elif part in _C_TYPE_WORDS:
                out.append({"text": part, "kind": "type_name"})
            elif default_ident_kind == "variable":
                out.append({"text": part, "kind": "variable", "ident": f"lvar:{part}"})
            else:
                out.append({"text": part, "kind": default_ident_kind})
            after_member = False
            continue
        out.append({"text": part, "kind": "punctuation"})
        after_member = False
    return out


def _convert_bn_token(bv, tok, is_branch_instr=False):
    """Map one Binary Ninja InstructionTextToken to our Token dict."""
    text = _strip_ctrl(tok.text)
    tname = getattr(tok.type, "name", "")
    val = getattr(tok, "value", None)
    kind = "plain"
    target = None
    ident = None

    if tname in ("InstructionToken", "OpcodeToken"):
        low = text.strip().lower()
        if is_branch_instr or low in _BRANCH_MNEMONICS or low.startswith("b."):
            kind = "branch_mnemonic"
        else:
            kind = "mnemonic"
    elif tname in ("RegisterToken", "FlagToken", "FlagConditionToken", "FlagGroupToken"):
        kind = "register"
        reg = text.strip().lower()
        if reg:
            ident = f"reg:{reg}"
    elif tname in ("IntegerToken", "FloatingPointToken", "EnumerationMemberToken"):
        kind = "immediate"
    elif tname == "GotoLabelToken":
        kind = "label"
        if isinstance(val, int) and val >= 0 and bv.is_valid_offset(val):
            target = int(val)
        lbl = text.strip()
        if lbl:
            ident = f"sym:{lbl}"
    elif tname in ("PossibleAddressToken", "CodeRelativeAddressToken", "AddressDisplayToken"):
        kind = "address"
        if isinstance(val, int) and val >= 0 and bv.is_valid_offset(val):
            target = int(val)
    elif tname in ("ImportToken", "ExternalSymbolToken", "IndirectImportToken"):
        kind = "import"
        if isinstance(val, int) and val >= 0 and bv.is_valid_offset(val):
            target = int(val)
        sym = text.strip()
        if sym:
            ident = f"sym:{sym}"
    elif tname in ("CodeSymbolToken", "DataSymbolToken", "IndirectCallToken"):
        kind = "symbol"
        if isinstance(val, int) and val >= 0 and bv.is_valid_offset(val):
            target = int(val)
            sym_obj = bv.get_symbol_at(val)
            if sym_obj is not None and sym_obj.type in _IMPORT_TYPES:
                kind = "import"
        sym = text.strip()
        if sym:
            ident = f"sym:{sym}"
    elif tname in ("StringToken", "CharacterConstantToken", "StringReferenceToken"):
        kind = "string_lit"
    elif tname in ("CommentToken", "AnnotationToken"):
        kind = "comment"
    elif tname in ("LocalVariableToken", "ArgumentNameToken", "StackVariableToken"):
        kind = "variable"
        vname = text.strip()
        if vname:
            ident = f"lvar:{vname}"
    elif tname in ("FieldNameToken", "StructOffsetToken"):
        kind = "field"
        fname = text.strip()
        if fname:
            ident = f"field:{fname}"
    elif tname == "KeywordToken":
        kind = "keyword"
    elif tname in ("TypeNameToken", "NameSpaceToken"):
        kind = "type_name"
    elif tname == "DirectiveToken":
        kind = "directive"
    elif tname in (
        "OperationToken",
        "BeginMemoryOperandToken",
        "EndMemoryOperandToken",
        "OperandSeparatorToken",
        "BraceToken",
        "AddressSeparatorToken",
        "NameSpaceSeparatorToken",
    ):
        kind = "punctuation"
    else:
        stripped = text.strip()
        if not stripped:
            kind = "plain"
        elif stripped in _C_KEYWORDS:
            kind = "keyword"
        elif stripped in _C_TYPE_WORDS:
            kind = "type_name"
        elif all(ch in "[](){};,+-*/%&|^!~=<>?:." for ch in stripped):
            kind = "punctuation"
        else:
            kind = "plain"

    out = {"text": text, "kind": kind}
    if target is not None:
        out["target"] = target
    if ident is not None:
        out["ident"] = ident
    return out


def _convert_tokens(bv, bn_tokens, is_branch_instr=False):
    return [_convert_bn_token(bv, tok, is_branch_instr=is_branch_instr) for tok in bn_tokens]


def _tokenize_prototype(f):
    """Build semantic tokens for a function prototype header."""
    before = f.type.get_string_before_name()
    after = f.type.get_string_after_name()
    tokens = []
    if before:
        tokens.extend(_tokenize_c_text(before + " ", default_ident_kind="type_name"))
    tokens.append({"text": f.name, "kind": "symbol", "target": int(f.start), "ident": f"sym:{f.name}"})
    if after:
        # Parameters in `after` alternate type names and parameter names; classify trailing idents before `,` or `)` as variables.
        raw_toks = _tokenize_c_text(after, default_ident_kind="type_name")
        for i, tok in enumerate(raw_toks):
            if tok["kind"] == "type_name" and tok["text"] not in _C_TYPE_WORDS:
                # Look ahead to next non-space token: if `,` or `)` or `[`, this ident is a parameter name.
                nxt = None
                for j in range(i + 1, len(raw_toks)):
                    if raw_toks[j]["kind"] != "plain" or not raw_toks[j]["text"].isspace():
                        nxt = raw_toks[j]["text"]
                        break
                if nxt in (",", ")", "["):
                    tok["kind"] = "variable"
                    tok["ident"] = f"lvar:{tok['text']}"
        tokens.extend(raw_toks)
    return tokens


def _patched_ea_set(bv):
    """Set of virtual addresses whose current byte differs from the original binary."""
    patched = set(_SESSION_PATCHES.keys())
    orig = _original_contents(bv)
    raw = bv.file.raw
    if orig is not None and raw is not None:
        cur = raw.read(0, raw.length)
        n = min(len(orig), len(cur))
        if cur[:n] != orig[:n]:
            for seg in bv.segments:
                if seg.data_length <= 0:
                    continue
                fo = seg.data_offset
                fl = min(seg.data_length, max(0, n - fo))
                if fl <= 0:
                    continue
                if cur[fo : fo + fl] != orig[fo : fo + fl]:
                    for i in range(fl):
                        if cur[fo + i] != orig[fo + i]:
                            patched.add(seg.start + i)
    return patched


def _instr_flow_info(bv, f, arch, ea, raw_bytes):
    """Return (branch_to, is_cond, is_call) for an instruction."""
    is_call = _is_call(f, ea, arch)
    branch_to = None
    is_cond = False
    if arch is not None and raw_bytes:
        info = arch.get_instruction_info(raw_bytes, ea)
        if info is not None:
            for br in info.branches:
                if br.type == BranchType.TrueBranch:
                    if isinstance(br.target, int) and bv.is_valid_offset(br.target):
                        branch_to = int(br.target)
                        is_cond = True
                    break
                if br.type == BranchType.UnconditionalBranch:
                    if isinstance(br.target, int) and bv.is_valid_offset(br.target):
                        branch_to = int(br.target)
                        is_cond = False
                    break
    return branch_to, is_cond, is_call


def _block_disasm_lines(bv, f, block, seg_name, base_row=0, patched_set=None):
    """Build DisasmLine dicts for every instruction in a BasicBlock."""
    arch = block.arch or f.arch or bv.arch
    text_by_ea = {}
    try:
        for dline in block.get_disassembly_text():
            addr = dline.address
            # Prefer the first instruction line at this address (skip pure label/comment-only lines).
            if addr not in text_by_ea:
                text_by_ea[addr] = dline
            else:
                prev_has_instr = any(getattr(t.type, "name", "") == "InstructionToken" for t in text_by_ea[addr].tokens)
                cur_has_instr = any(getattr(t.type, "name", "") == "InstructionToken" for t in dline.tokens)
                if cur_has_instr and not prev_has_instr:
                    text_by_ea[addr] = dline
    except Exception:
        pass

    lines = []
    ea = block.start
    row_idx = base_row
    for raw_tokens, length in block:
        raw_bytes = bv.read(ea, length) if length > 0 else b""
        branch_to, is_cond, is_call = _instr_flow_info(bv, f, arch, ea, raw_bytes)
        is_branch = is_call or branch_to is not None
        dline = text_by_ea.get(ea)
        bn_tokens = dline.tokens if dline is not None else raw_tokens
        tokens = _convert_tokens(bv, bn_tokens, is_branch_instr=is_branch)

        cmt = f.get_comment_at(ea) or bv.get_comment_at(ea) or None
        lbl = None
        if ea == block.start:
            sym = bv.get_symbol_at(ea)
            if sym is not None:
                lbl = sym.name

        is_patched = False
        if patched_set:
            for off in range(length):
                if (ea + off) in patched_set:
                    is_patched = True
                    break

        line_obj = {
            "row_idx": int(row_idx),
            "ea": int(ea),
            "seg": seg_name,
            "kind": "instruction",
            "bytes": " ".join(f"{b:02x}" for b in raw_bytes),
            "size": int(length),
            "tokens": tokens,
            "xref_count": _xref_count(bv, ea),
            "is_cond": is_cond,
            "is_call": is_call,
            "patched": is_patched,
        }
        if lbl:
            line_obj["label"] = lbl
        if cmt:
            line_obj["comment"] = cmt
        if branch_to is not None:
            line_obj["branch_to"] = branch_to
        lines.append(line_obj)
        ea += length
        row_idx += 1
    return lines


def _single_ea_preview(bv, ea):
    """One-line disassembly or symbol/string preview at ea for xrefs and search."""
    owner = _function_containing(ea)
    if owner is not None:
        arch = owner.arch or bv.arch
        if arch is not None:
            raw = bv.read(ea, arch.max_instr_length)
            if raw:
                res = arch.get_instruction_text(raw, ea)
                if res is not None and res[0]:
                    return "".join(str(t.text) for t in res[0]).strip()
    s = bv.get_string_at(ea)
    if s is not None:
        return json.dumps(s.value[:80], ensure_ascii=False)
    sym = bv.get_symbol_at(ea)
    if sym is not None:
        return sym.name
    raw = bv.read(ea, 8)
    if raw:
        return " ".join(f"{b:02x}" for b in raw)
    return _hex(ea)


# ---------------------------------------------------------------------------
# Cached head-indexed linear virtual row model
# ---------------------------------------------------------------------------


class _LinearIndex:
    """Lazy head-indexed virtual row layout over segments, functions, data, and folded runs."""

    def __init__(self, bv):
        self.bv = bv
        self.entries = []
        self.row_starts = []
        self.ea_starts = []
        self.segments = []
        self.total_rows = 0
        self._build(bv)

    def _add(self, kind, start_ea, end_ea, row_count, seg_name, payload=None):
        start_row = self.total_rows
        self.entries.append((start_row, row_count, kind, start_ea, end_ea, seg_name, payload))
        self.row_starts.append(start_row)
        self.ea_starts.append(start_ea)
        self.total_rows += row_count

    def _build(self, bv):
        raw_segs = _segments_list()
        # Normalize non-overlapping address regions in ascending order.
        regions = []
        cursor_hi = 0
        for seg in raw_segs:
            s = max(seg["start_ea"], cursor_hi)
            e = seg["end_ea"]
            if e <= s:
                continue
            regions.append((seg["name"], s, e, seg))
            cursor_hi = e

        # Collect all basic blocks across functions (deduplicated by block.start).
        block_by_start = {}
        func_starts = set()
        for f in _funcs():
            func_starts.add(f.start)
            for block in _blocks(f):
                if block.end <= block.start:
                    continue
                if block.start not in block_by_start:
                    icount = getattr(block, "instruction_count", None)
                    if icount is None or icount <= 0:
                        icount = sum(1 for _ in block)
                    block_by_start[block.start] = (block.start, block.end, f.start, block, max(1, int(icount)))

        sorted_blocks = sorted(block_by_start.values(), key=lambda x: x[0])
        block_starts = [b[0] for b in sorted_blocks]

        # Collect strings outside code.
        string_by_start = {}
        for s in _strings():
            if s.length > 0 and s.start not in block_by_start:
                string_by_start[s.start] = (s.start, s.start + s.length, s)

        # Collect data variables not shadowed by code/strings.
        data_by_start = {}
        for ea, dv in bv.data_vars.items():
            if ea in block_by_start or ea in string_by_start:
                continue
            width = int(dv.type.width) if dv.type is not None and dv.type.width > 0 else 1
            data_by_start[ea] = (ea, ea + width, dv)

        # Merge non-code defined items sorted by address.
        items = []
        for s_ea, e_ea, s_obj in string_by_start.values():
            items.append((s_ea, e_ea, "string", s_obj))
        for s_ea, e_ea, dv in data_by_start.values():
            items.append((s_ea, e_ea, "data", dv))
        items.sort(key=lambda x: x[0])
        item_starts = [x[0] for x in items]

        for seg_name, seg_start, seg_end, seg_info in regions:
            seg_start_row = self.total_rows
            self._add("segment_header", seg_start, seg_start, 1, seg_name, seg_info)

            bi = bisect.bisect_left(block_starts, seg_start)
            ii = bisect.bisect_left(item_starts, seg_start)
            ea = seg_start
            seen_func_hdr = set()

            while ea < seg_end:
                while bi < len(sorted_blocks) and sorted_blocks[bi][1] <= ea:
                    bi += 1
                while ii < len(items) and items[ii][1] <= ea:
                    ii += 1

                next_b_ea = sorted_blocks[bi][0] if bi < len(sorted_blocks) and sorted_blocks[bi][0] < seg_end else seg_end
                next_i_ea = items[ii][0] if ii < len(items) and items[ii][0] < seg_end else seg_end
                next_ea = min(next_b_ea, next_i_ea)

                if next_ea > ea:
                    # Emit folded unexplored run(s), splitting very large gaps into 4KB chunks for smooth scrolling.
                    gap_ea = ea
                    while gap_ea < next_ea:
                        chunk_end = min(next_ea, gap_ea + 4096)
                        self._add("folded", gap_ea, chunk_end, 1, seg_name, None)
                        gap_ea = chunk_end
                    ea = next_ea
                    continue

                if next_b_ea <= next_i_ea and bi < len(sorted_blocks) and sorted_blocks[bi][0] < seg_end:
                    b_start, b_end, f_start, block, icount = sorted_blocks[bi]
                    if b_start < ea:
                        bi += 1
                        continue
                    if f_start == b_start and f_start not in seen_func_hdr:
                        seen_func_hdr.add(f_start)
                        self._add("function_header", f_start, f_start, 1, seg_name, f_start)
                    elif b_start != f_start and (bv.get_symbol_at(b_start) is not None or len(block.incoming_edges) > 1):
                        self._add("label", b_start, b_start, 1, seg_name, b_start)
                    self._add("block", b_start, min(b_end, seg_end), icount, seg_name, (f_start, block))
                    ea = min(b_end, seg_end)
                    bi += 1
                elif ii < len(items) and items[ii][0] < seg_end:
                    i_start, i_end, i_kind, i_obj = items[ii]
                    if i_start < ea:
                        ii += 1
                        continue
                    clamped_end = min(i_end, seg_end)
                    self._add(i_kind, i_start, clamped_end, 1, seg_name, i_obj)
                    ea = clamped_end
                    ii += 1
                else:
                    break

            self.segments.append(
                {
                    "name": seg_name,
                    "start_ea": int(seg_start),
                    "end_ea": int(seg_end),
                    "start_row": int(seg_start_row),
                    "row_count": int(self.total_rows - seg_start_row),
                }
            )

    def metrics(self):
        return {
            "total_rows": int(self.total_rows),
            "segments": self.segments,
        }

    def locate(self, ea):
        if not self.entries:
            return None
        idx = bisect.bisect_right(self.ea_starts, ea) - 1
        if idx < 0:
            return 0
        # Walk backwards across zero-width headers at the exact same EA to land on the first real item/block,
        # or prefer the block/item containing ea.
        best_row = None
        for probe in range(max(0, idx - 3), min(len(self.entries), idx + 2)):
            start_row, row_count, kind, s_ea, e_ea, _, payload = self.entries[probe]
            if kind == "block" and s_ea <= ea < e_ea:
                _, block = payload
                cur = block.start
                offset = 0
                for _, length in block:
                    if cur <= ea < cur + length:
                        return int(start_row + offset)
                    cur += length
                    offset += 1
                return int(start_row)
            if s_ea <= ea < e_ea:
                best_row = start_row
            elif s_ea == ea and best_row is None:
                best_row = start_row
        if best_row is not None:
            return int(best_row)
        start_row, _, _, s_ea, e_ea, _, _ = self.entries[idx]
        if ea >= e_ea and idx + 1 < len(self.entries):
            return int(self.entries[idx + 1][0])
        return int(start_row)

    def slice(self, start_row, count):
        if self.total_rows == 0 or count <= 0 or start_row >= self.total_rows:
            return {
                "start_row": int(start_row),
                "total_rows": int(self.total_rows),
                "rows": [],
            }
        bv = self.bv
        end_row = min(self.total_rows, start_row + count)
        idx = bisect.bisect_right(self.row_starts, start_row) - 1
        if idx < 0:
            idx = 0
        patched_set = _patched_ea_set(bv)
        rows = []

        while idx < len(self.entries) and len(rows) < (end_row - start_row):
            e_row, e_count, kind, s_ea, e_ea, seg_name, payload = self.entries[idx]
            if e_row >= end_row:
                break
            if e_row + e_count <= start_row:
                idx += 1
                continue

            if kind == "segment_header":
                seg = payload
                header_text = (
                    f"; ── {seg['name']}  0x{seg['start_ea']:x}..0x{seg['end_ea']:x}"
                    f"  {seg['perm']}  {seg['class']} ──"
                )
                rows.append(
                    {
                        "row_idx": int(e_row),
                        "ea": int(s_ea),
                        "seg": seg_name,
                        "kind": "segment_header",
                        "bytes": "",
                        "size": 0,
                        "tokens": [{"text": header_text, "kind": "directive"}],
                        "xref_count": 0,
                        "is_cond": False,
                        "is_call": False,
                        "patched": False,
                    }
                )
            elif kind == "function_header":
                f = bv.get_function_at(payload)
                if f is not None:
                    tokens = _tokenize_prototype(f)
                    cmt = f.comment or None
                    row = {
                        "row_idx": int(e_row),
                        "ea": int(s_ea),
                        "seg": seg_name,
                        "kind": "function_header",
                        "bytes": "",
                        "size": 0,
                        "label": f.name,
                        "tokens": tokens,
                        "xref_count": _xref_count(bv, f.start),
                        "is_cond": False,
                        "is_call": False,
                        "patched": False,
                    }
                    if cmt:
                        row["comment"] = cmt
                    rows.append(row)
                else:
                    rows.append(
                        {
                            "row_idx": int(e_row),
                            "ea": int(s_ea),
                            "seg": seg_name,
                            "kind": "function_header",
                            "bytes": "",
                            "size": 0,
                            "tokens": [{"text": name_of(s_ea), "kind": "symbol", "target": int(s_ea)}],
                            "xref_count": 0,
                            "is_cond": False,
                            "is_call": False,
                            "patched": False,
                        }
                    )
            elif kind == "label":
                lbl = _name_at(s_ea) or f"loc_{s_ea:x}"
                rows.append(
                    {
                        "row_idx": int(e_row),
                        "ea": int(s_ea),
                        "seg": seg_name,
                        "kind": "label",
                        "bytes": "",
                        "size": 0,
                        "label": lbl,
                        "tokens": [
                            {"text": lbl, "kind": "label", "target": int(s_ea), "ident": f"sym:{lbl}"},
                            {"text": ":", "kind": "punctuation"},
                        ],
                        "xref_count": _xref_count(bv, s_ea),
                        "is_cond": False,
                        "is_call": False,
                        "patched": False,
                    }
                )
            elif kind == "block":
                f_start, block = payload
                f = bv.get_function_at(f_start)
                if f is not None:
                    blines = _block_disasm_lines(bv, f, block, seg_name, base_row=e_row, patched_set=patched_set)
                    sub_start = max(0, start_row - e_row)
                    sub_end = min(len(blines), end_row - e_row)
                    rows.extend(blines[sub_start:sub_end])
            elif kind == "string":
                s_obj = payload
                size = max(1, int(e_ea - s_ea))
                raw = bv.read(s_ea, min(size, 16))
                lbl = _name_at(s_ea)
                lit = json.dumps(s_obj.value, ensure_ascii=False)
                tokens = [
                    {"text": "db ", "kind": "directive"},
                    {"text": lit, "kind": "string_lit"},
                ]
                row = {
                    "row_idx": int(e_row),
                    "ea": int(s_ea),
                    "seg": seg_name,
                    "kind": "data",
                    "bytes": " ".join(f"{b:02x}" for b in raw),
                    "size": size,
                    "tokens": tokens,
                    "xref_count": _xref_count(bv, s_ea),
                    "is_cond": False,
                    "is_call": False,
                    "patched": any((s_ea + off) in patched_set for off in range(min(size, 16))),
                }
                if lbl:
                    row["label"] = lbl
                cmt = bv.get_comment_at(s_ea)
                if cmt:
                    row["comment"] = cmt
                rows.append(row)
            elif kind == "data":
                dv = payload
                size = max(1, int(e_ea - s_ea))
                raw = bv.read(s_ea, min(size, 16))
                lbl = _name_at(s_ea)
                directive = {1: "db", 2: "dw", 4: "dd", 8: "dq"}.get(size, "data")
                tokens = [{"text": f"{directive} ", "kind": "directive"}]
                if size in (1, 2, 4, 8) and len(raw) == size:
                    endian_fmt = ">" if bv.endianness == Endianness.BigEndian else "<"
                    fmt_ch = {1: "B", 2: "H", 4: "I", 8: "Q"}[size]
                    val = struct.unpack(endian_fmt + fmt_ch, raw)[0]
                    if size in (4, 8) and bv.is_valid_offset(val):
                        target_name = _name_at(val)
                        if target_name:
                            tokens.append(
                                {"text": target_name, "kind": "symbol", "target": int(val), "ident": f"sym:{target_name}"}
                            )
                        else:
                            tokens.append({"text": f"0x{val:x}", "kind": "address", "target": int(val)})
                    else:
                        tokens.append({"text": f"0x{val:x}", "kind": "immediate"})
                else:
                    ty_str = str(dv.type) if dv is not None and dv.type is not None else f"uint8_t[{size}]"
                    tokens.append({"text": ty_str, "kind": "type_name"})
                row = {
                    "row_idx": int(e_row),
                    "ea": int(s_ea),
                    "seg": seg_name,
                    "kind": "data",
                    "bytes": " ".join(f"{b:02x}" for b in raw),
                    "size": size,
                    "tokens": tokens,
                    "xref_count": _xref_count(bv, s_ea),
                    "is_cond": False,
                    "is_call": False,
                    "patched": any((s_ea + off) in patched_set for off in range(min(size, 16))),
                }
                if lbl:
                    row["label"] = lbl
                cmt = bv.get_comment_at(s_ea)
                if cmt:
                    row["comment"] = cmt
                rows.append(row)
            elif kind == "folded":
                size = max(1, int(e_ea - s_ea))
                sample = bv.read(s_ea, min(size, 8))
                all_zero = bool(sample) and all(b == 0 for b in sample)
                folded_tokens = [
                    {"text": "db", "kind": "directive"},
                    {"text": " ", "kind": "plain"},
                    {"text": f"0x{size:x}", "kind": "immediate"},
                    {"text": " ", "kind": "plain"},
                    {"text": "dup", "kind": "directive"},
                    {"text": "(0)" if all_zero else "(?)", "kind": "punctuation"},
                ]
                if not all_zero:
                    folded_tokens.append({"text": "  ; unexplored", "kind": "comment"})
                rows.append(
                    {
                        "row_idx": int(e_row),
                        "ea": int(s_ea),
                        "seg": seg_name,
                        "kind": "folded",
                        "bytes": " ".join(f"{b:02x}" for b in sample),
                        "size": size,
                        "tokens": folded_tokens,
                        "xref_count": 0,
                        "is_cond": False,
                        "is_call": False,
                        "patched": False,
                    }
                )
            idx += 1

        return {
            "start_row": int(start_row),
            "total_rows": int(self.total_rows),
            "rows": rows,
        }


def _linear_index():
    global _LINEAR_INDEX
    bv = _bv()
    if _LINEAR_INDEX is None:
        _LINEAR_INDEX = _LinearIndex(bv)
    return _LINEAR_INDEX


# ---------------------------------------------------------------------------
# Navigation band
# ---------------------------------------------------------------------------


def _intervals_overlap(starts, ends, lo, hi):
    """True if any sorted non-empty interval [starts[i], ends[i]) overlaps [lo, hi)."""
    if not starts:
        return False
    i = bisect.bisect_left(ends, lo + 1)
    return i < len(starts) and starts[i] < hi


def _build_intervals(pairs):
    """Merge overlapping [start, end) intervals and return (starts, ends)."""
    if not pairs:
        return [], []
    pairs.sort()
    merged = [list(pairs[0])]
    for s, e in pairs[1:]:
        if e <= s:
            continue
        if s <= merged[-1][1]:
            if e > merged[-1][1]:
                merged[-1][1] = e
        else:
            merged.append([s, e])
    return [m[0] for m in merged], [m[1] for m in merged]


def _rpc_nav_band(params):
    wait_analysis()
    bv = _bv()
    n_buckets = max(1, min(4096, int(params.get("buckets") or 512)))
    segments = _segments_list()
    min_ea = int(bv.start)
    max_ea = int(bv.end)
    if max_ea <= min_ea or not segments:
        return {"min_ea": min_ea, "max_ea": max_ea, "buckets": [], "segments": segments}

    mapped_s, mapped_e = _build_intervals([(s["start_ea"], s["end_ea"]) for s in segments])
    ext_s, ext_e = _build_intervals([(s["start_ea"], s["end_ea"]) for s in segments if s["class"] == "EXTERN"])

    reg_pairs = []
    lib_pairs = []
    for f in bv.functions:
        sym = bv.get_symbol_at(f.start)
        is_lib = sym is not None and sym.type in (SymbolType.LibraryFunctionSymbol, SymbolType.ImportedFunctionSymbol)
        target = lib_pairs if is_lib else reg_pairs
        for r in f.address_ranges:
            if r.end > r.start:
                target.append((r.start, r.end))
    reg_s, reg_e = _build_intervals(reg_pairs)
    lib_s, lib_e = _build_intervals(lib_pairs)

    str_s, str_e = _build_intervals([(s.start, s.start + max(1, s.length)) for s in _strings()])
    data_pairs = []
    for ea, dv in bv.data_vars.items():
        w = int(dv.type.width) if dv.type is not None and dv.type.width > 0 else 1
        data_pairs.append((ea, ea + w))
    data_s, data_e = _build_intervals(data_pairs)

    span = max_ea - min_ea
    buckets = []
    for i in range(n_buckets):
        b_start = min_ea + (span * i) // n_buckets
        b_end = min_ea + (span * (i + 1)) // n_buckets
        if b_end <= b_start:
            b_end = b_start + 1

        if not _intervals_overlap(mapped_s, mapped_e, b_start, b_end):
            kind = "hole"
        elif _intervals_overlap(ext_s, ext_e, b_start, b_end):
            kind = "external"
        elif _intervals_overlap(reg_s, reg_e, b_start, b_end):
            kind = "regular_func"
        elif _intervals_overlap(lib_s, lib_e, b_start, b_end):
            kind = "library_func"
        elif _intervals_overlap(str_s, str_e, b_start, b_end):
            kind = "string"
        elif _intervals_overlap(data_s, data_e, b_start, b_end):
            kind = "data"
        else:
            kind = "unexplored"

        buckets.append({"kind": kind, "start_ea": int(b_start), "end_ea": int(b_end)})

    return {
        "min_ea": min_ea,
        "max_ea": max_ea,
        "buckets": buckets,
        "segments": segments,
    }


# ---------------------------------------------------------------------------
# Linear disassembly RPCs
# ---------------------------------------------------------------------------


def _rpc_linear_metrics(params):
    wait_analysis()
    return _linear_index().metrics()


def _rpc_linear_slice(params):
    wait_analysis()
    start_row = max(0, int(params.get("start_row") or 0))
    count = max(0, min(2000, int(params.get("count") or 100)))
    return _linear_index().slice(start_row, count)


def _rpc_linear_locate(params):
    wait_analysis()
    ea = resolve(params["ea"]) if isinstance(params.get("ea"), str) else int(params["ea"])
    return _linear_index().locate(ea)


# ---------------------------------------------------------------------------
# CFG & Call Graph RPCs
# ---------------------------------------------------------------------------


def _edge_kind(branch_type):
    if branch_type == BranchType.TrueBranch:
        return "true"
    if branch_type == BranchType.FalseBranch:
        return "false"
    if branch_type == BranchType.UnconditionalBranch:
        return "unconditional"
    if branch_type in (
        BranchType.IndirectBranch,
        BranchType.UnresolvedBranch,
        BranchType.CallDestination,
        BranchType.FunctionReturn,
        BranchType.ExceptionBranch,
    ):
        return "indirect"
    return "unconditional"


def _rpc_cfg(params):
    wait_analysis()
    bv = _bv()
    f = func(params["func_ea"])
    blocks = _blocks(f)
    seg_name = _seg_name_at(bv, f.start)
    patched_set = _patched_ea_set(bv)

    id_by_start = {block.start: i for i, block in enumerate(blocks)}
    entry_id = id_by_start.get(f.start, 0)

    out_blocks = []
    out_edges = []
    for i, block in enumerate(blocks):
        lbl = None
        if block.start == f.start:
            lbl = f.name
        else:
            sym = bv.get_symbol_at(block.start)
            if sym is not None:
                lbl = sym.name
            elif block.incoming_edges:
                lbl = f"loc_{block.start:x}"
        lines = _block_disasm_lines(bv, f, block, seg_name, base_row=0, patched_set=patched_set)
        blk_obj = {
            "id": i,
            "start_ea": int(block.start),
            "end_ea": int(block.end),
            "lines": lines,
        }
        if lbl:
            blk_obj["label"] = lbl
        out_blocks.append(blk_obj)

        for edge in block.outgoing_edges:
            if edge.target is None:
                continue
            dst_id = id_by_start.get(edge.target.start)
            if dst_id is not None:
                out_edges.append(
                    {
                        "from": i,
                        "to": dst_id,
                        "kind": _edge_kind(edge.type),
                    }
                )

    return {
        "func_ea": int(f.start),
        "func_name": f.name,
        "entry_id": int(entry_id),
        "blocks": out_blocks,
        "edges": out_edges,
    }


def _classify_node_kind(bv, ea):
    sym = bv.get_symbol_at(ea)
    if sym is not None and sym.type in _IMPORT_TYPES:
        return "import"
    if bv.get_function_at(ea) is not None:
        return "func"
    if bv.get_string_at(ea) is not None:
        return "string"
    return "data"


def _rpc_call_graph(params):
    wait_analysis()
    bv = _bv()
    raw_ea = resolve(params["ea"])
    depth = max(1, min(3, int(params.get("depth") or 2)))
    direction = (params.get("dir") or "both").lower()

    center_func = _function_containing(raw_ea)
    center_ea = center_func.start if center_func is not None else raw_ea

    max_nodes = 200
    nodes_by_ea = {}
    nodes = []
    edges_set = set()
    edges = []

    def ensure_node(ea):
        if ea in nodes_by_ea:
            return nodes_by_ea[ea]
        if len(nodes) >= max_nodes:
            return None
        nid = len(nodes)
        nodes_by_ea[ea] = nid
        nodes.append(
            {
                "id": nid,
                "ea": int(ea),
                "name": name_of(ea),
                "kind": _classify_node_kind(bv, ea),
                "is_center": ea == center_ea,
            }
        )
        return nid

    def add_edge(src_ea, dst_ea):
        src_id = ensure_node(src_ea)
        dst_id = ensure_node(dst_ea)
        if src_id is None or dst_id is None or src_id == dst_id:
            return
        key = (src_id, dst_id)
        if key not in edges_set:
            edges_set.add(key)
            edges.append({"from": src_id, "to": dst_id, "kind": "indirect"})

    ensure_node(center_ea)

    if direction in ("both", "callers"):
        queue = collections.deque([(center_ea, 0)])
        visited = {center_ea}
        while queue and len(nodes) < max_nodes:
            cur_ea, d = queue.popleft()
            if d >= depth:
                continue
            caller_eas = set()
            f = bv.get_function_at(cur_ea)
            if f is not None:
                for cf in f.callers:
                    caller_eas.add(cf.start)
            for ref in _code_refs(bv, cur_ea):
                if ref.function is not None:
                    caller_eas.add(ref.function.start)
            for cea in sorted(caller_eas):
                add_edge(cea, cur_ea)
                if cea not in visited and cea in nodes_by_ea:
                    visited.add(cea)
                    queue.append((cea, d + 1))

    if direction in ("both", "callees"):
        queue = collections.deque([(center_ea, 0)])
        visited = {center_ea}
        while queue and len(nodes) < max_nodes:
            cur_ea, d = queue.popleft()
            if d >= depth:
                continue
            f = bv.get_function_at(cur_ea)
            if f is None:
                continue
            callee_eas = set()
            for cf in f.callees:
                callee_eas.add(cf.start)
            for target_ea in f.callee_addresses:
                if bv.is_valid_offset(target_ea):
                    callee_eas.add(_callee_address(bv, target_ea))
            for cea in sorted(callee_eas):
                add_edge(cur_ea, cea)
                if cea not in visited and cea in nodes_by_ea:
                    visited.add(cea)
                    queue.append((cea, d + 1))

    return {
        "center_ea": int(center_ea),
        "nodes": nodes,
        "edges": edges,
    }


# ---------------------------------------------------------------------------
# Decompiler / IL RPC
# ---------------------------------------------------------------------------


def _collect_lvars(f):
    """Extract parameters and local variables for DecompiledFunc.lvars."""
    param_list = list(f.parameter_vars)
    param_keys = {(v.source_type, v.storage, v.index) for v in param_list}
    seen = set()
    ordered = []

    for v in param_list:
        key = (v.source_type, v.storage, v.index)
        if key not in seen:
            seen.add(key)
            ordered.append((v, True))

    for v in getattr(f, "vars", ()):
        key = (v.source_type, v.storage, v.index)
        if key not in seen:
            seen.add(key)
            ordered.append((v, key in param_keys))

    for sv in getattr(f, "stack_layout", ()):
        key = (sv.source_type, sv.storage, sv.index)
        if key not in seen:
            seen.add(key)
            ordered.append((sv, key in param_keys))

    arch = f.arch
    lvars = []
    for v, is_arg in ordered:
        ty_str = str(v.type) if v.type is not None else ""
        stack_off = None
        if v.source_type == VariableSourceType.StackVariableSourceType:
            stack_off = int(v.storage)
            sign = "+" if stack_off >= 0 else "-"
            location = f"stack{sign}0x{abs(stack_off):x}"
        elif v.source_type == VariableSourceType.RegisterVariableSourceType:
            try:
                location = arch.get_reg_name(v.storage) if arch is not None else f"reg{v.storage}"
            except Exception:
                location = f"reg{v.storage}"
        elif v.source_type == VariableSourceType.FlagVariableSourceType:
            try:
                location = arch.get_flag_name(v.storage) if arch is not None else f"flag{v.storage}"
            except Exception:
                location = f"flag{v.storage}"
        else:
            location = ""

        entry = {
            "name": v.name,
            "ty": ty_str,
            "location": location,
            "is_arg": is_arg,
        }
        if stack_off is not None:
            entry["stack_off"] = stack_off
        lvars.append(entry)
    return lvars


def _append_pseudo_line(bv, lines, ea_map, bn_tokens, line_ea=None):
    """Append one tokenized PseudoLine and record EA spans."""
    line_idx = len(lines)
    tokens = _convert_tokens(bv, bn_tokens)
    primary_ea = int(line_ea) if isinstance(line_ea, int) and line_ea > 0 and bv.is_valid_offset(line_ea) else None

    # Track per-token instruction address spans when available.
    col = 0
    span_start = None
    span_end = None
    span_ea = None
    added_any_span = False

    def flush_span():
        nonlocal added_any_span
        if span_ea is not None and span_start is not None and span_end is not None and span_end > span_start:
            ea_map.append(
                {
                    "ea": int(span_ea),
                    "line": line_idx,
                    "col_start": int(span_start),
                    "col_end": int(span_end),
                }
            )
            added_any_span = True

    for tok in bn_tokens:
        tlen = len(str(tok.text))
        taddr = getattr(tok, "address", 0)
        valid_ea = int(taddr) if isinstance(taddr, int) and taddr > 0 and bv.is_valid_offset(taddr) else None
        if valid_ea is not None and primary_ea is None:
            primary_ea = valid_ea
        if valid_ea is not None and str(tok.text).strip():
            if span_ea == valid_ea:
                span_end = col + tlen
            else:
                flush_span()
                span_ea = valid_ea
                span_start = col
                span_end = col + tlen
        col += tlen
    flush_span()

    if not added_any_span and primary_ea is not None:
        full_text = "".join(t["text"] for t in tokens)
        stripped = full_text.lstrip()
        lead = len(full_text) - len(stripped)
        end_col = lead + len(stripped.rstrip())
        if end_col > lead:
            ea_map.append(
                {
                    "ea": primary_ea,
                    "line": line_idx,
                    "col_start": lead,
                    "col_end": end_col,
                }
            )

    pline = {"line": line_idx, "tokens": tokens}
    if primary_ea is not None:
        pline["ea"] = primary_ea
    lines.append(pline)


def _rpc_decompile(params):
    wait_analysis()
    bv = _bv()
    f = func(params["func_ea"])
    requested = (params.get("il_level") or "pseudocode").lower()
    if requested not in ("pseudocode", "hlil", "mlil", "llil"):
        requested = "pseudocode"

    sig = _prototype(f)
    lvars = _collect_lvars(f)
    lines = []
    ea_map = []
    notice = None
    active_level = requested

    # Prepend prototype signature as line 0.
    proto_tokens = _tokenize_prototype(f)
    lines.append({"line": 0, "ea": int(f.start), "tokens": proto_tokens})
    ea_map.append(
        {
            "ea": int(f.start),
            "line": 0,
            "col_start": 0,
            "col_end": sum(len(t["text"]) for t in proto_tokens),
        }
    )

    try:
        il_lines = None
        if requested == "pseudocode":
            hlil = f.hlil
            pseudo_c = getattr(f, "pseudo_c", None)
            if hlil is not None and pseudo_c is not None:
                il_lines = list(pseudo_c.get_linear_lines(hlil.root))
                active_level = "pseudocode"
            elif hlil is not None:
                # Fallback to HLIL if Pseudo-C language representation is unavailable.
                root_lines = getattr(hlil.root, "lines", None)
                if root_lines is not None:
                    il_lines = list(root_lines)
                else:
                    il_lines = [
                        dline
                        for blk in sorted(hlil.basic_blocks, key=lambda b: b.start)
                        for dline in blk.get_disassembly_text()
                    ]
                active_level = "hlil"
        elif requested == "hlil":
            hlil = f.hlil
            if hlil is not None:
                root_lines = getattr(hlil.root, "lines", None)
                if root_lines is not None:
                    il_lines = list(root_lines)
                else:
                    il_lines = [
                        dline
                        for blk in sorted(hlil.basic_blocks, key=lambda b: b.start)
                        for dline in blk.get_disassembly_text()
                    ]
        elif requested == "mlil":
            mlil = f.mlil
            if mlil is not None:
                il_lines = [
                    dline
                    for blk in sorted(mlil.basic_blocks, key=lambda b: b.start)
                    for dline in blk.get_disassembly_text()
                ]
        elif requested == "llil":
            llil = f.llil
            if llil is not None:
                il_lines = [
                    dline
                    for blk in sorted(llil.basic_blocks, key=lambda b: b.start)
                    for dline in blk.get_disassembly_text()
                ]

        if il_lines is not None:
            for dline in il_lines:
                _append_pseudo_line(bv, lines, ea_map, dline.tokens, getattr(dline, "address", None))
        else:
            why = f"Binary Ninja skipped analysis ({f.analysis_skip_reason.name})" if f.analysis_skipped else "IL unavailable"
            notice = f"Decompilation unavailable ({why}); showing disassembly"
            for block in _blocks(f):
                for dline in block.get_disassembly_text():
                    _append_pseudo_line(bv, lines, ea_map, dline.tokens, getattr(dline, "address", None))
    except Exception as e:
        notice = f"Decompilation failed ({e}); showing disassembly"
        for block in _blocks(f):
            for dline in block.get_disassembly_text():
                _append_pseudo_line(bv, lines, ea_map, dline.tokens, getattr(dline, "address", None))

    out = {
        "func_ea": int(f.start),
        "func_name": f.name,
        "il_level": active_level,
        "signature": sig,
        "lines": lines,
        "ea_map": ea_map,
        "lvars": lvars,
    }
    if notice:
        out["notice"] = notice
    return out


# ---------------------------------------------------------------------------
# Paginated Navigator List RPCs
# ---------------------------------------------------------------------------


def _func_flags(bv, f):
    flags = []
    sym = bv.get_symbol_at(f.start)
    if sym is not None:
        if sym.type in (SymbolType.LibraryFunctionSymbol, SymbolType.ImportedFunctionSymbol):
            flags.append("lib")
        if sym.type == SymbolType.ImportedFunctionSymbol:
            flags.append("thunk")
    if getattr(f, "can_return", None) is not None and not f.can_return.value:
        flags.append("noreturn")
    if not getattr(f, "auto", True):
        flags.append("user")
    return flags


def _rpc_list_functions(params):
    wait_analysis()
    bv = _bv()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(2000, int(params.get("limit") or 200)))
    rx = _regex(params.get("filter"))
    sort_key = (params.get("sort") or "address").lower()

    matched = [f for f in bv.functions if rx is None or rx.search(f.name)]
    total = len(matched)

    if sort_key == "name":
        matched.sort(key=lambda f: (f.name.lower(), f.start))
    elif sort_key == "size_desc":
        matched.sort(key=lambda f: (-f.total_bytes, f.start))
    elif sort_key == "xrefs_desc":
        scored = [(_xref_count(bv, f.start), f) for f in matched]
        scored.sort(key=lambda pair: (-pair[0], pair[1].start))
        page = scored[offset : offset + limit]
        items = []
        for xrefs, f in page:
            item = {
                "ea": int(f.start),
                "end_ea": int(_func_end(f)),
                "name": f.name,
                "size": int(f.total_bytes),
                "seg": _seg_name_at(bv, f.start),
                "flags": _func_flags(bv, f),
                "xrefs": int(xrefs),
            }
            dem = _demangled_at(bv, f.start, f.name)
            if dem:
                item["demangled"] = dem
            items.append(item)
        return {"total": total, "offset": offset, "items": items}
    else:
        matched.sort(key=lambda f: f.start)

    items = []
    for f in matched[offset : offset + limit]:
        item = {
            "ea": int(f.start),
            "end_ea": int(_func_end(f)),
            "name": f.name,
            "size": int(f.total_bytes),
            "seg": _seg_name_at(bv, f.start),
            "flags": _func_flags(bv, f),
            "xrefs": int(_xref_count(bv, f.start)),
        }
        dem = _demangled_at(bv, f.start, f.name)
        if dem:
            item["demangled"] = dem
        items.append(item)
    return {"total": total, "offset": offset, "items": items}


def _rpc_list_strings(params):
    wait_analysis()
    bv = _bv()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(2000, int(params.get("limit") or 200)))
    rx = _regex(params.get("filter"))
    sort_key = (params.get("sort") or "address").lower()

    matched = []
    for s in _strings():
        val = s.value
        if rx is None or rx.search(val):
            matched.append((s, val))
    total = len(matched)

    if sort_key == "name":
        matched.sort(key=lambda p: (p[1].lower(), p[0].start))
    elif sort_key == "size_desc":
        matched.sort(key=lambda p: (-p[0].length, p[0].start))
    elif sort_key == "xrefs_desc":
        scored = [(_xref_count(bv, s.start), s, val) for s, val in matched]
        scored.sort(key=lambda t: (-t[0], t[1].start))
        items = [
            {
                "ea": int(s.start),
                "text": val,
                "len": int(s.length),
                "encoding": _string_encoding(s.type),
                "seg": _seg_name_at(bv, s.start),
                "xrefs": int(xrefs),
            }
            for xrefs, s, val in scored[offset : offset + limit]
        ]
        return {"total": total, "offset": offset, "items": items}
    else:
        matched.sort(key=lambda p: p[0].start)

    items = [
        {
            "ea": int(s.start),
            "text": val,
            "len": int(s.length),
            "encoding": _string_encoding(s.type),
            "seg": _seg_name_at(bv, s.start),
            "xrefs": int(_xref_count(bv, s.start)),
        }
        for s, val in matched[offset : offset + limit]
    ]
    return {"total": total, "offset": offset, "items": items}


def _rpc_list_imports(params):
    wait_analysis()
    bv = _bv()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(2000, int(params.get("limit") or 200)))
    all_imports = imports(params.get("filter"))
    total = len(all_imports)
    items = []
    for ea, module, name in all_imports[offset : offset + limit]:
        sym = bv.get_symbol_at(ea)
        ordinal = getattr(sym, "ordinal", None) if sym is not None else None
        entry = {
            "ea": int(ea),
            "module": module,
            "name": name,
            "xrefs": int(_xref_count(bv, ea)),
        }
        if isinstance(ordinal, int) and ordinal > 0:
            entry["ordinal"] = ordinal
        items.append(entry)
    return {"total": total, "offset": offset, "items": items}


def _rpc_list_exports(params):
    wait_analysis()
    bv = _bv()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(2000, int(params.get("limit") or 200)))
    rx = _regex(params.get("filter"))
    all_exports = [(ea, name) for ea, name in _exports() if rx is None or rx.search(name)]
    total = len(all_exports)
    items = []
    for ea, name in all_exports[offset : offset + limit]:
        sym = bv.get_symbol_at(ea)
        ordinal = getattr(sym, "ordinal", None) if sym is not None else None
        entry = {"ea": int(ea), "name": name}
        if isinstance(ordinal, int) and ordinal > 0:
            entry["ordinal"] = ordinal
        items.append(entry)
    return {"total": total, "offset": offset, "items": items}


def _rpc_list_segments(params):
    wait_analysis()
    return _segments_list()


def _type_kind(ty):
    if ty.type_class == TypeClass.StructureTypeClass:
        if getattr(ty, "type", None) == StructureVariant.UnionStructureType:
            return "union"
        return "struct"
    if ty.type_class == TypeClass.EnumerationTypeClass:
        return "enum"
    return "typedef"


def _type_member_count(ty):
    if ty.type_class in (TypeClass.StructureTypeClass, TypeClass.EnumerationTypeClass):
        return len(getattr(ty, "members", ()))
    return 0


def _rpc_list_types(params):
    wait_analysis()
    bv = _bv()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(2000, int(params.get("limit") or 200)))
    rx = _regex(params.get("filter"))

    entries = []
    for qname, ty in bv.types.items():
        name = str(qname)
        if rx is None or rx.search(name):
            entries.append((name, ty))
    entries.sort(key=lambda pair: pair[0].lower())
    total = len(entries)

    items = [
        {
            "name": name,
            "kind": _type_kind(ty),
            "size": int(getattr(ty, "width", 0) or 0),
            "align": int(getattr(ty, "alignment", 0) or 0),
            "member_count": int(_type_member_count(ty)),
        }
        for name, ty in entries[offset : offset + limit]
    ]
    return {"total": total, "offset": offset, "items": items}


def _format_type_c_decl(bv, name, ty):
    """Render a readable C declaration for a Binary Ninja Type."""
    try:
        if hasattr(ty, "get_lines"):
            lines = ty.get_lines(bv, name)
            if lines:
                return "\n".join(str(line) for line in lines)
    except Exception:
        pass
    kind = _type_kind(ty)
    if kind in ("struct", "union"):
        body = []
        for m in getattr(ty, "members", ()):
            m_name = m.name or f"field_{m.offset:x}"
            body.append(f"    {m.type} {m_name}; // +0x{m.offset:x}")
        return f"{kind} {name} {{\n" + "\n".join(body) + "\n};"
    if kind == "enum":
        body = [f"    {m.name} = 0x{m.value:x}," for m in getattr(ty, "members", ())]
        return f"enum {name} {{\n" + "\n".join(body) + "\n};"
    return f"typedef {ty} {name};"


def _rpc_type_detail(params):
    wait_analysis()
    bv = _bv()
    name = params["name"]
    ty = bv.get_type_by_name(name)
    if ty is None:
        ty = bv.types.get(name)
    if ty is None:
        raise LookupError(f"unknown type: {name}")

    # Resolve NamedTypeReference to inspect underlying members when possible.
    resolved = ty
    if ty.type_class == TypeClass.NamedTypeReferenceClass:
        target = None
        if getattr(ty, "type_id", None):
            target = bv.get_type_by_id(ty.type_id)
        if target is None and getattr(ty, "name", None):
            target = bv.get_type_by_name(str(ty.name))
        if target is not None:
            resolved = target

    kind = _type_kind(ty)
    members = []
    if resolved.type_class == TypeClass.StructureTypeClass:
        for m in getattr(resolved, "members", ()):
            m_ty = m.type
            members.append(
                {
                    "offset": int(m.offset),
                    "name": m.name or f"field_{m.offset:x}",
                    "ty": str(m_ty) if m_ty is not None else "",
                    "size": int(getattr(m_ty, "width", 0) or 0),
                }
            )
    elif resolved.type_class == TypeClass.EnumerationTypeClass:
        width = int(getattr(resolved, "width", 0) or 0)
        for m in getattr(resolved, "members", ()):
            members.append(
                {
                    "offset": int(m.value),
                    "name": m.name,
                    "ty": "",
                    "size": width,
                }
            )

    return {
        "name": str(name),
        "kind": kind,
        "size": int(getattr(resolved, "width", 0) or 0),
        "align": int(getattr(resolved, "alignment", 0) or 0),
        "c_decl": _format_type_c_decl(bv, str(name), ty),
        "members": members,
    }


# ---------------------------------------------------------------------------
# Xrefs, ReadBytes, EaInfo, Search, PatchedBytes RPCs
# ---------------------------------------------------------------------------


def _rpc_xrefs(params):
    wait_analysis()
    bv = _bv()
    ea = resolve(params["ea"])

    to_entries = []
    seen_to = set()
    for ref in _code_refs(bv, ea):
        f = ref.function
        kind = "call" if (f is not None and _is_call(f, ref.address, ref.arch)) else "jump"
        key = (ref.address, kind)
        if key in seen_to:
            continue
        seen_to.add(key)
        entry = {
            "ea": int(ref.address),
            "kind": kind,
            "preview": _single_ea_preview(bv, ref.address),
        }
        if f is not None:
            entry["func"] = f.name
        to_entries.append(entry)

    for source in bv.get_data_refs(ea):
        key = (source, "data")
        if key in seen_to:
            continue
        seen_to.add(key)
        entry = {
            "ea": int(source),
            "kind": "data",
            "preview": _single_ea_preview(bv, source),
        }
        fname = _func_name(source)
        if fname:
            entry["func"] = fname
        to_entries.append(entry)
    to_entries.sort(key=lambda e: e["ea"])

    from_entries = []
    seen_from = set()
    f = bv.get_function_at(ea)
    if f is not None:
        sources = [(source, f, arch) for source, arch in _instructions(f)]
    else:
        owner = _function_containing(ea)
        blocks = _blocks(owner) if owner is not None else ()
        sources = [(ea, owner, next((blk.arch for blk in blocks if blk.start <= ea < blk.end), None))]

    for source, owner, arch in sources:
        if owner is not None:
            targets = bv.get_code_refs_from(source, owner, arch)
            kind = "call" if (targets and _is_call(owner, source, arch)) else "jump"
            for target in targets:
                key = (target, kind)
                if key in seen_from:
                    continue
                seen_from.add(key)
                entry = {
                    "ea": int(target),
                    "kind": kind,
                    "preview": _single_ea_preview(bv, target),
                }
                fname = _func_name(target)
                if fname:
                    entry["func"] = fname
                from_entries.append(entry)
        for target in bv.get_data_refs_from(source):
            key = (target, "data")
            if key in seen_from:
                continue
            seen_from.add(key)
            entry = {
                "ea": int(target),
                "kind": "data",
                "preview": _single_ea_preview(bv, target),
            }
            fname = _func_name(target)
            if fname:
                entry["func"] = fname
            from_entries.append(entry)

    return {
        "ea": int(ea),
        "name": name_of(ea),
        "to": to_entries,
        "from": from_entries,
    }


def _rpc_read_bytes(params):
    bv = _bv()
    ea = resolve(params["ea"]) if isinstance(params.get("ea"), str) else int(params["ea"])
    size = max(0, min(1_048_576, int(params.get("size") or 0)))
    data = bv.read(ea, size) if size > 0 else b""
    out = {
        "ea": int(ea),
        "bytes": list(data),
    }
    fo = _file_offset_at(bv, ea)
    if fo is not None:
        out["file_offset"] = fo
    return out


def _rpc_ea_info(params):
    wait_analysis()
    bv = _bv()
    ea = resolve(params["ea"]) if isinstance(params.get("ea"), str) else int(params["ea"])
    owner = _function_containing(ea)
    name = _name_at(ea)
    dem = _demangled_at(bv, ea, name)

    ty_str = None
    if owner is not None and owner.start == ea:
        ty_str = _prototype(owner)
    else:
        dv = bv.get_data_var_at(ea)
        if dv is not None and dv.type is not None:
            ty_str = str(dv.type)

    cmt = None
    if owner is not None:
        cmt = owner.get_comment_at(ea) or (owner.comment if owner.start == ea else None) or None
    if not cmt:
        cmt = bv.get_comment_at(ea) or None

    out = {
        "ea": int(ea),
        "seg": _seg_name_at(bv, ea),
        "raw_bytes": list(bv.read(ea, 16)),
    }
    fo = _file_offset_at(bv, ea)
    if fo is not None:
        out["file_offset"] = fo
    if name:
        out["name"] = name
    if dem:
        out["demangled"] = dem
    if owner is not None:
        out["func_name"] = owner.name
        out["func_ea"] = int(owner.start)
    if ty_str:
        out["ty"] = ty_str
    if cmt:
        out["comment"] = cmt
    return out


def _compile_byte_pattern(query):
    parts = query.strip().split()
    if not parts:
        raise ValueError("empty byte search pattern")
    rx_parts = []
    for part in parts:
        if part in ("?", "??"):
            rx_parts.append(b".")
        elif len(part) == 2:
            val = int(part, 16)
            rx_parts.append(re.escape(bytes([val])))
        else:
            # Allow contiguous hex string without spaces (e.g. "4889e5").
            cleaned = part.lower().removeprefix("0x")
            if len(cleaned) % 2 != 0:
                raise ValueError(f"invalid hex byte token: {part}")
            for i in range(0, len(cleaned), 2):
                pair = cleaned[i : i + 2]
                if pair == "??":
                    rx_parts.append(b".")
                else:
                    rx_parts.append(re.escape(bytes([int(pair, 16)])))
    return re.compile(b"".join(rx_parts), re.DOTALL)


def _rpc_search(params):
    wait_analysis()
    bv = _bv()
    kind = (params.get("kind") or "text").lower()
    query = (params.get("query") or "").strip()
    limit = max(1, min(2000, int(params.get("limit") or 200)))
    if not query:
        return []

    hits = []
    seen = set()

    def add_hit(ea, context, preview):
        if ea in seen:
            return
        seen.add(ea)
        hits.append({"ea": int(ea), "context": context, "preview": preview})

    if kind == "bytes":
        pat = _compile_byte_pattern(query)
        for seg in sorted(bv.segments, key=lambda s: s.start):
            if seg.end <= seg.start:
                continue
            data = bv.read(seg.start, seg.end - seg.start)
            for m in pat.finditer(data):
                ea = seg.start + m.start()
                ctx = _func_name(ea) or _seg_name_at(bv, ea)
                snippet = " ".join(f"{b:02x}" for b in data[m.start() : m.start() + 16])
                add_hit(ea, ctx, snippet)
                if len(hits) >= limit:
                    return hits
        return hits

    if kind == "immediate":
        try:
            target_val = int(query, 0)
        except ValueError:
            raise ValueError(f"invalid immediate value: {query}") from None
        mask64 = target_val & 0xFFFFFFFFFFFFFFFF
        for f in _funcs():
            for block in _blocks(f):
                ea = block.start
                for tokens, length in block:
                    for tok in tokens:
                        tname = getattr(tok.type, "name", "")
                        if tname in ("IntegerToken", "PossibleAddressToken", "CodeRelativeAddressToken"):
                            v = getattr(tok, "value", None)
                            if isinstance(v, int) and (v == target_val or (v & 0xFFFFFFFFFFFFFFFF) == mask64):
                                text = "".join(str(t.text) for t in tokens).strip()
                                add_hit(ea, f.name, text)
                                if len(hits) >= limit:
                                    return hits
                                break
                    ea += length
        return hits

    # Default: text/regex search across symbols, strings, comments, and disassembly.
    rx = _regex(query)
    for sym in bv.get_symbols():
        if rx.search(sym.name):
            add_hit(sym.address, _func_name(sym.address) or _seg_name_at(bv, sym.address), sym.name)
            if len(hits) >= limit:
                return hits

    for s in _strings():
        val = s.value
        if rx.search(val):
            add_hit(s.start, _seg_name_at(bv, s.start), json.dumps(val[:120], ensure_ascii=False))
            if len(hits) >= limit:
                return hits

    for ea, cmt in getattr(bv, "address_comments", {}).items():
        if cmt and rx.search(cmt):
            add_hit(ea, _func_name(ea) or _seg_name_at(bv, ea), f"; {cmt}")
            if len(hits) >= limit:
                return hits

    for f in _funcs():
        if rx.search(f.name):
            add_hit(f.start, f.name, _prototype(f))
            if len(hits) >= limit:
                return hits
        for ea, cmt in f.comments.items():
            if cmt and rx.search(cmt):
                add_hit(ea, f.name, f"; {cmt}")
                if len(hits) >= limit:
                    return hits
        for block in _blocks(f):
            ea = block.start
            for tokens, length in block:
                text = "".join(str(t.text) for t in tokens).strip()
                if rx.search(text):
                    add_hit(ea, f.name, text)
                    if len(hits) >= limit:
                        return hits
                ea += length

    return hits


def _rpc_patched_bytes(params):
    bv = _bv()
    out = {}

    orig = _original_contents(bv)
    raw = bv.file.raw
    if orig is not None and raw is not None:
        cur = raw.read(0, raw.length)
        n = min(len(orig), len(cur))
        if cur[:n] != orig[:n]:
            for seg in sorted(bv.segments, key=lambda s: s.start):
                if seg.data_length <= 0:
                    continue
                fo = seg.data_offset
                fl = min(seg.data_length, max(0, n - fo))
                if fl <= 0:
                    continue
                if cur[fo : fo + fl] != orig[fo : fo + fl]:
                    for i in range(fl):
                        if cur[fo + i] != orig[fo + i]:
                            ea = seg.start + i
                            out[ea] = (orig[fo + i], cur[fo + i])

    for ea, orig_b in _SESSION_PATCHES.items():
        cur_bytes = bv.read(ea, 1)
        if cur_bytes and cur_bytes[0] != orig_b:
            out.setdefault(ea, (orig_b, cur_bytes[0]))

    return [
        {"ea": int(ea), "original": int(o), "patched": int(p)}
        for ea, (o, p) in sorted(out.items())
    ]


# ---------------------------------------------------------------------------
# Undo-wrapped Mutation RPCs (returning MutationResult)
# ---------------------------------------------------------------------------


def _in_undo_span(body):
    bv = _bv()
    span = None
    try:
        transport.hold()
        span = bv.begin_undo_actions()
        transport.release()
        result = body()
        transport.finish()
        bv.commit_undo_actions(span)
        return result
    except BaseException:
        try:
            transport.finish()
        except KeyboardInterrupt:
            pass
        if span is not None:
            bv.revert_undo_actions(span)
        raise


def _mutation(apply):
    def handler(params):
        wait_analysis()
        return _in_undo_span(lambda: apply(params))

    return handler


def _mut_rename(params):
    ea = resolve(params["target"])
    new_name = params["name"]
    res = rename(ea, new_name)
    return {
        "ea": int(ea),
        "summary": f"Renamed {res['old'] or _hex(ea)} to {res['new']}",
        "invalidated": ["disasm", "cfg", "pseudo", "functions", "tables"],
    }


def _mut_rename_lvar(params):
    bv = _bv()
    f = func(params["func_ea"])
    old_name = params["old_name"]
    new_name = params["new_name"]
    target_var = None
    for v in list(f.parameter_vars) + list(getattr(f, "vars", ())):
        if v.name == old_name:
            target_var = v
            break
    if target_var is None:
        raise LookupError(f"local variable {old_name!r} not found in {f.name}")
    f.create_user_var(target_var, target_var.type, new_name)
    _wait_analysis(bv)
    return {
        "ea": int(f.start),
        "summary": f"Renamed variable {old_name} to {new_name} in {f.name}",
        "invalidated": ["pseudo", "disasm"],
    }


def _mut_comment(params):
    ea = resolve(params["ea"]) if isinstance(params.get("ea"), str) else int(params["ea"])
    text = params.get("text") or ""
    comment(ea, text, repeatable=bool(params.get("repeatable")))
    action = "Set" if text else "Cleared"
    return {
        "ea": int(ea),
        "summary": f"{action} comment at {_hex(ea)}",
        "invalidated": ["disasm", "cfg", "pseudo"],
    }


def _mut_set_type(params):
    ea = resolve(params["target"])
    res = set_type(ea, params["decl"])
    return {
        "ea": int(ea),
        "summary": f"Applied type {res['type']} at {_hex(ea)}",
        "invalidated": ["disasm", "cfg", "pseudo", "functions", "types"],
    }


def _mut_upsert_type(params):
    bv = _bv()
    decl = (params.get("decl") or "").strip()
    if not decl:
        raise ValueError("empty type declaration")
    defined = []
    parsed = bv.parse_types_from_string(decl)
    for tname, ty in parsed.types.items():
        bv.define_user_type(tname, ty)
        defined.append(str(tname))
    if not defined:
        ty, tname = bv.parse_type_string(decl.rstrip(";"))
        if not tname:
            raise ValueError("type declaration must include a type name")
        bv.define_user_type(tname, ty)
        defined.append(str(tname))
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": None,
        "summary": f"Defined type(s): {', '.join(defined)}",
        "invalidated": ["types", "disasm", "pseudo"],
    }


def _mut_delete_type(params):
    bv = _bv()
    name = params["name"]
    if bv.get_type_by_name(name) is None and name not in bv.types:
        raise LookupError(f"unknown type: {name}")
    bv.undefine_user_type(name)
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": None,
        "summary": f"Deleted type {name}",
        "invalidated": ["types", "disasm", "pseudo"],
    }


def _mut_make_code(params):
    bv = _bv()
    ea = resolve(params["ea"])
    if bv.get_data_var_at(ea) is not None:
        bv.undefine_user_data_var(ea)
    if _function_containing(ea) is None:
        bv.create_user_function(ea)
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": int(ea),
        "summary": f"Defined code at {_hex(ea)}",
        "invalidated": ["disasm", "cfg", "functions", "nav_band"],
    }


def _mut_make_data(params):
    bv = _bv()
    ea = resolve(params["ea"])
    size = int(params.get("size") or 1)
    if size in (1, 2, 4, 8):
        ty = Type.int(size, False)
    else:
        ty = Type.array(Type.int(1, False), max(1, size))
    if bv.define_user_data_var(ea, ty) is None:
        raise ValueError(f"cannot define {size}-byte data at {_hex(ea)}")
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": int(ea),
        "summary": f"Defined {size}-byte data at {_hex(ea)}",
        "invalidated": ["disasm", "nav_band"],
    }


def _mut_make_string(params):
    bv = _bv()
    ea = resolve(params["ea"])
    buf = bv.read(ea, 4096)
    if not buf:
        raise ValueError(f"cannot read bytes at {_hex(ea)}")
    nul = buf.find(0)
    length = (nul + 1) if nul >= 0 else min(len(buf), 64)
    ty = Type.array(Type.char(), max(1, length))
    if bv.define_user_data_var(ea, ty) is None:
        raise ValueError(f"cannot define string at {_hex(ea)}")
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": int(ea),
        "summary": f"Defined {length}-byte string at {_hex(ea)}",
        "invalidated": ["disasm", "strings", "nav_band"],
    }


def _mut_make_array(params):
    bv = _bv()
    ea = resolve(params["ea"])
    count = max(1, int(params.get("count") or 1))
    dv = bv.get_data_var_at(ea)
    if dv is not None and dv.type is not None:
        if dv.type.type_class == TypeClass.ArrayTypeClass and dv.type.element_type is not None:
            elem_ty = dv.type.element_type
        else:
            elem_ty = dv.type
    else:
        elem_ty = Type.int(1, False)
    if bv.define_user_data_var(ea, Type.array(elem_ty, count)) is None:
        raise ValueError(f"cannot define array at {_hex(ea)}")
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": int(ea),
        "summary": f"Defined {elem_ty}[{count}] at {_hex(ea)}",
        "invalidated": ["disasm", "nav_band"],
    }


def _mut_undefine(params):
    bv = _bv()
    ea = resolve(params["ea"])
    f = bv.get_function_at(ea)
    if f is not None:
        bv.remove_user_function(f)
        if bv.get_function_at(ea) is not None:
            bv.remove_function(f)
    if bv.get_data_var_at(ea) is not None:
        bv.undefine_user_data_var(ea)
        if bv.get_data_var_at(ea) is not None:
            bv.undefine_data_var(ea)
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": int(ea),
        "summary": f"Undefined item at {_hex(ea)}",
        "invalidated": ["disasm", "cfg", "functions", "strings", "nav_band"],
    }


def _mut_make_function(params):
    target = params["ea"] if "ea" in params else params["target"]
    ea = resolve(target)
    res = make_function(ea)
    return {
        "ea": int(ea),
        "summary": f"Created function {res['name']} at {_hex(ea)}",
        "invalidated": ["disasm", "cfg", "functions", "nav_band"],
    }


_OPERAND_REPR_MAP = {
    "hex": IntegerDisplayType.UnsignedHexadecimalDisplayType,
    "decimal": IntegerDisplayType.SignedDecimalDisplayType,
    "char": IntegerDisplayType.CharacterConstantDisplayType,
    "binary": IntegerDisplayType.UnsignedBinaryDisplayType,
    "offset": IntegerDisplayType.PointerDisplayType,
    "negate": IntegerDisplayType.SignedHexadecimalDisplayType,
    "invert": IntegerDisplayType.UnsignedHexadecimalDisplayType,
}


def _mut_set_operand_repr(params):
    bv = _bv()
    ea = resolve(params["ea"])
    op_index = int(params.get("op_index") or 0)
    repr_name = (params.get("repr") or "hex").lower()
    disp_type = _OPERAND_REPR_MAP.get(repr_name)
    if disp_type is None:
        raise ValueError(f"unsupported operand representation: {repr_name}")
    owner = _function_containing(ea)
    if owner is None:
        raise LookupError(f"no function containing {_hex(ea)}")

    # Find integer operand value at ea for op_index.
    arch = owner.arch or bv.arch
    val = None
    if arch is not None:
        raw = bv.read(ea, arch.max_instr_length)
        res = arch.get_instruction_text(raw, ea) if raw else None
        if res is not None and res[0]:
            int_tokens = [
                t
                for t in res[0]
                if getattr(t.type, "name", "") in ("IntegerToken", "PossibleAddressToken", "CodeRelativeAddressToken")
            ]
            if 0 <= op_index < len(int_tokens):
                val = int_tokens[op_index].value
            elif int_tokens:
                val = int_tokens[0].value
    if val is None:
        raise ValueError(f"no integer operand found at {_hex(ea)} (operand {op_index})")
    owner.set_int_display_type(ea, val, op_index, disp_type)
    _wait_analysis(bv)
    return {
        "ea": int(ea),
        "summary": f"Set operand {op_index} representation to {repr_name} at {_hex(ea)}",
        "invalidated": ["disasm", "cfg", "pseudo"],
    }


def _mut_patch_bytes(params):
    bv = _bv()
    ea = resolve(params["ea"])
    raw_list = params.get("bytes") or []
    patch = bytes(int(b) & 0xFF for b in raw_list)
    if not patch:
        raise ValueError("empty patch bytes")
    before = bv.read(ea, len(patch))
    if len(before) < len(patch):
        raise ValueError(f"cannot read {len(patch)} bytes at {_hex(ea)}")
    for i, orig_b in enumerate(before):
        _SESSION_PATCHES.setdefault(ea + i, orig_b)
    written = bv.write(ea, patch)
    if written != len(patch):
        raise ValueError(f"only patched {written}/{len(patch)} bytes at {_hex(ea)}")
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": int(ea),
        "summary": f"Patched {len(patch)} byte(s) at {_hex(ea)}",
        "invalidated": ["disasm", "cfg", "pseudo", "bytes", "nav_band"],
    }


def _rpc_undo(params):
    bv = _bv()
    bv.undo()
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": None,
        "summary": "Undid last database action",
        "invalidated": ["all"],
    }


def _rpc_redo(params):
    bv = _bv()
    bv.redo()
    _wait_analysis(bv)
    _invalidate_linear()
    return {
        "ea": None,
        "summary": "Redid database action",
        "invalidated": ["all"],
    }


# ---------------------------------------------------------------------------
# Lifecycle, Open, Status, Exec, Save, Close
# ---------------------------------------------------------------------------


def _load(path):
    try:
        bv = binaryninja.load(path, update_analysis=False)
    except Exception as e:
        raise RuntimeError(f"Binary Ninja cannot open {path}: {e}") from None
    if bv is None:
        raise RuntimeError(f"Binary Ninja cannot open {path}")
    return bv


def _create_database(binary, database):
    part = database + ".part"
    bv = _load(binary)
    try:
        try:
            _wait_analysis(bv)
            if not bv.create_database(part):
                raise RuntimeError(f"cannot create database {database}")
        finally:
            bv.file.close()
        os.replace(part, database)
    except BaseException:
        try:
            os.unlink(part)
        except OSError:
            pass
        raise


def _binary_meta():
    bv = _bv()
    core_ver = ""
    try:
        core_ver = str(binaryninja.core_version() or "").strip()
    except Exception:
        pass
    backend_label = f"Binary Ninja {core_ver}" if core_ver else "Binary Ninja"
    return {
        "backend": "binja",
        "backend_label": backend_label,
        "module": _module(),
        "format": bv.view_type or "Raw",
        "arch": _normalize_arch(_arch()),
        "bitness": int(bv.address_size * 8 if bv.address_size else 64),
        "endian": "big" if bv.endianness == Endianness.BigEndian else "little",
        "base_ea": int(bv.start),
        "min_ea": int(bv.start),
        "max_ea": int(bv.end),
        "entry_ea": int(bv.entry_point),
        "db_path": _DATABASE_PATH,
        "sha256": _sha256(),
        "capabilities": {
            "decompiler": True,
            "il_levels": ["hlil", "mlil", "llil"],
            "undo": True,
            "patch_bytes": True,
            "edit_types": True,
            "python_repl": True,
        },
        "counts": {
            "functions": len(bv.functions),
            "strings": len(_strings()),
            "types": len(bv.types),
            "imports": len(imports()),
            "exports": len(_exports()),
            "segments": len(_segments_list()),
        },
    }


def _rpc_open(params):
    global BV, _DATABASE_PATH, _INPUT_PATH, _INPUT_DIGESTS, _EXEC_SINCE_SAVE, _ROOT_SNAPSHOT_CACHE
    if BV is not None:
        raise RuntimeError("a database is already open in this worker")
    path = params["path"]
    database = path
    if params.get("new"):
        database = path + ".bndb"
        _create_database(path, database)
    bv = _load(database)
    try:
        if database.lower().endswith(".bndb") and not bv.file.has_database:
            raise ValueError(f"{database} is not a Binary Ninja database")
        _wait_analysis(bv)
    except BaseException:
        bv.file.close()
        raise
    binary = params.get("binary")
    BV = bv
    _DATABASE_PATH = database
    _INPUT_PATH = binary if binary and binary != database else (path if params.get("new") else None)
    _INPUT_DIGESTS = None
    _EXEC_SINCE_SAVE = False
    _SESSION_PATCHES.clear()
    _ROOT_SNAPSHOT_CACHE = None
    _invalidate_linear()
    NS.clear()
    NS.update({"__name__": "__binja_exec__", "__builtins__": __builtins__, "bv": bv, "binaryninja": binaryninja})
    NS.update({h.__name__: h for h in _HELPERS})
    return _binary_meta()


def _rpc_status(params):
    if BV is None:
        return {"open": False, "dirty": False}
    bv = BV
    return {
        "open": True,
        "dirty": _dirty(),
        "db_path": _DATABASE_PATH,
        "module": _module(),
        "format": bv.view_type or "Raw",
        "arch": _normalize_arch(_arch()),
        "bitness": int(bv.address_size * 8 if bv.address_size else 64),
    }


def _rpc_exec(params):
    global _EXEC_SINCE_SAVE
    _bv()
    _EXEC_SINCE_SAVE = True
    code = params.get("code") or ""
    buf = io.StringIO()
    value = None
    error = None

    def run():
        wait_analysis()
        tree = ast.parse(code, _EXEC_FILE, "exec")
        last = None
        if tree.body and isinstance(tree.body[-1], ast.Expr):
            last = ast.Expression(tree.body.pop().value)
        sys.stdout = sys.stderr = buf
        if tree.body:
            exec(compile(tree, _EXEC_FILE, "exec"), NS)
        if last is not None:
            v = eval(compile(last, _EXEC_FILE, "eval"), NS)
            if v is not None:
                return repr(v)
        return None

    streams = sys.stdout, sys.stderr
    try:
        value = _in_undo_span(run)
    except KeyboardInterrupt:
        error = "KeyboardInterrupt: interrupted (timeout or cancel)"
    except BaseException:
        error = traceback.format_exc()
    finally:
        sys.stdout, sys.stderr = streams

    if error is None:
        _invalidate_linear()

    out = {
        "output": buf.getvalue(),
        "invalidated": ["all"] if error is None else [],
    }
    if value is not None:
        out["value"] = value
    if error is not None:
        out["error"] = error
    return out


def _rpc_save(params):
    global _EXEC_SINCE_SAVE
    bv = _bv()
    if bv.file.has_database:
        if not bv.save_auto_snapshot():
            raise RuntimeError(f"cannot save {_DATABASE_PATH}")
    elif _DATABASE_PATH:
        target = _DATABASE_PATH if _DATABASE_PATH.lower().endswith(".bndb") else (_DATABASE_PATH + ".bndb")
        if not bv.create_database(target):
            raise RuntimeError(f"cannot save {target}")
    _EXEC_SINCE_SAVE = False
    return {"path": _DATABASE_PATH or "", "idb": _DATABASE_PATH or ""}


def _close(save):
    global BV
    bv, BV = BV, None
    NS.clear()
    _invalidate_linear()
    if bv is None:
        return
    try:
        changed = _EXEC_SINCE_SAVE or bv.file.modified or bv.file.analysis_changed
        if save and changed and bv.file.has_database and not bv.save_auto_snapshot():
            raise RuntimeError(f"cannot save {_DATABASE_PATH}")
    finally:
        bv.file.close()


def _dirty():
    return BV is not None and bool(_EXEC_SINCE_SAVE or BV.file.modified or BV.file.analysis_changed)


_METHODS = {
    "open": _rpc_open,
    "status": _rpc_status,
    "nav_band": _rpc_nav_band,
    "linear_metrics": _rpc_linear_metrics,
    "linear_slice": _rpc_linear_slice,
    "linear_locate": _rpc_linear_locate,
    "cfg": _rpc_cfg,
    "call_graph": _rpc_call_graph,
    "decompile": _rpc_decompile,
    "list_functions": _rpc_list_functions,
    "list_strings": _rpc_list_strings,
    "list_imports": _rpc_list_imports,
    "list_exports": _rpc_list_exports,
    "list_segments": _rpc_list_segments,
    "list_types": _rpc_list_types,
    "type_detail": _rpc_type_detail,
    "xrefs": _rpc_xrefs,
    "read_bytes": _rpc_read_bytes,
    "ea_info": _rpc_ea_info,
    "search": _rpc_search,
    "patched_bytes": _rpc_patched_bytes,
    "rename": _mutation(_mut_rename),
    "rename_lvar": _mutation(_mut_rename_lvar),
    "comment": _mutation(_mut_comment),
    "set_type": _mutation(_mut_set_type),
    "upsert_type": _mutation(_mut_upsert_type),
    "delete_type": _mutation(_mut_delete_type),
    "make_code": _mutation(_mut_make_code),
    "make_data": _mutation(_mut_make_data),
    "make_string": _mutation(_mut_make_string),
    "make_array": _mutation(_mut_make_array),
    "undefine": _mutation(_mut_undefine),
    "make_function": _mutation(_mut_make_function),
    "set_operand_repr": _mutation(_mut_set_operand_repr),
    "patch_bytes": _mutation(_mut_patch_bytes),
    "undo": _rpc_undo,
    "redo": _rpc_redo,
    "exec": _rpc_exec,
    "save": _rpc_save,
}


if __name__ == "__main__":
    transport.serve(_METHODS, _close, dirty=_dirty)
