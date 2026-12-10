"""Tern / omp IDA Pro worker: drives one idalib database over the NDJSON v2 socket protocol.

Launched as `ida_worker.py --socket PATH` (Unix socket) or `ida_worker.py --port-file PATH`
(loopback TCP; the bound port is written atomically to PATH). The supervisor connects, sends
`{"token": $OMP_DISASM_WORKER_TOKEN}` as its first line, then speaks:

Request:  {"id": int, "method": str, "params": dict}
Response: {"id", "ok": true, "result", "dirty": bool} | {"id", "ok": false, "error": {"type", "message"}}

A dropped connection does not close the database: the supervisor reconnects after a restart.
With no connection for `_ORPHAN_S` the worker saves and exits.
"""

import _thread
import ast
import bisect
import io
import json
import os
import queue
import re
import signal
import socket
import sys
import threading
import time
import traceback
import warnings
from contextlib import redirect_stderr, redirect_stdout


def _listen():
    """Bind the protocol listener before the slow idalib import so the supervisor can connect at once."""
    args = sys.argv[1:]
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
        with open(tmp, "w", encoding="utf-8") as f:
            f.write(str(sock.getsockname()[1]))
        os.replace(tmp, args[1])
        return sock
    raise SystemExit("usage: ida_worker.py --socket PATH | --port-file PATH")


_TOKEN = os.environ.pop("OMP_DISASM_WORKER_TOKEN", "")
_listener = _listen()
# Set by SIGTERM: the main loop saves and exits once the running request (if any) finishes.
_terminate = False


def _on_sigterm(signum, frame):
    global _terminate
    _terminate = True


import idapro  # noqa: E402,F401  (loads libidalib before any ida_* module)


def _arm_sigint():
    # idalib resets SIGINT to SIG_DFL on load and again on kernel (re)initialisation (database
    # open, auto-analysis, Hex-Rays init, first decompile). Re-assert Python's handler so the
    # supervisor's timeout/abort SIGINT raises KeyboardInterrupt instead of killing the worker.
    if signal.getsignal(signal.SIGINT) is not signal.default_int_handler:
        signal.signal(signal.SIGINT, signal.default_int_handler)
    # SIGTERM must not kill the worker mid-request or mid-save: it only asks the main loop to
    # save and exit at the next request boundary.
    if signal.getsignal(signal.SIGTERM) is not _on_sigterm:
        signal.signal(signal.SIGTERM, _on_sigterm)


_arm_sigint()
import ida_auto  # noqa: E402
import ida_bytes  # noqa: E402
import ida_domain  # noqa: E402
import ida_entry  # noqa: E402
import ida_funcs  # noqa: E402
import ida_gdl  # noqa: E402
import ida_hexrays  # noqa: E402
import ida_ida  # noqa: E402
import ida_idaapi  # noqa: E402
import ida_idp  # noqa: E402
import ida_lines  # noqa: E402
import ida_loader  # noqa: E402
import ida_nalt  # noqa: E402
import ida_name  # noqa: E402
import ida_offset  # noqa: E402
import ida_pro  # noqa: E402
import ida_search  # noqa: E402
import ida_segment  # noqa: E402
import ida_typeinf  # noqa: E402
import ida_ua  # noqa: E402
import ida_xref  # noqa: E402
import idautils  # noqa: E402
from ida_domain import Database  # noqa: E402
from ida_domain.database import IdaCommandOptions  # noqa: E402
from ida_domain.xrefs import XrefType  # noqa: E402

try:
    import ida_kernwin  # noqa: E402
except ImportError:
    ida_kernwin = None

try:
    import ida_undo  # noqa: E402
except ImportError:
    ida_undo = None

DB = None
NS = {}
_HAS_HEXRAYS = False

_EXEC_FILE = "<ida-exec>"
_NS_MODULES = (
    ida_bytes,
    ida_funcs,
    ida_name,
    ida_typeinf,
    ida_hexrays,
    ida_segment,
    ida_xref,
    ida_ua,
    ida_nalt,
    ida_auto,
    ida_lines,
    ida_loader,
    ida_gdl,
    ida_offset,
    ida_search,
    idautils,
)

# IDA 9.5 deprecated the func_t/segment_t pointer APIs (the first call of each prints a
# DeprecationWarning into exec output) for ea-based ones that older IDA lacks; bind once here.
if ida_pro.IDA_SDK_VERSION >= 950:
    _Func = ida_funcs.func_entry_info_t

    def _get_func(ea):
        info = _Func()
        return info if ida_funcs.get_func_entry_info(info, ea) else None

    def _getn_func(n):
        info = _Func()
        return info if ida_funcs.get_func_entry_info_by_num(info, n) else None

    _set_func_cmt = ida_funcs.set_func_cmt_ea

    def _seg_bitness_val(info):
        b = getattr(info, "bitness", None)
        if callable(b):
            b = b()
        if b == 0:
            return 16
        if b == 1:
            return 32
        if b == 2:
            return 64
        if b in (16, 32, 64):
            return int(b)
        return int(DB.bitness) if DB is not None else 64

    def _segments_full():
        """(name, start_ea, end_ea, perm, class, bitness) per segment."""
        info = ida_segment.segment_info_t()
        for n in range(ida_segment.get_segm_qty()):
            if ida_segment.get_segment_info_by_num(info, n):
                ea = info.start_ea
                yield (
                    ida_segment.get_segment_name(ea) or "",
                    int(ea),
                    int(info.end_ea),
                    int(info.get_perm()),
                    ida_segment.get_segment_class(ea) or "",
                    _seg_bitness_val(info),
                )

    def _seg_name_at(ea):
        return ida_segment.get_segment_name(ea) or ""

else:
    _Func = ida_funcs.func_t
    _get_func = ida_funcs.get_func
    _getn_func = ida_funcs.getn_func

    def _set_func_cmt(ea, cmt, repeatable):
        f = ida_funcs.get_func(ea)
        return f is not None and ida_funcs.set_func_cmt(f, cmt, repeatable)

    def _seg_bitness_val(s):
        b = getattr(s, "bitness", None)
        if b == 0:
            return 16
        if b == 1:
            return 32
        if b == 2:
            return 64
        if b in (16, 32, 64):
            return int(b)
        return int(DB.bitness) if DB is not None else 64

    def _segments_full():
        """(name, start_ea, end_ea, perm, class, bitness) per segment."""
        for n in range(ida_segment.get_segm_qty()):
            s = ida_segment.getnseg(n)
            if s is not None:
                yield (
                    ida_segment.get_segm_name(s) or "",
                    int(s.start_ea),
                    int(s.end_ea),
                    int(s.perm),
                    ida_segment.get_segm_class(s) or "",
                    _seg_bitness_val(s),
                )

    def _seg_name_at(ea):
        s = ida_segment.getseg(ea)
        return (ida_segment.get_segm_name(s) or "") if s is not None else ""


def _segments():
    """(name, start_ea, end_ea, perm, class) per segment."""
    for name, start_ea, end_ea, perm, sclass, _bitness in _segments_full():
        yield name, start_ea, end_ea, perm, sclass


# ---------------------------------------------------------------------------
# Caches (invalidated on IDB mutations)
# ---------------------------------------------------------------------------

_LINEAR_INDEX = None  # Cached _LinearIndex instance
_PATCHED_EAS = None  # Cached set[int] of patched EAs


def _invalidate_caches():
    global _LINEAR_INDEX, _PATCHED_EAS
    _LINEAR_INDEX = None
    _PATCHED_EAS = None


def _invalidate_linear_cache():
    global _LINEAR_INDEX
    _LINEAR_INDEX = None


def _get_patched_eas():
    global _PATCHED_EAS
    if _PATCHED_EAS is None:
        patched = set()
        db = _db()

        def _visit(ea, fpos, org_val, patch_val):
            patched.add(int(ea))
            return 0

        ida_bytes.visit_patched_bytes(db.minimum_ea, db.maximum_ea, _visit)
        _PATCHED_EAS = patched
    return _PATCHED_EAS


# ---------------------------------------------------------------------------
# Shared helpers (used by RPC handlers and preloaded into the exec namespace)
# ---------------------------------------------------------------------------


def _db():
    if DB is None:
        raise RuntimeError("no IDA database open")
    return DB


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


def _in_range(ea):
    db = _db()
    return db.minimum_ea <= ea < db.maximum_ea


def _parse_ea(value):
    """Parse an int or hex/symbol string into an EA."""
    if isinstance(value, bool):
        raise TypeError(f"invalid address: {value!r}")
    if isinstance(value, int):
        return value
    if isinstance(value, str):
        s = value.strip()
        if s[:2].lower() == "0x":
            return int(s, 16)
        try:
            return int(s, 10)
        except ValueError:
            return resolve(s)
    raise TypeError(f"invalid address: {value!r}")


def resolve(t):
    """Resolve a symbol name, "0x" address string or int ea to an ea."""
    _db()
    if isinstance(t, bool):
        raise TypeError(f"invalid target: {t!r}")
    if isinstance(t, int):
        if not _in_range(t):
            raise LookupError(f"unknown symbol or address: 0x{t:x}")
        return t
    if not isinstance(t, str):
        raise TypeError(f"invalid target: {t!r}")
    s = t.strip()
    if s[:2].lower() == "0x":
        try:
            ea = int(s, 16)
        except ValueError:
            raise LookupError(f"unknown symbol or address: {s}") from None
        if not _in_range(ea):
            raise LookupError(f"unknown symbol or address: {s}")
        return ea
    ea = ida_name.get_name_ea(ida_idaapi.BADADDR, s)
    if ea == ida_idaapi.BADADDR:
        ea = ida_name.get_name_ea(ida_idaapi.BADADDR, "_" + s)
    if ea == ida_idaapi.BADADDR:
        raise LookupError(f"unknown symbol or address: {s}")
    return int(ea)


def func(t):
    """The function containing the target (start_ea, end_ea, size()): func_entry_info_t on IDA 9.5+, func_t before."""
    if isinstance(t, _Func):
        return t
    ea = resolve(t)
    f = _get_func(ea)
    if f is None:
        raise LookupError(f"no function at 0x{ea:x}")
    return f


resolve_func = func


def name_of(ea):
    """Name at ea, or its hex address when unnamed."""
    return ida_name.get_name(ea) or _hex(ea)


def _demangle(name):
    if not name:
        return None
    flags = getattr(ida_name, "MNG_SHORT_FORM", 0)
    try:
        dem = ida_name.demangle_name(name, flags)
    except Exception:
        return None
    if dem and dem != name:
        return dem
    return None


def _func_name(ea):
    return ida_funcs.get_func_name(ea) or None


def _file_offset(ea):
    try:
        off = ida_loader.get_fileregion_offset(ea)
    except Exception:
        return None
    if off is None or off < 0:
        return None
    return int(off)


def _asm_lines(f):
    return [
        f"0x{ea:x}  {ida_lines.tag_remove(ida_lines.generate_disasm_line(ea, 0) or '')}"
        for ea in idautils.FuncItems(f.start_ea)
    ]


def asm(t):
    """Disassembly of the function containing the target."""
    return _text(_asm_lines(func(t)))


def pseudocode(t):
    """Hex-Rays pseudocode of the function; falls back to disassembly."""
    f = func(t)
    header = f"// {ida_funcs.get_func_name(f.start_ea)} @ 0x{f.start_ea:x}-0x{f.end_ea:x}"
    try:
        body = _db().pseudocode.decompile(f.start_ea).to_text()
    except Exception as e:
        _arm_sigint()
        return _text([header, f"// decompilation failed: {e}; showing disassembly", *_asm_lines(f)])
    _arm_sigint()
    return _text([header, *body])


# Ordinary-flow xrefs are filtered here: ida_domain 0.5.0's XrefsFlags.NOFLOW alone maps to XREF_ALL.
def _xrefs_to(ea):
    return (x for x in _db().xrefs.to_ea(ea) if x.type != XrefType.ORDINARY_FLOW)


def _xrefs_from(t):
    ea = resolve(t)
    f = _get_func(ea)
    sources = idautils.FuncItems(f.start_ea) if f is not None and f.start_ea == ea else (ea,)
    db = _db()
    for src in sources:
        yield from (x for x in db.xrefs.from_ea(src) if x.type != XrefType.ORDINARY_FLOW)


def _count_xrefs_to(ea):
    """Fast incoming non-flow xref count using ida_xref.xrefblk_t."""
    count = 0
    xb = ida_xref.xrefblk_t()
    ok = xb.first_to(ea, ida_xref.XREF_NOFLOW)
    while ok:
        if xb.type != ida_xref.fl_F:
            count += 1
        ok = xb.next_to()
    return count


def xrefs_to(t):
    """Cross-references to the target: [{"from", "type", "func"}]."""
    return [
        {"from": x.from_ea, "type": x.type.name, "func": _func_name(x.from_ea)}
        for x in _xrefs_to(resolve(t))
    ]


def xrefs_from(t):
    """Cross-references from the target (whole body for a function start): [{"to", "type", "func"}]."""
    return [{"to": x.to_ea, "type": x.type.name, "func": _func_name(x.to_ea)} for x in _xrefs_from(t)]


def _unique(names):
    return list(dict.fromkeys(n for n in names if n))


def callers(t):
    """Unique names of functions with code references to the target."""
    return _unique(_func_name(x.from_ea) for x in _xrefs_to(resolve(t)) if x.is_code)


def _callee_name(x, own):
    if x.is_code:
        target = _get_func(x.to_ea)
        if target is None:
            return name_of(x.to_ea) if x.is_call else None
        if target.start_ea == own.start_ea or (not x.is_call and target.start_ea != x.to_ea):
            return None
        return ida_funcs.get_func_name(target.start_ea)
    # Indirect calls through import pointers (e.g. PE `call [__imp_X]`) only carry a data xref.
    insn = ida_ua.insn_t()
    if ida_ua.decode_insn(insn, x.from_ea) and ida_idp.is_call_insn(insn):
        return name_of(x.to_ea)
    return None


def callees(t):
    """Unique names of functions called (or tail-jumped to) from the function body."""
    f = func(t)
    return _unique(_callee_name(x, f) for x in _xrefs_from(f.start_ea))


def _funcs():
    _db()
    return (f for f in map(_getn_func, range(ida_funcs.get_func_qty())) if f is not None)


def functions(pattern=None):
    """[(ea, name)] of all functions, optionally filtered by case-insensitive regex."""
    rx = _regex(pattern)
    out = []
    for f in _funcs():
        name = ida_funcs.get_func_name(f.start_ea)
        if rx is None or rx.search(name):
            out.append((f.start_ea, name))
    return out


def strings(pattern=None):
    """[(ea, text)] of all strings, optionally filtered by case-insensitive regex."""
    rx = _regex(pattern)
    out = []
    for item in _db().strings.get_all():
        raw = ida_bytes.get_strlit_contents(item.address, item.length, item.internal_type) or b""
        s = raw.decode("utf-8", "replace")
        if rx is None or rx.search(s):
            out.append((item.address, s))
    return out


def imports(pattern=None):
    """[(ea, module, name)] of all imports, regex-filtered on "module!name"."""
    rx = _regex(pattern)
    out = []
    for imp in _db().imports.get_all_imports():
        name = imp.name or f"#{imp.ordinal}"
        if rx is None or rx.search(f"{imp.module_name}!{name}"):
            out.append((imp.address, imp.module_name, name))
    return out


def read_bytes(t, size):
    """Raw bytes at the target."""
    return ida_bytes.get_bytes(resolve(t), int(size)) or b""


def hexdump(t, size=64):
    """Classic 16-bytes-per-line hex dump at the target."""
    ea = resolve(t)
    data = ida_bytes.get_bytes(ea, int(size)) or b""
    lines = []
    for off in range(0, len(data), 16):
        chunk = data[off : off + 16]
        hexpart = " ".join(f"{b:02x}" for b in chunk)
        ascii_part = "".join(chr(b) if 32 <= b < 127 else "." for b in chunk)
        lines.append(f"0x{ea + off:x}  {hexpart:<47}  |{ascii_part}|")
    return _text(lines)


def rename(t, name):
    """Rename the target; returns {"ea", "old", "new"}."""
    ea = resolve(t)
    old = ida_name.get_name(ea)
    if not ida_name.set_name(ea, name, ida_name.SN_CHECK | ida_name.SN_NOWARN):
        raise ValueError(f"rename failed at 0x{ea:x}")
    _mark_cfunc_dirty_if_needed(ea)
    return {"ea": _hex(ea), "old": old, "new": ida_name.get_name(ea)}


def comment(t, text, repeatable=False):
    """Set a (repeatable) comment at the target, and the function comment at a function start."""
    ea = resolve(t)
    rpt = bool(repeatable)
    if not ida_bytes.set_cmt(ea, text, rpt):
        raise ValueError(f"comment failed at 0x{ea:x}")
    f = _get_func(ea)
    if f is not None and f.start_ea == ea:
        _set_func_cmt(ea, text, rpt)
    return {"ea": _hex(ea)}


def set_type(t, decl):
    """Apply a C declaration to the target; returns {"ea", "type"}."""
    ea = resolve(t)
    d = decl.strip()
    if not d.endswith(";"):
        d += ";"
    tif = ida_typeinf.tinfo_t()
    parsed = ida_typeinf.parse_decl(tif, None, d, ida_typeinf.PT_SIL)
    if parsed is None or parsed is False:
        raise ValueError(f"cannot parse declaration: {decl}")
    if not ida_typeinf.apply_tinfo(ea, tif, ida_typeinf.TINFO_DEFINITE):
        raise ValueError(f"cannot apply type at 0x{ea:x}")
    _mark_cfunc_dirty_if_needed(ea)
    return {"ea": _hex(ea), "type": str(tif)}


def make_function(t):
    """Create a function at the target; returns {"ea", "name"}."""
    ea = resolve(t)
    if not ida_funcs.add_func(ea):
        raise ValueError(f"cannot create function at 0x{ea:x}")
    ida_auto.auto_wait()
    _arm_sigint()
    _invalidate_linear_cache()
    return {"ea": _hex(ea), "name": ida_funcs.get_func_name(ea)}


def help_ida():
    """One line per preloaded helper."""
    return "\n".join(
        [
            "db: ida_domain Database; modules: ida_domain, " + ", ".join(m.__name__ for m in _NS_MODULES),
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
    help_ida,
)


def _mark_cfunc_dirty_if_needed(ea):
    if _HAS_HEXRAYS:
        try:
            f = _get_func(ea)
            target_ea = f.start_ea if f is not None else ea
            ida_hexrays.mark_cfunc_dirty(target_ea)
        except Exception:
            pass


# ---------------------------------------------------------------------------
# Color-tag parser & semantic tokenizer (Disassembly + Hex-Rays Pseudocode)
# ---------------------------------------------------------------------------


def _as_char(v):
    """Convert an IDA COLOR_* int or SCOLOR_* 1-char str to a 1-char str."""
    if v is None:
        return None
    if isinstance(v, int):
        return chr(v)
    return str(v)


def _tag_char(name):
    """Look up an IDA color tag constant as a 1-char str, preferring SCOLOR_*."""
    val = getattr(ida_lines, "S" + name, None)
    if val is None:
        val = getattr(ida_lines, name, None)
    return _as_char(val)


def _strip_ctrl(text):
    """Strip any stray ASCII control bytes (< 0x20 except tab) from emitted token text."""
    if not text:
        return ""
    if all(ord(c) >= 0x20 or c == "\t" for c in text):
        return text
    return "".join(c for c in text if ord(c) >= 0x20 or c == "\t")


_C_ON = _tag_char("COLOR_ON") or "\x01"
_C_OFF = _tag_char("COLOR_OFF") or "\x02"
_C_ESC = _tag_char("COLOR_ESC") or "\x03"
_C_INV = _tag_char("COLOR_INV") or "\x04"
_C_ADDR = _tag_char("COLOR_ADDR") or "("
_C_ADDR_EXPR = _tag_char("COLOR_ADDR_EXPR")
_C_SEMSPAN = _tag_char("COLOR_SEMSPAN") or _tag_char("COLOR_GROUP")
_C_ADDR_SIZE = int(getattr(ida_lines, "COLOR_ADDR_SIZE", 16))
_C_FG_MAX = int(getattr(ida_lines, "COLOR_FG_MAX", 40))

_COLOR_TAG_BY_NAME = {}
for _name in (
    "COLOR_DEFAULT",
    "COLOR_REGCMT",
    "COLOR_RPTCMT",
    "COLOR_AUTOCMT",
    "COLOR_INSN",
    "COLOR_DATNAME",
    "COLOR_DNAME",
    "COLOR_DEMNAME",
    "COLOR_SYMBOL",
    "COLOR_CHAR",
    "COLOR_STRING",
    "COLOR_NUMBER",
    "COLOR_VOIDOP",
    "COLOR_CREF",
    "COLOR_DREF",
    "COLOR_CREFTAIL",
    "COLOR_DREFTAIL",
    "COLOR_ERROR",
    "COLOR_PREFIX",
    "COLOR_BINPREF",
    "COLOR_EXTRA",
    "COLOR_ALTOP",
    "COLOR_HIDNAME",
    "COLOR_LIBNAME",
    "COLOR_LOCNAME",
    "COLOR_CODNAME",
    "COLOR_ASMDIR",
    "COLOR_MACRO",
    "COLOR_DSTR",
    "COLOR_DCHAR",
    "COLOR_DNUM",
    "COLOR_KEYWORD",
    "COLOR_REG",
    "COLOR_IMPNAME",
    "COLOR_SEGNAME",
    "COLOR_UNKNAME",
    "COLOR_CNAME",
    "COLOR_UNAME",
    "COLOR_COLLAPSED",
    "COLOR_VAR",
    "COLOR_TYPE",
    "COLOR_NAME",
    "COLOR_ATTR",
    "COLOR_TNUM",
    "COLOR_CMT",
    "COLOR_ARGLOC",
    "COLOR_ARGNAME",
    "COLOR_PRAGMA",
):
    _ch = _tag_char(_name)
    if _ch is not None:
        _COLOR_TAG_BY_NAME[_name] = _ch

_COMMENT_COLORS = {
    _COLOR_TAG_BY_NAME[k]
    for k in ("COLOR_REGCMT", "COLOR_RPTCMT", "COLOR_AUTOCMT")
    if k in _COLOR_TAG_BY_NAME
}
_SYMBOL_REF_COLORS = {
    _COLOR_TAG_BY_NAME[k]
    for k in (
        "COLOR_DATNAME",
        "COLOR_DNAME",
        "COLOR_DEMNAME",
        "COLOR_CREF",
        "COLOR_DREF",
        "COLOR_CREFTAIL",
        "COLOR_DREFTAIL",
        "COLOR_LIBNAME",
        "COLOR_LOCNAME",
        "COLOR_CODNAME",
        "COLOR_CNAME",
        "COLOR_UNAME",
        "COLOR_UNKNAME",
        "COLOR_HIDNAME",
    )
    if k in _COLOR_TAG_BY_NAME
}
# In Hex-Rays pseudocode, COLOR_HIDNAME == COLOR_TYPE (23) and COLOR_LIBNAME (24) is used
# for local variables and `// reg` comments, so exclude them from generic symbol refs.
_PSEUDO_SYMBOL_COLORS = {
    _COLOR_TAG_BY_NAME[k]
    for k in (
        "COLOR_DATNAME",
        "COLOR_DNAME",
        "COLOR_DEMNAME",
        "COLOR_CREF",
        "COLOR_DREF",
        "COLOR_CREFTAIL",
        "COLOR_DREFTAIL",
        "COLOR_LOCNAME",
        "COLOR_CODNAME",
        "COLOR_CNAME",
        "COLOR_UNAME",
        "COLOR_UNKNAME",
    )
    if k in _COLOR_TAG_BY_NAME
}
_STRING_COLORS = {
    _COLOR_TAG_BY_NAME[k]
    for k in ("COLOR_CHAR", "COLOR_STRING", "COLOR_DSTR", "COLOR_DCHAR")
    if k in _COLOR_TAG_BY_NAME
}
_NUMBER_COLORS = {
    _COLOR_TAG_BY_NAME[k]
    for k in ("COLOR_NUMBER", "COLOR_DNUM")
    if k in _COLOR_TAG_BY_NAME
}
_DIRECTIVE_COLORS = {
    _COLOR_TAG_BY_NAME[k]
    for k in ("COLOR_ASMDIR", "COLOR_MACRO", "COLOR_SEGNAME", "COLOR_PREFIX")
    if k in _COLOR_TAG_BY_NAME
}

_ASM_BRANCH_MNEMONICS = frozenset(
    {
        "jmp", "je", "jne", "jz", "jnz", "ja", "jae", "jb", "jbe", "jg", "jge", "jl", "jle",
        "jo", "jno", "js", "jns", "jp", "jnp", "jpe", "jpo", "jc", "jnc", "jcxz", "jecxz", "jrcxz",
        "loop", "loope", "loopne", "loopz", "loopnz",
        "call", "ret", "retn", "retf", "iret", "iretd", "iretq", "syscall", "sysret", "sysenter",
        "sysexit", "int", "int3", "into", "ud2", "hlt",
        "b", "bl", "blr", "br", "bx", "blx", "cbz", "cbnz", "tbz", "tbnz", "svc", "hvc", "smc",
        "eret", "retaa", "retab", "blraa", "blrab", "braa", "brab",
        "beq", "bne", "blt", "bge", "bltu", "bgeu", "bgt", "ble", "bgtz", "blez", "bltz", "bgez",
        "jal", "jalr", "jr", "j", "ecall", "ebreak", "bal", "bctr", "bctrl", "blr", "sc",
    }
)
_ASM_MNEMONICS = frozenset(
    {
        "mov", "movzx", "movsx", "movsxd", "movabs", "movsb", "movsw", "movsd", "movsq", "movss",
        "movaps", "movups", "movdqa", "movdqu", "movq", "movd", "cmove", "cmovne", "cmovz", "cmovnz",
        "cmova", "cmovae", "cmovb", "cmovbe", "cmovg", "cmovge", "cmovl", "cmovle", "cmovs", "cmovns",
        "lea", "push", "pop", "pusha", "popa", "pushad", "popad", "pushf", "popf", "pushfq", "popfq",
        "add", "adc", "sub", "sbb", "inc", "dec", "neg", "mul", "imul", "div", "idiv",
        "and", "or", "xor", "not", "shl", "shr", "sal", "sar", "rol", "ror", "rcl", "rcr", "shld", "shrd",
        "cmp", "test", "bt", "bts", "btr", "btc", "bsf", "bsr", "bswap", "xchg", "cmpxchg", "xadd",
        "nop", "leave", "enter", "cdq", "cqo", "cdqe", "cwde", "cbw", "cwd",
        "sete", "setne", "setz", "setnz", "seta", "setae", "setb", "setbe", "setg", "setge", "setl", "setle",
        "stosb", "stosw", "stosd", "stosq", "lodsb", "lodsw", "lodsd", "lodsq", "scasb", "scasw", "scasd", "scasq",
        "cmpsb", "cmpsw", "cmpsd", "cmpsq", "rep", "repe", "repz", "repne", "repnz", "lock", "endbr64", "endbr32",
        "xorps", "xorpd", "pxor", "por", "pand", "pandn", "addss", "addsd", "subss", "subsd", "mulss", "mulsd",
        "divss", "divsd", "ucomiss", "ucomisd", "comiss", "comisd", "cvtsi2ss", "cvtsi2sd", "cvttss2si", "cvttsd2si",
        "ldr", "ldrb", "ldrh", "ldrsb", "ldrsh", "ldrsw", "ldp", "ldur", "ldxr", "ldar",
        "str", "strb", "strh", "stp", "stur", "stxr", "stlr",
        "adr", "adrp", "movz", "movk", "movn", "mvn", "madd", "msub", "udiv", "sdiv", "lsl", "lsr", "asr",
        "and", "ands", "orr", "orn", "eor", "eon", "bic", "bics", "tst", "cmn", "csel", "csinc", "csinv", "csneg",
        "cset", "csetm", "sxtw", "sxtb", "sxth", "uxtb", "uxth", "ubfm", "sbfm", "bfm", "extr", "pacibsp", "autibsp",
        "li", "la", "lw", "ld", "sw", "sd", "lb", "lbu", "lh", "lhu", "sb", "sh", "addi", "addiw", "auipc", "lui",
    }
) | _ASM_BRANCH_MNEMONICS
_ASM_DIRECTIVES = frozenset(
    {
        "db", "dw", "dd", "dq", "dt", "do", "dy", "dz", "unicode",
        "public", "extrn", "extern", "proc", "endp", "ends", "end",
        "align", "segment", "assume", "struc", "enum", "equ", "dup", "org", "include", "model",
    }
)
_ASM_KEYWORDS = frozenset(
    {
        "ptr", "byte", "word", "dword", "qword", "oword", "tbyte", "fword",
        "xmmword", "ymmword", "zmmword", "short", "near", "far", "offset",
        "large", "small", "flat", "rel", "abs",
    }
)
_ASM_REGISTERS = frozenset(
    {
        "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "rsp", "rip",
        "eax", "ebx", "ecx", "edx", "esi", "edi", "ebp", "esp", "eip",
        "ax", "bx", "cx", "dx", "si", "di", "bp", "sp", "ip",
        "al", "bl", "cl", "dl", "ah", "bh", "ch", "dh", "sil", "dil", "bpl", "spl",
        "cs", "ds", "es", "fs", "gs", "ss", "eflags", "rflags",
        "lr", "pc", "xzr", "wzr", "fp", "cpsr", "spsr", "nzcv", "sp_el0",
        "zero", "ra", "gp", "tp", "s0", "s1",
    }
    | {f"r{i}{suf}" for i in range(8, 16) for suf in ("", "d", "w", "b")}
    | {f"{p}{i}" for p in ("xmm", "ymm", "zmm") for i in range(32)}
    | {f"mm{i}" for i in range(8)}
    | {f"st{i}" for i in range(8)}
    | {f"k{i}" for i in range(8)}
    | {f"{p}{i}" for p in ("x", "w", "v", "q", "d", "s", "h", "b") for i in range(32)}
    | {f"r{i}" for i in range(16)}
    | {f"cr{i}" for i in range(16)}
    | {f"dr{i}" for i in range(8)}
    | {f"a{i}" for i in range(8)}
    | {f"t{i}" for i in range(7)}
    | {f"s{i}" for i in range(12)}
)

_C_KEYWORDS = frozenset(
    {
        "if",
        "else",
        "for",
        "while",
        "do",
        "switch",
        "case",
        "default",
        "break",
        "continue",
        "return",
        "goto",
        "sizeof",
        "struct",
        "union",
        "enum",
        "typedef",
        "const",
        "volatile",
        "static",
        "extern",
        "register",
        "inline",
        "restrict",
        "auto",
        "true",
        "false",
        "NULL",
        "nullptr",
    }
)
_C_TYPE_WORDS = frozenset(
    {
        "void",
        "bool",
        "_Bool",
        "char",
        "short",
        "int",
        "long",
        "signed",
        "unsigned",
        "float",
        "double",
        "int8_t",
        "uint8_t",
        "int16_t",
        "uint16_t",
        "int32_t",
        "uint32_t",
        "int64_t",
        "uint64_t",
        "size_t",
        "ssize_t",
        "ptrdiff_t",
        "intptr_t",
        "uintptr_t",
        "__int8",
        "__int16",
        "__int32",
        "__int64",
        "__int128",
        "_BYTE",
        "_WORD",
        "_DWORD",
        "_QWORD",
        "_OWORD",
        "BYTE",
        "WORD",
        "DWORD",
        "QWORD",
        "BOOL",
        "HANDLE",
        "PVOID",
        "LPVOID",
        "__fastcall",
        "__cdecl",
        "__stdcall",
        "__thiscall",
        "__usercall",
        "__userpurge",
        "__noreturn",
    }
)

_HEX_LIT_RE = re.compile(r"^(?:0x[0-9a-fA-F]+|[0-9][0-9a-fA-F]*[hH])$")
_PSEUDO_CHUNK_RE = re.compile(
    r'("(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|0x[0-9a-fA-F]+[uUlL]*|\b[0-9]+[uUlL]*\b|[A-Za-z_][A-Za-z0-9_]*|::|->|<<|>>|<=|>=|==|!=|&&|\|\||\s+|.)'
)
_ASM_CHUNK_RE = re.compile(
    r'("(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|0x[0-9a-fA-F]+\b|\b[0-9][0-9a-fA-F]*[hH]\b|\b[0-9]+\b|[A-Za-z_.@?$][A-Za-z0-9_.@?$]*|\s+|.)'
)
_ASM_PUNCT_CHARS = frozenset("[](),+-*:{}#!=")


def _skip_tag_header(tagged, i, default_skip=2):
    """Step over an IDA color tag header starting at `tagged[i]` using tag_skipcode."""
    try:
        skip = int(ida_lines.tag_skipcode(tagged[i:]))
        if skip >= 2:
            return skip
    except Exception:
        pass
    return default_skip


def _iter_color_spans(tagged):
    """Yield (text, color_tag, anchor_val_or_None) spans from an IDA color-tagged line."""
    if not tagged:
        return
    n = len(tagged)
    i = 0
    stack = []
    anchor = None
    buf = []
    cur_color = None
    cur_anchor = None

    def _flush():
        if buf:
            text = _strip_ctrl("".join(buf))
            buf.clear()
            if text:
                yield (text, cur_color, cur_anchor)

    while i < n:
        ch = tagged[i]
        if ch == _C_ON and i + 1 < n:
            code = tagged[i + 1]
            if code == _C_ADDR:
                yield from _flush()
                hex_start = i + 2
                hex_end = hex_start + _C_ADDR_SIZE
                raw_hex = tagged[hex_start:hex_end]
                try:
                    anchor = int(raw_hex, 16) if len(raw_hex) == _C_ADDR_SIZE else None
                except ValueError:
                    anchor = None
                i += _skip_tag_header(tagged, i, 2 + _C_ADDR_SIZE)
                continue
            if code == _C_SEMSPAN:
                yield from _flush()
                i += _skip_tag_header(tagged, i, 3)
                continue
            if code == _C_ADDR_EXPR or ord(code) >= _C_FG_MAX:
                # Non-visual structural/operand markers (COLOR_OPND1..8, COLOR_ADDR_EXPR, etc.)
                i += _skip_tag_header(tagged, i, 2)
                continue
            yield from _flush()
            stack.append(code)
            i += 2
            continue
        if ch == _C_OFF and i + 1 < n:
            code = tagged[i + 1]
            if code == _C_ADDR:
                yield from _flush()
                anchor = None
                i += 2
                continue
            if code == _C_SEMSPAN:
                yield from _flush()
                i += 2
                continue
            if code == _C_ADDR_EXPR or ord(code) >= _C_FG_MAX:
                i += 2
                continue
            yield from _flush()
            if stack and stack[-1] == code:
                stack.pop()
            elif code in stack:
                stack.remove(code)
            i += 2
            continue
        if ch == _C_ESC and i + 1 < n:
            lit = tagged[i + 1]
            if ord(lit) >= 0x20 or lit == "\t":
                active_color = stack[-1] if stack else None
                if not buf:
                    cur_color = active_color
                    cur_anchor = anchor
                elif active_color != cur_color or anchor != cur_anchor:
                    yield from _flush()
                    cur_color = active_color
                    cur_anchor = anchor
                buf.append(lit)
            i += 2
            continue
        if ch == _C_INV:
            i += 1
            continue
        if ord(ch) < 0x20 and ch != "\t":
            i += 1
            continue
        active_color = stack[-1] if stack else None
        if not buf:
            cur_color = active_color
            cur_anchor = anchor
        elif active_color != cur_color or anchor != cur_anchor:
            yield from _flush()
            cur_color = active_color
            cur_anchor = anchor
        buf.append(ch)
        i += 1
    yield from _flush()


def _resolve_symbol_target(text):
    """Best-effort symbol/address lookup for clickable disassembly/pseudocode tokens."""
    s = text.strip()
    if not s:
        return None
    if _HEX_LIT_RE.match(s):
        try:
            val = int(s[:-1], 16) if s.endswith(("h", "H")) else int(s, 16)
            if _in_range(val):
                return val
        except ValueError:
            pass
        return None
    # Strip common IDA operand prefixes like "short ", "near ptr ", "offset "
    for prefix in ("short ", "near ptr ", "far ptr ", "offset ", "cs:", "ds:", "es:", "fs:", "gs:"):
        if s.startswith(prefix):
            s = s[len(prefix) :].strip()
    ea = ida_name.get_name_ea(ida_idaapi.BADADDR, s)
    if ea != ida_idaapi.BADADDR:
        return int(ea)
    return None


def _is_branch_mnemonic(text):
    low = text.strip().lower()
    return low in _ASM_BRANCH_MNEMONICS or low.startswith("b.")


def _tokenize_disasm_plain(text, is_first_token=False, is_branch=False):
    """Smart sub-tokenizer for untagged/default disassembly text."""
    out = []
    seen_head = not is_first_token
    for m in _ASM_CHUNK_RE.finditer(text):
        part = _strip_ctrl(m.group(0))
        if not part:
            continue
        if part.isspace():
            out.append({"text": part, "kind": "plain"})
            continue
        if part[0] in ('"', "'"):
            out.append({"text": part, "kind": "string_lit"})
            seen_head = True
            continue
        if part[0].isdigit():
            target = _resolve_symbol_target(part)
            if target is not None:
                out.append({"text": part, "kind": "address", "target": target})
            else:
                out.append({"text": part, "kind": "immediate"})
            seen_head = True
            continue
        if len(part) == 1 and part in _ASM_PUNCT_CHARS:
            out.append({"text": part, "kind": "punctuation"})
            continue
        low = part.lower()
        if low in _ASM_DIRECTIVES:
            out.append({"text": part, "kind": "directive"})
            seen_head = True
            continue
        if not seen_head and (_is_branch_mnemonic(part) or low in _ASM_MNEMONICS):
            kind = "branch_mnemonic" if (is_branch or _is_branch_mnemonic(part)) else "mnemonic"
            out.append({"text": part, "kind": kind})
            seen_head = True
            continue
        if low in _ASM_KEYWORDS:
            out.append({"text": part, "kind": "keyword"})
            seen_head = True
            continue
        if low in _ASM_REGISTERS:
            out.append({"text": part, "kind": "register", "ident": f"reg:{low}"})
            seen_head = True
            continue
        target = _resolve_symbol_target(part)
        if target is not None:
            out.append({"text": part, "kind": "symbol", "target": target, "ident": f"sym:{part}"})
            seen_head = True
            continue
        out.append({"text": part, "kind": "plain"})
        seen_head = True
    return out


def _tokenize_disasm_tagged(tagged, is_branch=False):
    """Parse an IDA color-tagged disassembly line into (tokens, inline_comment)."""
    tokens = []
    comment_parts = []
    in_comment = False
    c_insn = _COLOR_TAG_BY_NAME.get("COLOR_INSN")
    c_reg = _COLOR_TAG_BY_NAME.get("COLOR_REG")
    c_imp = _COLOR_TAG_BY_NAME.get("COLOR_IMPNAME")
    c_loc = _COLOR_TAG_BY_NAME.get("COLOR_LOCNAME")
    c_sym = _COLOR_TAG_BY_NAME.get("COLOR_SYMBOL")
    c_kw = _COLOR_TAG_BY_NAME.get("COLOR_KEYWORD")
    c_default = _COLOR_TAG_BY_NAME.get("COLOR_DEFAULT")

    for text, color, anchor in _iter_color_spans(tagged):
        if not text:
            continue
        if in_comment or color in _COMMENT_COLORS:
            in_comment = True
            cleaned = text.lstrip()
            if cleaned.startswith(";"):
                cleaned = cleaned[1:].strip()
            else:
                cleaned = cleaned.strip()
            if cleaned:
                comment_parts.append(cleaned)
            continue

        anchor_ea = int(anchor) if (anchor is not None and _in_range(anchor)) else None

        if color == c_insn:
            kind = "branch_mnemonic" if (is_branch or _is_branch_mnemonic(text)) else "mnemonic"
            tokens.append({"text": text, "kind": kind})
        elif color == c_reg:
            tok = {"text": text, "kind": "register"}
            key = text.strip().lower()
            if key:
                tok["ident"] = f"reg:{key}"
            tokens.append(tok)
        elif color == c_imp:
            tok = {"text": text, "kind": "import"}
            target = _resolve_symbol_target(text) or anchor_ea
            if target is not None:
                tok["target"] = target
            key = text.strip()
            if key:
                tok["ident"] = f"sym:{key}"
            tokens.append(tok)
        elif color == c_loc:
            tok = {"text": text, "kind": "label"}
            target = _resolve_symbol_target(text) or anchor_ea
            if target is not None:
                tok["target"] = target
            key = text.strip()
            if key:
                tok["ident"] = f"sym:{key}"
            tokens.append(tok)
        elif color in _SYMBOL_REF_COLORS:
            tok = {"text": text, "kind": "symbol"}
            target = _resolve_symbol_target(text) or anchor_ea
            if target is not None:
                tok["target"] = target
            key = text.strip()
            if key:
                tok["ident"] = f"sym:{key}"
            tokens.append(tok)
        elif color in _NUMBER_COLORS:
            target = _resolve_symbol_target(text)
            kind = "address" if target is not None else "immediate"
            tok = {"text": text, "kind": kind}
            if target is not None:
                tok["target"] = target
            tokens.append(tok)
        elif color in _STRING_COLORS:
            tokens.append({"text": text, "kind": "string_lit"})
        elif color in _DIRECTIVE_COLORS:
            tokens.append({"text": text, "kind": "directive"})
        elif color == c_kw:
            tokens.append({"text": text, "kind": "keyword"})
        elif color == c_sym:
            tokens.append({"text": text, "kind": "punctuation"})
        elif color is None or color == c_default:
            if text.isspace():
                tokens.append({"text": text, "kind": "plain"})
            elif ";" in text:
                before, _, after = text.partition(";")
                if before:
                    is_first = not any(not t["text"].isspace() for t in tokens)
                    tokens.extend(_tokenize_disasm_plain(before, is_first_token=is_first, is_branch=is_branch))
                in_comment = True
                after_clean = after.strip()
                if after_clean:
                    comment_parts.append(after_clean)
            else:
                is_first = not any(not t["text"].isspace() for t in tokens)
                tokens.extend(_tokenize_disasm_plain(text, is_first_token=is_first, is_branch=is_branch))
        else:
            if text.isspace():
                tokens.append({"text": text, "kind": "plain"})
            else:
                is_first = not any(not t["text"].isspace() for t in tokens)
                tokens.extend(_tokenize_disasm_plain(text, is_first_token=is_first, is_branch=is_branch))

    # Trim trailing whitespace tokens left behind after stripping inline comment
    while tokens and tokens[-1]["kind"] == "plain" and tokens[-1]["text"].isspace():
        tokens.pop()

    inline_cmt = "; ".join(comment_parts).strip() or None
    return tokens, inline_cmt


# ---------------------------------------------------------------------------
# Linear virtual-row index & DisasmLine formatter
# ---------------------------------------------------------------------------

_ROW_SEG_HEADER = 0
_ROW_FUNC_HEADER = 1
_ROW_ANTERIOR = 2
_ROW_LABEL = 3
_ROW_INSN = 4
_ROW_DATA = 5
_ROW_FOLDED = 6
_ROW_POSTERIOR = 7


def _next_defined(ea, seg_end):
    """Find the next defined (code or data) EA in (ea, seg_end), or seg_end."""
    try:
        nxt = ida_search.find_defined(ea, ida_search.SEARCH_DOWN | ida_search.SEARCH_NEXT)
        if nxt != ida_idaapi.BADADDR and ea < nxt < seg_end:
            return int(nxt)
    except Exception:
        pass
    return int(seg_end)


def _extra_comments(ea, base_idx):
    """Read anterior (E_PREV) or posterior (E_NEXT) extra comment lines at ea."""
    lines = []
    idx = 0
    while idx < 64:
        line = ida_lines.get_extra_cmt(ea, base_idx + idx)
        if line is None:
            break
        lines.append(ida_lines.tag_remove(line))
        idx += 1
    return lines


class _LinearIndex:
    """Cached flat virtual-row index over all mapped segments in the IDB."""

    __slots__ = ("rows", "eas", "seg_names", "seg_spans")

    def __init__(self):
        self.rows = []  # list of (row_kind, ea, seg_idx, extra)
        self.eas = []  # parallel sorted list of EAs for O(log N) bisect
        self.seg_names = []
        self.seg_spans = []
        self._build()

    def _build(self):
        segs = sorted(_segments_full(), key=lambda s: s[1])
        func_starts = {int(f.start_ea) for f in _funcs()}
        rows = self.rows
        eas = self.eas
        seg_names = self.seg_names
        seg_spans = self.seg_spans

        is_code = ida_bytes.is_code
        is_data = ida_bytes.is_data
        get_flags = ida_bytes.get_flags
        get_item_size = ida_bytes.get_item_size
        has_any_name = ida_bytes.has_any_name
        has_extra_cmts = ida_bytes.has_extra_cmts
        e_prev = ida_lines.E_PREV
        e_next = ida_lines.E_NEXT

        for seg_idx, (name, start_ea, end_ea, perm, sclass, _bitness) in enumerate(segs):
            seg_names.append(name)
            start_row = len(rows)

            # Segment header banner row
            rows.append((_ROW_SEG_HEADER, start_ea, seg_idx, (end_ea, perm, sclass)))
            eas.append(start_ea)

            ea = start_ea
            while ea < end_ea:
                flags = get_flags(ea)
                if is_code(flags) or is_data(flags):
                    size = max(1, int(get_item_size(ea)))
                    if ea + size > end_ea:
                        size = max(1, end_ea - ea)
                    if ea in func_starts:
                        rows.append((_ROW_FUNC_HEADER, ea, seg_idx, 0))
                        eas.append(ea)
                    elif is_code(flags) and has_any_name(flags):
                        rows.append((_ROW_LABEL, ea, seg_idx, 0))
                        eas.append(ea)

                    extra_flag = has_extra_cmts(flags)
                    if extra_flag:
                        for k in range(len(_extra_comments(ea, e_prev))):
                            rows.append((_ROW_ANTERIOR, ea, seg_idx, k))
                            eas.append(ea)

                    rkind = _ROW_INSN if is_code(flags) else _ROW_DATA
                    rows.append((rkind, ea, seg_idx, size))
                    eas.append(ea)

                    if extra_flag:
                        for k in range(len(_extra_comments(ea, e_next))):
                            rows.append((_ROW_POSTERIOR, ea, seg_idx, k))
                            eas.append(ea)

                    ea += size
                else:
                    nxt = _next_defined(ea, end_ea)
                    span = max(1, nxt - ea)
                    rows.append((_ROW_FOLDED, ea, seg_idx, span))
                    eas.append(ea)
                    ea = nxt

            seg_spans.append(
                {
                    "name": name,
                    "start_ea": start_ea,
                    "end_ea": end_ea,
                    "start_row": start_row,
                    "row_count": len(rows) - start_row,
                }
            )

    def locate(self, ea):
        if not self.eas:
            return None
        idx = bisect.bisect_left(self.eas, ea)
        n = len(self.rows)
        # Check exact EA matches: prefer the actual instruction/data/folded row over banners.
        if idx < n and self.eas[idx] == ea:
            best = idx
            j = idx
            while j < n and self.eas[j] == ea:
                rkind = self.rows[j][0]
                if rkind in (_ROW_INSN, _ROW_DATA, _ROW_FOLDED):
                    return j
                j += 1
            return best
        # Check if `ea` falls inside the previous multi-byte item or folded span.
        if idx > 0:
            prev = idx - 1
            rkind, row_ea, _seg_idx, extra = self.rows[prev]
            if rkind in (_ROW_INSN, _ROW_DATA, _ROW_FOLDED):
                if row_ea <= ea < row_ea + extra:
                    return prev
            return prev
        return 0 if self.rows else None


def _get_linear_index():
    global _LINEAR_INDEX
    _db()
    if _LINEAR_INDEX is None:
        _LINEAR_INDEX = _LinearIndex()
    return _LINEAR_INDEX


def _perm(perm):
    return "".join(c if perm & bit else "-" for c, bit in (("r", 4), ("w", 2), ("x", 1)))


def _format_item_line(row_idx, ea, seg_name, rkind, size, func_bounds=None):
    """Build a complete DisasmLine dict for an instruction or data item at `ea`."""
    raw = ida_bytes.get_bytes(ea, min(size, 16)) or b""
    bytes_hex = " ".join(f"{b:02x}" for b in raw)

    patched_set = _get_patched_eas()
    is_patched = bool(patched_set) and any((ea + off) in patched_set for off in range(min(size, 16)))

    is_call = False
    is_cond = False
    is_branch = False
    branch_to = None

    if rkind == _ROW_INSN:
        insn = ida_ua.insn_t()
        if ida_ua.decode_insn(insn, ea):
            is_call = bool(ida_idp.is_call_insn(insn))
            is_ret = bool(ida_idp.is_ret_insn(insn))
            has_flow = False
            jump_target = None

            xb = ida_xref.xrefblk_t()
            ok = xb.first_from(ea, ida_xref.XREF_ALL)
            while ok:
                if xb.type == ida_xref.fl_F:
                    has_flow = True
                elif xb.type in (ida_xref.fl_JN, ida_xref.fl_JF):
                    if jump_target is None and xb.to != ida_idaapi.BADADDR:
                        jump_target = int(xb.to)
                ok = xb.next_from()

            is_branch = is_call or is_ret or (jump_target is not None)
            if jump_target is not None and not is_call:
                is_cond = has_flow
                if func_bounds is None:
                    f = _get_func(ea)
                    func_bounds = (f.start_ea, f.end_ea) if f is not None else None
                if func_bounds is not None and func_bounds[0] <= jump_target < func_bounds[1]:
                    branch_to = jump_target

    tagged = ida_lines.generate_disasm_line(ea, 0) or ""
    tokens, inline_cmt = _tokenize_disasm_tagged(tagged, is_branch=is_branch)
    if not tokens:
        plain = _strip_ctrl(ida_lines.tag_remove(tagged)).strip()
        if plain:
            tokens = _tokenize_disasm_plain(plain, is_first_token=True, is_branch=is_branch)

    cmt = ida_bytes.get_cmt(ea, False) or ida_bytes.get_cmt(ea, True) or inline_cmt
    lbl = ida_name.get_name(ea) or None
    xref_count = _count_xrefs_to(ea)

    return {
        "row_idx": int(row_idx),
        "ea": int(ea),
        "seg": seg_name,
        "kind": "instruction" if rkind == _ROW_INSN else "data",
        "bytes": bytes_hex,
        "size": int(size),
        "label": lbl,
        "tokens": tokens,
        "comment": cmt,
        "xref_count": int(xref_count),
        "branch_to": branch_to,
        "is_cond": is_cond,
        "is_call": is_call,
        "patched": is_patched,
    }


def _format_linear_row(index, row_idx):
    rkind, ea, seg_idx, extra = index.rows[row_idx]
    seg_name = index.seg_names[seg_idx]

    if rkind == _ROW_SEG_HEADER:
        end_ea, perm, sclass = extra
        return {
            "row_idx": int(row_idx),
            "ea": int(ea),
            "seg": seg_name,
            "kind": "segment_header",
            "bytes": "",
            "size": 0,
            "label": None,
            "tokens": [
                {"text": "segment ", "kind": "directive"},
                {"text": seg_name or "<unnamed>", "kind": "label"},
                {"text": f"  0x{ea:x}..0x{end_ea:x}  {_perm(perm)}  {sclass}", "kind": "comment"},
            ],
            "comment": None,
            "xref_count": 0,
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    if rkind == _ROW_FUNC_HEADER:
        fname = ida_funcs.get_func_name(ea) or f"sub_{ea:x}"
        f = _get_func(ea)
        fsize = int(f.size()) if f is not None else 0
        tif = ida_typeinf.tinfo_t()
        proto = None
        if ida_nalt.get_tinfo(tif, ea):
            try:
                proto = tif._print(fname, ida_typeinf.PRTYPE_1LINE) or str(tif)
            except Exception:
                proto = str(tif)
        fcmt = None
        if f is not None:
            try:
                if ida_pro.IDA_SDK_VERSION >= 950 and hasattr(ida_funcs, "get_func_cmt_ea"):
                    fcmt = ida_funcs.get_func_cmt_ea(ea, False) or ida_funcs.get_func_cmt_ea(ea, True)
                else:
                    raw_f = ida_funcs.get_func(ea)
                    if raw_f is not None:
                        fcmt = ida_funcs.get_func_cmt(raw_f, False) or ida_funcs.get_func_cmt(raw_f, True)
            except Exception:
                fcmt = None
        tokens = [
            {"text": "proc ", "kind": "directive"},
            {"text": fname, "kind": "symbol", "target": int(ea), "ident": f"sym:{fname}"},
        ]
        if proto:
            tokens.append({"text": f"  ; {proto}", "kind": "comment"})
        else:
            tokens.append({"text": f"  ; size 0x{fsize:x}", "kind": "comment"})
        return {
            "row_idx": int(row_idx),
            "ea": int(ea),
            "seg": seg_name,
            "kind": "function_header",
            "bytes": "",
            "size": 0,
            "label": fname,
            "tokens": tokens,
            "comment": fcmt or None,
            "xref_count": _count_xrefs_to(ea),
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    if rkind == _ROW_LABEL:
        lbl = ida_name.get_name(ea) or f"loc_{ea:x}"
        return {
            "row_idx": int(row_idx),
            "ea": int(ea),
            "seg": seg_name,
            "kind": "label",
            "bytes": "",
            "size": 0,
            "label": lbl,
            "tokens": [
                {"text": lbl, "kind": "label", "target": int(ea), "ident": f"sym:{lbl}"},
                {"text": ":", "kind": "punctuation"},
            ],
            "comment": None,
            "xref_count": _count_xrefs_to(ea),
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    if rkind in (_ROW_ANTERIOR, _ROW_POSTERIOR):
        base = ida_lines.E_PREV if rkind == _ROW_ANTERIOR else ida_lines.E_NEXT
        raw_line = ida_lines.get_extra_cmt(ea, base + extra) or ""
        text = ida_lines.tag_remove(raw_line)
        return {
            "row_idx": int(row_idx),
            "ea": int(ea),
            "seg": seg_name,
            "kind": "anterior" if rkind == _ROW_ANTERIOR else "posterior",
            "bytes": "",
            "size": 0,
            "label": None,
            "tokens": [{"text": f"; {text}", "kind": "comment"}],
            "comment": None,
            "xref_count": 0,
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    if rkind == _ROW_FOLDED:
        span = int(extra)
        preview_bytes = ida_bytes.get_bytes(ea, min(span, 8)) or b""
        bytes_hex = " ".join(f"{b:02x}" for b in preview_bytes)
        if span > 8:
            bytes_hex = f"{bytes_hex} ..." if bytes_hex else "..."
        return {
            "row_idx": int(row_idx),
            "ea": int(ea),
            "seg": seg_name,
            "kind": "folded",
            "bytes": bytes_hex,
            "size": min(span, 0xFFFFFFFF),
            "label": ida_name.get_name(ea) or None,
            "tokens": [
                {"text": "db ", "kind": "directive"},
                {"text": f"unexplored ({span} bytes, 0x{ea:x}..0x{ea + span:x})", "kind": "comment"},
            ],
            "comment": None,
            "xref_count": _count_xrefs_to(ea),
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    return _format_item_line(row_idx, ea, seg_name, rkind, int(extra))


# ---------------------------------------------------------------------------
# Metadata & Capability helpers
# ---------------------------------------------------------------------------

_ARCH_MAP_64 = {
    "metapc": "x86_64",
    "pc": "x86_64",
    "x86": "x86_64",
    "arm": "arm64",
    "armb": "arm64",
    "aarch64": "arm64",
    "riscv": "riscv64",
    "mips": "mips64",
    "mipsl": "mips64",
    "mipsb": "mips64",
    "ppc": "ppc64",
    "sparc": "sparc64",
}
_ARCH_MAP_32 = {
    "metapc": "x86",
    "pc": "x86",
    "arm": "arm",
    "armb": "arm",
    "riscv": "riscv32",
    "mips": "mips",
    "mipsl": "mips",
    "mipsb": "mips",
    "ppc": "ppc",
}


def _normalize_arch(raw_arch, bitness):
    key = (raw_arch or "").strip().lower()
    if bitness == 64 and key in _ARCH_MAP_64:
        return _ARCH_MAP_64[key]
    if key in _ARCH_MAP_32:
        return _ARCH_MAP_32[key]
    return key or "unknown"


def _detect_endian():
    try:
        if hasattr(ida_ida, "inf_is_be"):
            return "big" if ida_ida.inf_is_be() else "little"
    except Exception:
        pass
    try:
        inf = ida_idaapi.get_inf_structure()
        return "big" if inf.is_be() else "little"
    except Exception:
        return "little"


def _backend_label():
    if ida_kernwin is not None and hasattr(ida_kernwin, "get_kernel_version"):
        try:
            ver = ida_kernwin.get_kernel_version()
            if ver:
                return f"IDA {ver}"
        except Exception:
            pass
    v = int(getattr(ida_pro, "IDA_SDK_VERSION", 900))
    major = v // 100
    minor = v % 100
    if minor % 10 == 0:
        minor //= 10
    return f"IDA {major}.{minor}"


def _idb_path():
    return ida_loader.get_path(ida_loader.PATH_TYPE_IDB) or None


def _ordinal_limit(til):
    for fn_name in ("get_ordinal_limit", "get_ordinal_qty", "get_ordinal_count"):
        fn = getattr(ida_typeinf, fn_name, None)
        if fn is not None:
            try:
                val = int(fn(til))
                if val >= 0:
                    return val
            except Exception:
                pass
    return 0


def _count_types():
    try:
        til = ida_typeinf.get_idati()
        if til is None:
            return 0
        limit = _ordinal_limit(til)
        return max(0, limit - 1) if limit > 0 else 0
    except Exception:
        return 0


def _binary_meta():
    db = _db()
    bitness = int(db.bitness or 64)
    entry_ea = int(db.start_ip) if db.start_ip not in (None, ida_idaapi.BADADDR) else 0
    if entry_ea == 0 or not _in_range(entry_ea):
        qty = ida_entry.get_entry_qty()
        if qty > 0:
            ord0 = ida_entry.get_entry_ordinal(0)
            e0 = ida_entry.get_entry(ord0)
            if e0 != ida_idaapi.BADADDR:
                entry_ea = int(e0)
        if entry_ea == 0:
            entry_ea = int(db.minimum_ea)

    n_funcs = int(ida_funcs.get_func_qty())
    n_segs = int(ida_segment.get_segm_qty())
    n_exports = int(ida_entry.get_entry_qty())
    try:
        n_strings = sum(1 for _ in db.strings.get_all())
    except Exception:
        n_strings = 0
    try:
        n_imports = sum(1 for _ in db.imports.get_all_imports())
    except Exception:
        n_imports = 0
    n_types = _count_types()

    return {
        "backend": "ida",
        "backend_label": _backend_label(),
        "module": db.module or "",
        "format": db.format or "",
        "arch": _normalize_arch(db.architecture, bitness),
        "bitness": bitness,
        "endian": _detect_endian(),
        "base_ea": int(db.base_address),
        "min_ea": int(db.minimum_ea),
        "max_ea": int(db.maximum_ea),
        "entry_ea": entry_ea,
        "db_path": _idb_path(),
        "sha256": db.sha256 or None,
        "capabilities": {
            "decompiler": bool(_HAS_HEXRAYS),
            "il_levels": ["pseudocode", "microcode"] if _HAS_HEXRAYS else [],
            "undo": ida_undo is not None and hasattr(ida_undo, "perform_undo"),
            "patch_bytes": True,
            "edit_types": True,
            "python_repl": True,
        },
        "counts": {
            "functions": n_funcs,
            "strings": n_strings,
            "types": n_types,
            "imports": n_imports,
            "exports": n_exports,
            "segments": n_segs,
        },
    }


# ---------------------------------------------------------------------------
# Dirty tracking hooks (IDB + Hex-Rays)
# ---------------------------------------------------------------------------

_DIRTY = False
_IDB_HOOKS = None
_HEXRAYS_HOOKS = None


def _mark_dirty():
    global _DIRTY
    _DIRTY = True


def _dirty_hooks(base, events, invalidate_linear=False):
    def _on_event(self, *args):
        _mark_dirty()
        if invalidate_linear:
            _invalidate_caches()
        return 0

    return type(f"_Dirty{base.__name__}", (base,), {name: _on_event for name in events})


_DirtyIdbHooks = _dirty_hooks(
    ida_idp.IDB_Hooks,
    (
        "renamed",
        "cmt_changed",
        "extra_cmt_changed",
        "range_cmt_changed",
        "ti_changed",
        "func_added",
        "deleting_func",
        "func_updated",
        "set_func_start",
        "set_func_end",
        "byte_patched",
        "op_type_changed",
        "make_code",
        "make_data",
        "destroyed_items",
        "local_types_changed",
        "segm_added",
        "deleting_segm",
        "frame_udm_renamed",
        "lt_udm_renamed",
        "callee_addr_changed",
        "sgr_changed",
    ),
    invalidate_linear=True,
)

_DirtyHexraysHooks = _dirty_hooks(
    ida_hexrays.Hexrays_Hooks,
    ("lvar_name_changed", "lvar_type_changed", "lvar_cmt_changed", "lvar_mapping_changed", "cmt_changed"),
    invalidate_linear=False,
)


# ---------------------------------------------------------------------------
# RPC handlers
# ---------------------------------------------------------------------------


def _open_db(path, opts):
    db = Database.open(path, opts, save_on_close=False)
    _arm_sigint()
    return db


def _rpc_open(params):
    global DB, _DIRTY, _IDB_HOOKS, _HEXRAYS_HOOKS, _HAS_HEXRAYS
    if DB is not None:
        raise RuntimeError("a database is already open in this worker")
    path = params["path"]
    new = bool(params.get("new"))
    if new:
        db = _open_db(path, IdaCommandOptions(auto_analysis=True, new_database=True, output_database=path + ".i64"))
    else:
        db = _open_db(path, IdaCommandOptions(auto_analysis=True, new_database=False))
    DB = db
    ida_auto.auto_wait()
    _arm_sigint()
    _invalidate_caches()
    _IDB_HOOKS = _DirtyIdbHooks()
    _IDB_HOOKS.hook()
    _HAS_HEXRAYS = False
    try:
        if ida_hexrays.init_hexrays_plugin():
            _HAS_HEXRAYS = True
            _HEXRAYS_HOOKS = _DirtyHexraysHooks()
            _HEXRAYS_HOOKS.hook()
    except Exception:
        _HAS_HEXRAYS = False
    _arm_sigint()
    # A freshly analyzed database has never been written; the first idle autosave persists it.
    _DIRTY = new
    NS.clear()
    NS.update({"__name__": "__ida_exec__", "__builtins__": __builtins__, "db": DB, "ida_domain": ida_domain})
    NS.update({m.__name__: m for m in _NS_MODULES})
    NS.update({h.__name__: h for h in _HELPERS})
    return _binary_meta()


def _rpc_status(params):
    if DB is None:
        return {"open": False, "dirty": False}
    return {"open": True, "dirty": _DIRTY, "idb": _idb_path(), "meta": _binary_meta()}


def _list_segments_payload():
    out = []
    for name, start_ea, end_ea, perm, sclass, bitness in _segments_full():
        out.append(
            {
                "name": name,
                "start_ea": start_ea,
                "end_ea": end_ea,
                "file_offset": _file_offset(start_ea),
                "perm": _perm(perm),
                "class": sclass,
                "bitness": bitness,
            }
        )
    return out


def _rpc_list_segments(params):
    _db()
    return _list_segments_payload()


def _classify_ea(ea, seg_class):
    if seg_class.upper() in ("EXTERN", "XTRN"):
        return "external"
    f = _get_func(ea)
    if f is not None:
        fflags = getattr(f, "flags", 0)
        if fflags & ida_funcs.FUNC_THUNK:
            return "external"
        if fflags & ida_funcs.FUNC_LIB:
            return "library_func"
        return "regular_func"
    flags = ida_bytes.get_flags(ea)
    if ida_bytes.is_code(flags):
        return "instruction"
    if ida_bytes.is_strlit(flags):
        return "string"
    if ida_bytes.is_data(flags):
        return "data"
    return "unexplored"


def _rpc_nav_band(params):
    db = _db()
    num_buckets = max(1, min(4096, int(params.get("buckets") or 512)))
    segs = _list_segments_payload()
    segs_sorted = sorted(segs, key=lambda s: s["start_ea"])
    if not segs_sorted:
        return {"min_ea": int(db.minimum_ea), "max_ea": int(db.maximum_ea), "buckets": [], "segments": []}

    min_ea = segs_sorted[0]["start_ea"]
    max_ea = max(s["end_ea"] for s in segs_sorted)
    span = max_ea - min_ea
    if span <= 0:
        return {"min_ea": min_ea, "max_ea": max_ea, "buckets": [], "segments": segs}

    seg_starts = [s["start_ea"] for s in segs_sorted]
    buckets = []

    for i in range(num_buckets):
        b_start = min_ea + (span * i) // num_buckets
        b_end = min_ea + (span * (i + 1)) // num_buckets
        if b_end <= b_start:
            b_end = min(max_ea, b_start + 1)

        # Locate overlapping segment via bisect
        pos = bisect.bisect_right(seg_starts, b_start) - 1
        seg = None
        if pos >= 0 and segs_sorted[pos]["end_ea"] > b_start:
            seg = segs_sorted[pos]
        elif pos + 1 < len(segs_sorted) and segs_sorted[pos + 1]["start_ea"] < b_end:
            seg = segs_sorted[pos + 1]

        if seg is None:
            kind = "hole"
        else:
            ov_start = max(b_start, seg["start_ea"])
            ov_end = min(b_end, seg["end_ea"])
            mid = (ov_start + ov_end) // 2
            kind = _classify_ea(mid, seg["class"])
            if kind == "unexplored":
                kind = _classify_ea(ov_start, seg["class"])
                if kind == "unexplored" and ov_end > ov_start + 1:
                    nxt = _next_defined(ov_start, ov_end)
                    if nxt < ov_end:
                        kind = _classify_ea(nxt, seg["class"])

        buckets.append({"kind": kind, "start_ea": int(b_start), "end_ea": int(b_end)})

    return {"min_ea": int(min_ea), "max_ea": int(max_ea), "buckets": buckets, "segments": segs}


def _rpc_linear_metrics(params):
    index = _get_linear_index()
    return {"total_rows": len(index.rows), "segments": index.seg_spans}


def _rpc_linear_slice(params):
    index = _get_linear_index()
    total = len(index.rows)
    start_row = max(0, int(params.get("start_row") or 0))
    count = max(0, min(2000, int(params.get("count") or 100)))
    end_row = min(total, start_row + count)
    rows = [_format_linear_row(index, idx) for idx in range(start_row, end_row)]
    return {"start_row": start_row, "total_rows": total, "rows": rows}


def _rpc_linear_locate(params):
    index = _get_linear_index()
    ea = _parse_ea(params["ea"])
    row_idx = index.locate(ea)
    return {"row_idx": int(row_idx) if row_idx is not None else None}


def _get_flowchart_for_func(f):
    """Build an ida_gdl.FlowChart for function `f`, working on IDA 9.5+ and earlier."""
    try:
        return ida_gdl.FlowChart(f, flags=ida_gdl.FC_PREDS)
    except TypeError:
        pass
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        raw_f = ida_funcs.get_func(f.start_ea)
    if raw_f is not None:
        return ida_gdl.FlowChart(raw_f, flags=ida_gdl.FC_PREDS)
    return ida_gdl.FlowChart(None, bounds=(f.start_ea, f.end_ea), flags=ida_gdl.FC_PREDS)


def _rpc_cfg(params):
    ea = _parse_ea(params["func_ea"])
    f = _get_func(ea)
    if f is None:
        raise LookupError(f"no function at 0x{ea:x}")
    func_ea = int(f.start_ea)
    func_name = ida_funcs.get_func_name(func_ea) or f"sub_{func_ea:x}"
    func_bounds = (func_ea, int(f.end_ea))

    fc = _get_flowchart_for_func(f)
    raw_blocks = [bb for bb in fc if bb.start_ea < bb.end_ea]
    if not raw_blocks:
        return {"func_ea": func_ea, "func_name": func_name, "entry_id": 0, "blocks": [], "edges": []}

    ea_to_id = {}
    blocks = []
    entry_id = 0
    for idx, bb in enumerate(raw_blocks):
        ea_to_id[int(bb.start_ea)] = idx
        if int(bb.start_ea) == func_ea:
            entry_id = idx

    for idx, bb in enumerate(raw_blocks):
        start_ea = int(bb.start_ea)
        end_ea = int(bb.end_ea)
        seg_name = _seg_name_at(start_ea)
        label = ida_name.get_name(start_ea) or None
        lines = []
        cur = start_ea
        local_row = 0
        while cur < end_ea:
            flags = ida_bytes.get_flags(cur)
            size = max(1, int(ida_bytes.get_item_size(cur)))
            if cur + size > end_ea:
                size = max(1, end_ea - cur)
            rkind = _ROW_INSN if ida_bytes.is_code(flags) else _ROW_DATA
            lines.append(_format_item_line(local_row, cur, seg_name, rkind, size, func_bounds=func_bounds))
            cur += size
            local_row += 1
        blocks.append(
            {
                "id": idx,
                "start_ea": start_ea,
                "end_ea": end_ea,
                "label": label,
                "lines": lines,
            }
        )

    edges = []
    for idx, bb in enumerate(raw_blocks):
        succs = [s for s in bb.succs() if int(s.start_ea) in ea_to_id]
        if not succs:
            continue
        last_ea = blocks[idx]["lines"][-1]["ea"] if blocks[idx]["lines"] else int(bb.start_ea)
        switch_info = None
        try:
            switch_info = ida_nalt.get_switch_info(last_ea)
        except Exception:
            switch_info = None

        if switch_info is not None or len(succs) > 2:
            case_labels = {}
            if switch_info is not None and hasattr(ida_xref, "calc_switch_cases"):
                try:
                    results = ida_xref.calc_switch_cases(last_ea, switch_info)
                    if results is not None:
                        for cases, target in zip(results.cases, results.targets):
                            t = int(target)
                            if cases:
                                lbl = ", ".join(str(c) for c in cases[:3])
                                if len(cases) > 3:
                                    lbl += ", ..."
                                case_labels[t] = f"case {lbl}"
                except Exception:
                    pass
            for s in succs:
                s_ea = int(s.start_ea)
                edges.append(
                    {
                        "from": idx,
                        "to": ea_to_id[s_ea],
                        "kind": "switch",
                        "label": case_labels.get(s_ea),
                    }
                )
        elif len(succs) == 2:
            s0_ea = int(succs[0].start_ea)
            s1_ea = int(succs[1].start_ea)
            end_ea = int(bb.end_ea)
            if s0_ea == end_ea and s1_ea != end_ea:
                edges.append({"from": idx, "to": ea_to_id[s0_ea], "kind": "false", "label": None})
                edges.append({"from": idx, "to": ea_to_id[s1_ea], "kind": "true", "label": None})
            elif s1_ea == end_ea and s0_ea != end_ea:
                edges.append({"from": idx, "to": ea_to_id[s0_ea], "kind": "true", "label": None})
                edges.append({"from": idx, "to": ea_to_id[s1_ea], "kind": "false", "label": None})
            else:
                # Neither is adjacent fallthrough; check explicit jump cref target
                jump_ea = blocks[idx]["lines"][-1]["branch_to"] if blocks[idx]["lines"] else None
                for s in succs:
                    s_ea = int(s.start_ea)
                    k = "true" if s_ea == jump_ea else "false"
                    edges.append({"from": idx, "to": ea_to_id[s_ea], "kind": k, "label": None})
        else:
            s_ea = int(succs[0].start_ea)
            edges.append({"from": idx, "to": ea_to_id[s_ea], "kind": "unconditional", "label": None})

    return {
        "func_ea": func_ea,
        "func_name": func_name,
        "entry_id": entry_id,
        "blocks": blocks,
        "edges": edges,
    }


def _proximity_node_kind(ea):
    seg_class = ""
    try:
        if ida_pro.IDA_SDK_VERSION >= 950:
            seg_class = ida_segment.get_segment_class(ea) or ""
        else:
            s = ida_segment.getseg(ea)
            seg_class = (ida_segment.get_segm_class(s) or "") if s is not None else ""
    except Exception:
        seg_class = ""
    if seg_class.upper() in ("EXTERN", "XTRN"):
        return "import"
    f = _get_func(ea)
    if f is not None and int(f.start_ea) == ea:
        if getattr(f, "flags", 0) & ida_funcs.FUNC_THUNK:
            return "import"
        return "func"
    flags = ida_bytes.get_flags(ea)
    if ida_bytes.is_strlit(flags):
        return "string"
    return "data"


def _rpc_call_graph(params):
    _db()
    raw_ea = _parse_ea(params["ea"])
    depth = max(1, min(3, int(params.get("depth") or 1)))
    direction = (params.get("dir") or "both").lower()

    f0 = _get_func(raw_ea)
    center_ea = int(f0.start_ea) if f0 is not None else int(raw_ea)

    max_nodes = 120
    ea_to_id = {}
    nodes = []
    edges_seen = set()
    edges = []

    def _add_node(ea, is_center=False):
        ea = int(ea)
        if ea in ea_to_id:
            return ea_to_id[ea]
        if len(nodes) >= max_nodes:
            return None
        nid = len(nodes)
        ea_to_id[ea] = nid
        nodes.append(
            {
                "id": nid,
                "ea": ea,
                "name": name_of(ea),
                "kind": _proximity_node_kind(ea),
                "is_center": is_center,
            }
        )
        return nid

    def _add_edge(src_id, dst_id, kind="unconditional"):
        if src_id is None or dst_id is None or src_id == dst_id:
            return
        key = (src_id, dst_id)
        if key in edges_seen:
            return
        edges_seen.add(key)
        edges.append({"from": src_id, "to": dst_id, "kind": kind, "label": None})

    _add_node(center_ea, is_center=True)
    frontier = [(center_ea, 0)]
    visited_callers = set()
    visited_callees = set()

    while frontier and len(nodes) < max_nodes:
        cur_ea, d = frontier.pop(0)
        if d >= depth:
            continue
        cur_id = ea_to_id[cur_ea]

        if direction in ("both", "callers") and cur_ea not in visited_callers:
            visited_callers.add(cur_ea)
            xb = ida_xref.xrefblk_t()
            ok = xb.first_to(cur_ea, ida_xref.XREF_NOFLOW)
            while ok and len(nodes) < max_nodes:
                if xb.type != ida_xref.fl_F:
                    src = int(xb.frm)
                    sf = _get_func(src)
                    caller_ea = int(sf.start_ea) if sf is not None else src
                    if caller_ea != cur_ea:
                        cid = _add_node(caller_ea)
                        if cid is not None:
                            _add_edge(cid, cur_id, "unconditional" if xb.iscode else "indirect")
                            if d + 1 < depth:
                                frontier.append((caller_ea, d + 1))
                ok = xb.next_to()

        if direction in ("both", "callees") and cur_ea not in visited_callees:
            visited_callees.add(cur_ea)
            cf = _get_func(cur_ea)
            sources = list(idautils.FuncItems(cf.start_ea)) if cf is not None and int(cf.start_ea) == cur_ea else [cur_ea]
            for src in sources:
                if len(nodes) >= max_nodes:
                    break
                xb = ida_xref.xrefblk_t()
                ok = xb.first_from(src, ida_xref.XREF_NOFLOW)
                while ok and len(nodes) < max_nodes:
                    if xb.type != ida_xref.fl_F and xb.to != ida_idaapi.BADADDR:
                        dst = int(xb.to)
                        is_call_edge = False
                        edge_kind = "unconditional"
                        if xb.iscode:
                            tf = _get_func(dst)
                            if tf is not None and int(tf.start_ea) != cur_ea:
                                if xb.type in (ida_xref.fl_CN, ida_xref.fl_CF) or int(tf.start_ea) == dst:
                                    dst = int(tf.start_ea)
                                    is_call_edge = True
                            elif xb.type in (ida_xref.fl_CN, ida_xref.fl_CF):
                                is_call_edge = True
                        else:
                            insn = ida_ua.insn_t()
                            if ida_ua.decode_insn(insn, src) and ida_idp.is_call_insn(insn):
                                is_call_edge = True
                                edge_kind = "indirect"
                        if is_call_edge and dst != cur_ea:
                            tid = _add_node(dst)
                            if tid is not None:
                                _add_edge(cur_id, tid, edge_kind)
                                if d + 1 < depth:
                                    frontier.append((dst, d + 1))
                    ok = xb.next_from()

    return {"center_ea": center_ea, "nodes": nodes, "edges": edges}


# ---------------------------------------------------------------------------
# Decompilation (Hex-Rays pseudocode + microcode)
# ---------------------------------------------------------------------------


def _anchor_ea_and_lvar(anchor_val, treeitems, lvar_names):
    """Resolve a Hex-Rays COLOR_ADDR anchor value to (ea_or_None, lvar_name_or_None)."""
    if anchor_val is None:
        return None, None
    try:
        anchor = ida_hexrays.ctree_anchor_t()
        anchor.value = anchor_val
        if anchor.is_citem_anchor():
            idx = anchor.get_index()
            if 0 <= idx < len(treeitems):
                ea = treeitems[idx].ea
                if ea != ida_idaapi.BADADDR:
                    return int(ea), None
        elif anchor.is_lvar_anchor():
            idx = anchor.get_index()
            if 0 <= idx < len(lvar_names):
                return None, lvar_names[idx]
    except Exception:
        pass
    # Fallback: treat raw index directly into treeitems if valid
    if 0 <= anchor_val < len(treeitems):
        ea = treeitems[anchor_val].ea
        if ea != ida_idaapi.BADADDR:
            return int(ea), None
    return None, None


def _tokenize_pseudo_text(text, base_kind, lvar_set, prev_punct, anchor_lvar=None):
    """Split an uncolored/default pseudocode span into refined C syntax tokens."""
    out = []
    cleaned = _strip_ctrl(text)
    if not cleaned:
        return out
    # Split off trailing // line comments if present outside strings.
    cmt_idx = -1
    in_q = None
    esc = False
    for idx, ch in enumerate(cleaned):
        if esc:
            esc = False
            continue
        if in_q is not None:
            if ch == "\\":
                esc = True
            elif ch == in_q:
                in_q = None
            continue
        if ch in ('"', "'"):
            in_q = ch
        elif ch == "/" and idx + 1 < len(cleaned) and cleaned[idx + 1] == "/":
            cmt_idx = idx
            break
    if cmt_idx >= 0:
        code_part = cleaned[:cmt_idx]
        cmt_part = cleaned[cmt_idx:]
    else:
        code_part = cleaned
        cmt_part = ""

    after_member_op = prev_punct in (".", "->")
    for m in _PSEUDO_CHUNK_RE.finditer(code_part):
        part = m.group(0)
        if part.isspace():
            out.append({"text": part, "kind": "plain"})
            continue
        if part in (".", "->"):
            out.append({"text": part, "kind": "punctuation"})
            after_member_op = True
            continue
        if part[0] in ('"', "'"):
            out.append({"text": part, "kind": "string_lit"})
            after_member_op = False
            continue
        if part[0].isdigit():
            tok = {"text": part, "kind": "immediate"}
            target = _resolve_symbol_target(part)
            if target is not None:
                tok["target"] = target
            out.append(tok)
            after_member_op = False
            continue
        if part[0].isalpha() or part[0] == "_":
            if after_member_op:
                out.append({"text": part, "kind": "field", "ident": f"field:{part}"})
            elif part in _C_KEYWORDS:
                out.append({"text": part, "kind": "keyword"})
            elif part in _C_TYPE_WORDS:
                out.append({"text": part, "kind": "type_name"})
            elif part in lvar_set or (anchor_lvar is not None and part == anchor_lvar):
                out.append({"text": part, "kind": "variable", "ident": f"lvar:{part}"})
            else:
                tok = {"text": part, "kind": base_kind}
                target = _resolve_symbol_target(part)
                if target is not None:
                    tok["kind"] = "symbol"
                    tok["target"] = target
                    tok["ident"] = f"sym:{part}"
                out.append(tok)
            after_member_op = False
            continue
        out.append({"text": part, "kind": "punctuation"})
        after_member_op = False
    if cmt_part:
        out.append({"text": cmt_part, "kind": "comment"})
    return out


def _parse_pseudo_line(line_idx, tagged, treeitems, lvar_names, lvar_set):
    """Decode one Hex-Rays pseudocode simpleline_t into (PseudoLine, [PseudoEaSpan])."""
    c_kw = _COLOR_TAG_BY_NAME.get("COLOR_KEYWORD")
    c_type = _COLOR_TAG_BY_NAME.get("COLOR_TYPE")
    c_reg = _COLOR_TAG_BY_NAME.get("COLOR_REG")
    c_lib = _COLOR_TAG_BY_NAME.get("COLOR_LIBNAME")
    c_var = _COLOR_TAG_BY_NAME.get("COLOR_VAR")
    c_imp = _COLOR_TAG_BY_NAME.get("COLOR_IMPNAME")
    c_loc = _COLOR_TAG_BY_NAME.get("COLOR_LOCNAME")
    c_sym = _COLOR_TAG_BY_NAME.get("COLOR_SYMBOL")
    c_macro = _COLOR_TAG_BY_NAME.get("COLOR_MACRO")

    tokens = []
    ea_spans = []
    line_ea = None
    col = 0
    prev_punct = ""

    def _update_prev_punct(tok_list):
        nonlocal prev_punct
        for rt in reversed(tok_list):
            if rt["kind"] != "plain" or not rt["text"].isspace():
                prev_punct = rt["text"].strip() if rt["kind"] == "punctuation" else ""
                break

    for text, color, anchor_val in _iter_color_spans(tagged):
        if not text:
            continue
        ea, anchor_lvar = _anchor_ea_and_lvar(anchor_val, treeitems, lvar_names)
        if ea is not None:
            if line_ea is None:
                line_ea = ea
            col_start = col
            col_end = col + len(text)
            if ea_spans and ea_spans[-1]["ea"] == ea and ea_spans[-1]["col_end"] == col_start:
                ea_spans[-1]["col_end"] = col_end
            else:
                ea_spans.append({"ea": ea, "line": line_idx, "col_start": col_start, "col_end": col_end})
        col += len(text)

        lstrip = text.lstrip()
        if color in _COMMENT_COLORS or lstrip.startswith("//") or lstrip.startswith("/*"):
            tokens.append({"text": text, "kind": "comment"})
            prev_punct = ""
        elif color in _STRING_COLORS:
            tokens.append({"text": text, "kind": "string_lit"})
            prev_punct = ""
        elif color in _NUMBER_COLORS:
            tok = {"text": text, "kind": "immediate"}
            target = _resolve_symbol_target(text)
            if target is not None:
                tok["target"] = target
            tokens.append(tok)
            prev_punct = ""
        elif color == c_kw:
            stripped = text.strip()
            if stripped and (stripped[0].isdigit() or stripped.startswith("-0x") or stripped.startswith("0x")):
                tok = {"text": text, "kind": "immediate"}
                target = _resolve_symbol_target(stripped)
                if target is not None:
                    tok["target"] = target
                tokens.append(tok)
                prev_punct = ""
            elif stripped in _C_TYPE_WORDS:
                tokens.append({"text": text, "kind": "type_name"})
                prev_punct = ""
            elif stripped in _C_KEYWORDS:
                tokens.append({"text": text, "kind": "keyword"})
                prev_punct = ""
            else:
                refined = _tokenize_pseudo_text(text, "keyword", lvar_set, prev_punct, anchor_lvar)
                tokens.extend(refined)
                _update_prev_punct(refined)
        elif color == c_type or color == c_reg:
            # Hex-Rays wraps declarations (types + pointers + lvar/func names) in COLOR_TYPE or COLOR_REG.
            refined = _tokenize_pseudo_text(text, "type_name", lvar_set, prev_punct, anchor_lvar)
            tokens.extend(refined)
            _update_prev_punct(refined)
        elif color == c_var or color == c_lib:
            # Hex-Rays uses COLOR_LIBNAME (24) for local variable references in expressions.
            stripped = text.strip()
            if stripped and (stripped[0].isalpha() or stripped[0] == "_") and all(c.isalnum() or c == "_" for c in stripped):
                if prev_punct in (".", "->"):
                    tokens.append({"text": text, "kind": "field", "ident": f"field:{stripped}"})
                else:
                    vname = anchor_lvar if (anchor_lvar and stripped == anchor_lvar) else stripped
                    tokens.append({"text": text, "kind": "variable", "ident": f"lvar:{vname}"})
                prev_punct = ""
            else:
                refined = _tokenize_pseudo_text(text, "variable", lvar_set, prev_punct, anchor_lvar)
                tokens.extend(refined)
                _update_prev_punct(refined)
        elif color == c_macro:
            tokens.append({"text": text, "kind": "type_name"})
            prev_punct = ""
        elif color == c_imp:
            tok = {"text": text, "kind": "import"}
            target = _resolve_symbol_target(text)
            if target is not None:
                tok["target"] = target
            key = text.strip()
            if key:
                tok["ident"] = f"sym:{key}"
            tokens.append(tok)
            prev_punct = ""
        elif color in _PSEUDO_SYMBOL_COLORS:
            key = text.strip()
            target = _resolve_symbol_target(text)
            if prev_punct in (".", "->") and target is None and key:
                tokens.append({"text": text, "kind": "field", "ident": f"field:{key}"})
            else:
                kind = "label" if (color == c_loc and key.startswith("LABEL_")) else "symbol"
                tok = {"text": text, "kind": kind}
                if target is not None:
                    tok["target"] = target
                if key:
                    tok["ident"] = f"sym:{key}"
                tokens.append(tok)
            prev_punct = ""
        elif color == c_sym:
            tokens.append({"text": text, "kind": "punctuation"})
            prev_punct = text.strip()
        else:
            refined = _tokenize_pseudo_text(text, "plain", lvar_set, prev_punct, anchor_lvar)
            tokens.extend(refined)
            _update_prev_punct(refined)

    return {"line": line_idx, "ea": line_ea, "tokens": tokens}, ea_spans


def _extract_lvars(cfunc):
    out = []
    names = []
    try:
        lvars = cfunc.get_lvars()
    except Exception:
        return out, names
    stk_delta = 0
    try:
        stk_delta = int(cfunc.get_stkoff_delta())
    except Exception:
        stk_delta = 0

    for lv in lvars:
        name = lv.name or ""
        names.append(name)
        if not name:
            continue
        ty = ""
        try:
            ty = str(lv.type())
        except Exception:
            ty = ""
        is_arg = bool(getattr(lv, "is_arg_var", False))
        location = ""
        stack_off = None
        try:
            if lv.is_stk_var():
                off = int(lv.get_stkoff()) - stk_delta
                stack_off = off
                location = f"stack+0x{off:x}" if off >= 0 else f"stack-0x{-off:x}"
            elif lv.is_reg_var():
                reg_id = lv.get_reg1()
                reg_name = ida_hexrays.get_mreg_name(reg_id, lv.width)
                location = reg_name or f"reg{reg_id}"
        except Exception:
            pass
        out.append(
            {
                "name": name,
                "ty": ty,
                "location": location,
                "is_arg": is_arg,
                "stack_off": stack_off,
            }
        )
    return out, names


def _decompile_fallback(f, func_name, il_level, notice):
    """Graceful fallback to disassembly lines when Hex-Rays is unavailable or fails."""
    lines = []
    ea_map = []
    for idx, item_ea in enumerate(idautils.FuncItems(f.start_ea)):
        tagged = ida_lines.generate_disasm_line(item_ea, 0) or ""
        toks, cmt = _tokenize_disasm_tagged(tagged, is_branch=False)
        prefix = [{"text": f"0x{item_ea:x}:  ", "kind": "address", "target": int(item_ea)}]
        if cmt:
            toks.append({"text": f"  ; {cmt}", "kind": "comment"})
        line_toks = prefix + toks
        line_len = sum(len(t["text"]) for t in line_toks)
        lines.append({"line": idx, "ea": int(item_ea), "tokens": line_toks})
        ea_map.append({"ea": int(item_ea), "line": idx, "col_start": 0, "col_end": line_len})
    return {
        "func_ea": int(f.start_ea),
        "func_name": func_name,
        "il_level": il_level,
        "signature": f"void {func_name}(void)",
        "lines": lines,
        "ea_map": ea_map,
        "lvars": [],
        "notice": notice,
    }


def _decompile_microcode(f, func_name):
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        raw_f = ida_funcs.get_func(f.start_ea)
    if raw_f is None:
        return _decompile_fallback(f, func_name, "microcode", "Could not resolve function for microcode.")
    hf = ida_hexrays.hexrays_failure_t()
    mbr = ida_hexrays.mba_ranges_t(raw_f)
    maturity = getattr(ida_hexrays, "MMAT_LVARS", getattr(ida_hexrays, "MMAT_LOCOPT", 2))
    mba = ida_hexrays.gen_microcode(mbr, hf, None, ida_hexrays.DECOMP_NO_WAIT, maturity)
    _arm_sigint()
    if mba is None:
        return _decompile_fallback(f, func_name, "microcode", f"Microcode generation failed: {hf.desc()}")

    lines = []
    ea_map = []
    line_idx = 0
    for blk_idx in range(mba.qty):
        blk = mba.get_mblock(blk_idx)
        lines.append(
            {
                "line": line_idx,
                "ea": int(blk.start) if blk.start != ida_idaapi.BADADDR else None,
                "tokens": [
                    {"text": f"block {blk_idx}:", "kind": "label"},
                    {"text": f"  ; 0x{blk.start:x}..0x{blk.end:x}", "kind": "comment"},
                ],
            }
        )
        line_idx += 1
        insn = blk.head
        while insn is not None:
            text = _strip_ctrl(ida_lines.tag_remove(insn.dstr() or ""))
            iea = int(insn.ea) if insn.ea != ida_idaapi.BADADDR else None
            parts = text.split(None, 1)
            toks = [{"text": "    ", "kind": "plain"}]
            if parts:
                mnem_kind = "branch_mnemonic" if _is_branch_mnemonic(parts[0]) else "mnemonic"
                toks.append({"text": parts[0], "kind": mnem_kind})
                if len(parts) > 1:
                    toks.append({"text": " ", "kind": "plain"})
                    toks.extend(_tokenize_disasm_plain(parts[1], is_first_token=False, is_branch=False))
            total_len = sum(len(t["text"]) for t in toks)
            lines.append({"line": line_idx, "ea": iea, "tokens": toks})
            if iea is not None:
                ea_map.append({"ea": iea, "line": line_idx, "col_start": 4, "col_end": total_len})
            line_idx += 1
            insn = insn.next

    return {
        "func_ea": int(f.start_ea),
        "func_name": func_name,
        "il_level": "microcode",
        "signature": f"// microcode for {func_name}",
        "lines": lines,
        "ea_map": ea_map,
        "lvars": [],
        "notice": None,
    }


def _format_hexrays_failure(hf):
    """Format an ida_hexrays.hexrays_failure_t into a concise diagnostic string."""
    if hf is None:
        return ""
    try:
        desc = (hf.desc() or "").strip()
    except Exception:
        desc = ""
    if not desc:
        try:
            desc = (getattr(hf, "str", "") or "").strip()
        except Exception:
            desc = ""
    if not desc and getattr(hf, "code", 0) == 0:
        return ""
    errea = getattr(hf, "errea", ida_idaapi.BADADDR)
    if errea is not None and errea != ida_idaapi.BADADDR:
        return f"0x{int(errea):x}: {desc}" if desc else f"0x{int(errea):x}: error {hf.code}"
    return desc or f"error {hf.code}"


def _rpc_decompile(params):
    global _HAS_HEXRAYS
    ea = _parse_ea(params["func_ea"])
    f = _get_func(ea)
    if f is None:
        raise LookupError(f"no function at 0x{ea:x}")
    func_ea = int(f.start_ea)
    func_name = ida_funcs.get_func_name(func_ea) or f"sub_{func_ea:x}"
    il_level = (params.get("il_level") or "pseudocode").lower()

    if not _HAS_HEXRAYS:
        try:
            _HAS_HEXRAYS = bool(ida_hexrays.init_hexrays_plugin())
        except Exception:
            _HAS_HEXRAYS = False
        _arm_sigint()
    if not _HAS_HEXRAYS:
        return _decompile_fallback(f, func_name, il_level, "Hex-Rays decompiler is not available for this binary.")

    if il_level == "microcode":
        try:
            return _decompile_microcode(f, func_name)
        except Exception as e:
            _arm_sigint()
            return _decompile_fallback(f, func_name, "microcode", f"Microcode failed: {e}")

    hf = ida_hexrays.hexrays_failure_t()
    decomp_flags = getattr(ida_hexrays, "DECOMP_NO_WAIT", 0)
    cfunc = None
    last_err = None

    try:
        cfunc = ida_hexrays.decompile(func_ea, hf, decomp_flags)
    except Exception as e:
        last_err = str(e)
    _arm_sigint()

    if cfunc is None and getattr(hf, "code", 0) == 0:
        # Retry with decompile_function / decompile_func if no explicit failure code was set.
        try:
            if hasattr(ida_hexrays, "decompile_function"):
                cfunc = ida_hexrays.decompile_function(func_ea, hf, decomp_flags)
            if cfunc is None and hasattr(ida_hexrays, "decompile_func"):
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore")
                    raw_f = ida_funcs.get_func(func_ea)
                if raw_f is not None:
                    cfunc = ida_hexrays.decompile_func(raw_f, hf, decomp_flags)
        except Exception as e:
            if not last_err:
                last_err = str(e)
        _arm_sigint()

    domain_pf = None
    if cfunc is None:
        try:
            domain_pf = _db().pseudocode.decompile(func_ea)
            for attr in ("raw_cfunc", "_raw", "cfunc", "_cfunc"):
                raw_cf = getattr(domain_pf, attr, None)
                if raw_cf is not None:
                    cfunc = raw_cf
                    break
        except Exception as e:
            if not last_err:
                last_err = str(e)
        _arm_sigint()

    if cfunc is None and domain_pf is not None:
        # ida_domain returned a PseudocodeFunction without exposing raw cfunc; tokenize its lines.
        try:
            raw_lines = domain_pf.to_text(remove_tags=False)
            tagged_mode = True
        except Exception:
            raw_lines = domain_pf.to_text()
            tagged_mode = False
        lines = []
        signature = ""
        for line_idx, raw_line in enumerate(raw_lines):
            if not signature:
                plain = _strip_ctrl(ida_lines.tag_remove(raw_line) if tagged_mode else raw_line).strip()
                if plain and not plain.startswith("//"):
                    signature = plain
            if tagged_mode:
                pline, _ = _parse_pseudo_line(line_idx, raw_line, [], [], set())
                lines.append(pline)
            else:
                lines.append(
                    {
                        "line": line_idx,
                        "ea": func_ea if line_idx == 0 else None,
                        "tokens": _tokenize_pseudo_text(raw_line, "plain", set(), ""),
                    }
                )
        return {
            "func_ea": func_ea,
            "func_name": func_name,
            "il_level": "pseudocode",
            "signature": signature or func_name,
            "lines": lines,
            "ea_map": [],
            "lvars": [],
            "notice": None,
        }

    if cfunc is None:
        hf_msg = _format_hexrays_failure(hf)
        reason = hf_msg or last_err or "unknown Hex-Rays failure"
        return _decompile_fallback(f, func_name, "pseudocode", f"Decompilation failed ({reason}); showing disassembly")

    sv = cfunc.get_pseudocode()
    treeitems = list(cfunc.treeitems)
    lvars, lvar_names = _extract_lvars(cfunc)
    lvar_set = {lv["name"] for lv in lvars}

    lines = []
    ea_map = []
    signature = ""
    for line_idx, sline in enumerate(sv):
        tagged = sline.line or ""
        if not signature:
            plain = _strip_ctrl(ida_lines.tag_remove(tagged)).strip()
            if plain and not plain.startswith("//"):
                signature = plain
        pline, spans = _parse_pseudo_line(line_idx, tagged, treeitems, lvar_names, lvar_set)
        lines.append(pline)
        ea_map.extend(spans)

    return {
        "func_ea": func_ea,
        "func_name": func_name,
        "il_level": "pseudocode",
        "signature": signature or func_name,
        "lines": lines,
        "ea_map": ea_map,
        "lvars": lvars,
        "notice": None,
    }


# ---------------------------------------------------------------------------
# Paginated Navigator Tables
# ---------------------------------------------------------------------------


def _rpc_list_functions(params):
    _db()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(5000, int(params.get("limit") or 200)))
    rx = _regex(params.get("filter"))
    sort = (params.get("sort") or "address").lower()
    need_xrefs_all = sort == "xrefs_desc"

    entries = []
    for f in _funcs():
        start_ea = int(f.start_ea)
        end_ea = int(f.end_ea)
        name = ida_funcs.get_func_name(start_ea) or f"sub_{start_ea:x}"
        dem = _demangle(name)
        if rx is not None and not (rx.search(name) or (dem and rx.search(dem)) or rx.search(f"0x{start_ea:x}")):
            continue
        size = max(0, int(f.size()))
        xrefs = _count_xrefs_to(start_ea) if need_xrefs_all else 0
        entries.append((start_ea, end_ea, name, dem, size, getattr(f, "flags", 0), xrefs))

    if sort == "name":
        entries.sort(key=lambda e: (e[3] or e[2]).lower())
    elif sort == "size_desc":
        entries.sort(key=lambda e: (-e[4], e[0]))
    elif sort == "xrefs_desc":
        entries.sort(key=lambda e: (-e[6], e[0]))
    else:
        entries.sort(key=lambda e: e[0])

    total = len(entries)
    page = entries[offset : offset + limit]
    items = []
    for start_ea, end_ea, name, dem, size, fflags, xrefs in page:
        flags_list = []
        if fflags & ida_funcs.FUNC_LIB:
            flags_list.append("lib")
        if fflags & ida_funcs.FUNC_THUNK:
            flags_list.append("thunk")
        if fflags & ida_funcs.FUNC_NORET:
            flags_list.append("noreturn")
        if not flags_list:
            flags_list.append("user")
        items.append(
            {
                "ea": start_ea,
                "end_ea": end_ea,
                "name": name,
                "demangled": dem,
                "size": size,
                "seg": _seg_name_at(start_ea),
                "flags": flags_list,
                "xrefs": xrefs if need_xrefs_all else _count_xrefs_to(start_ea),
            }
        )
    return {"total": total, "offset": offset, "items": items}


def _string_encoding(strtype, text):
    try:
        width = ida_nalt.get_strtype_bpu(strtype)
    except Exception:
        width = 1
    if width == 2:
        return "utf16be" if _detect_endian() == "big" else "utf16le"
    if width == 4:
        return "utf32"
    layout = strtype & getattr(ida_nalt, "STRLYT_MASK", 0xFF)
    if layout and layout != getattr(ida_nalt, "STRLYT_TERMCHR", 0):
        return "pascal"
    return "ascii" if text.isascii() else "utf8"


def _rpc_list_strings(params):
    db = _db()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(5000, int(params.get("limit") or 200)))
    rx = _regex(params.get("filter"))
    sort = (params.get("sort") or "address").lower()
    need_xrefs_all = sort == "xrefs_desc"

    entries = []
    for item in db.strings.get_all():
        ea = int(item.address)
        length = max(0, int(item.length))
        stype = int(item.internal_type)
        raw = ida_bytes.get_strlit_contents(ea, length, stype) or b""
        text = raw.decode("utf-8", "replace")
        if rx is not None and not (rx.search(text) or rx.search(f"0x{ea:x}")):
            continue
        xrefs = _count_xrefs_to(ea) if need_xrefs_all else 0
        entries.append((ea, text, length, stype, xrefs))

    if sort == "name":
        entries.sort(key=lambda e: e[1].lower())
    elif sort == "size_desc":
        entries.sort(key=lambda e: (-e[2], e[0]))
    elif sort == "xrefs_desc":
        entries.sort(key=lambda e: (-e[4], e[0]))
    else:
        entries.sort(key=lambda e: e[0])

    total = len(entries)
    page = entries[offset : offset + limit]
    items = [
        {
            "ea": ea,
            "text": text,
            "len": length,
            "encoding": _string_encoding(stype, text),
            "seg": _seg_name_at(ea),
            "xrefs": xrefs if need_xrefs_all else _count_xrefs_to(ea),
        }
        for ea, text, length, stype, xrefs in page
    ]
    return {"total": total, "offset": offset, "items": items}


def _rpc_list_imports(params):
    db = _db()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(5000, int(params.get("limit") or 200)))
    rx = _regex(params.get("filter"))
    sort = (params.get("sort") or "address").lower()
    need_xrefs_all = sort == "xrefs_desc"

    entries = []
    for imp in db.imports.get_all_imports():
        ea = int(imp.address)
        mod = imp.module_name or ""
        name = imp.name or f"#{imp.ordinal}"
        ordinal = int(imp.ordinal) if getattr(imp, "ordinal", None) not in (None, 0) else None
        if rx is not None and not (rx.search(f"{mod}!{name}") or rx.search(f"0x{ea:x}")):
            continue
        xrefs = _count_xrefs_to(ea) if need_xrefs_all else 0
        entries.append((ea, mod, name, ordinal, xrefs))

    if sort == "name":
        entries.sort(key=lambda e: (e[2].lower(), e[1].lower()))
    elif sort == "xrefs_desc":
        entries.sort(key=lambda e: (-e[4], e[0]))
    else:
        entries.sort(key=lambda e: e[0])

    total = len(entries)
    page = entries[offset : offset + limit]
    items = [
        {
            "ea": ea,
            "module": mod,
            "name": name,
            "ordinal": ordinal,
            "xrefs": xrefs if need_xrefs_all else _count_xrefs_to(ea),
        }
        for ea, mod, name, ordinal, xrefs in page
    ]
    return {"total": total, "offset": offset, "items": items}


def _rpc_list_exports(params):
    db = _db()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(5000, int(params.get("limit") or 200)))
    rx = _regex(params.get("filter"))
    sort = (params.get("sort") or "address").lower()

    entries = []
    for e in db.entries.get_all():
        ea = int(e.address)
        name = e.name or f"ord_{e.ordinal}"
        ordinal = int(e.ordinal) if getattr(e, "ordinal", None) is not None else None
        fwd = getattr(e, "forwarder_name", None) or None
        if rx is not None and not (rx.search(name) or (fwd and rx.search(fwd)) or rx.search(f"0x{ea:x}")):
            continue
        entries.append((ea, name, ordinal, fwd))

    if sort == "name":
        entries.sort(key=lambda e: e[1].lower())
    else:
        entries.sort(key=lambda e: e[0])

    total = len(entries)
    page = entries[offset : offset + limit]
    items = [
        {"ea": ea, "name": name, "ordinal": ordinal, "forwarder": fwd}
        for ea, name, ordinal, fwd in page
    ]
    return {"total": total, "offset": offset, "items": items}


# ---------------------------------------------------------------------------
# Local Types (ida_typeinf)
# ---------------------------------------------------------------------------


def _type_kind(tif):
    if tif.is_union():
        return "union"
    if tif.is_struct():
        return "struct"
    if tif.is_enum():
        return "enum"
    return "typedef"


def _tif_size(tif):
    sz = tif.get_size()
    badsize = getattr(ida_typeinf, "BADSIZE", 0xFFFFFFFFFFFFFFFF)
    if sz is None or sz == badsize or sz < 0 or sz >= (1 << 63):
        return 0
    return int(sz)


def _tif_summary_details(tif):
    kind = _type_kind(tif)
    size = _tif_size(tif)
    align = 0
    member_count = 0
    if kind in ("struct", "union"):
        udt = ida_typeinf.udt_type_data_t()
        if tif.get_udt_details(udt):
            member_count = int(udt.size())
            align = max(0, int(getattr(udt, "effalign", 0) or 0))
    elif kind == "enum":
        edt = ida_typeinf.enum_type_data_t()
        if tif.get_enum_details(edt):
            member_count = int(edt.size())
            align = size if size in (1, 2, 4, 8) else 0
    if align == 0 and hasattr(tif, "get_alignment"):
        try:
            a = int(tif.get_alignment())
            if a > 0:
                align = a
        except Exception:
            pass
    return kind, size, align, member_count


def _rpc_list_types(params):
    _db()
    offset = max(0, int(params.get("offset") or 0))
    limit = max(1, min(5000, int(params.get("limit") or 200)))
    rx = _regex(params.get("filter"))

    til = ida_typeinf.get_idati()
    if til is None:
        return {"total": 0, "offset": offset, "items": []}

    limit_ord = _ordinal_limit(til)
    entries = []
    for ordinal in range(1, limit_ord):
        tif = ida_typeinf.tinfo_t()
        if not tif.get_numbered_type(til, ordinal):
            continue
        name = tif.get_type_name() or ""
        if not name:
            continue
        if rx is not None and not rx.search(name):
            continue
        kind, size, align, member_count = _tif_summary_details(tif)
        entries.append(
            {
                "name": name,
                "kind": kind,
                "size": size,
                "align": align,
                "member_count": member_count,
            }
        )

    entries.sort(key=lambda e: e["name"].lower())
    total = len(entries)
    return {"total": total, "offset": offset, "items": entries[offset : offset + limit]}


def _rpc_type_detail(params):
    _db()
    name = (params.get("name") or "").strip()
    if not name:
        raise ValueError("type_detail requires a type name")
    til = ida_typeinf.get_idati()
    if til is None:
        raise LookupError(f"no local type library available")

    tif = ida_typeinf.tinfo_t()
    if not tif.get_named_type(til, name):
        raise LookupError(f"type not found: {name}")

    kind, size, align, _ = _tif_summary_details(tif)
    pr_flags = (
        getattr(ida_typeinf, "PRTYPE_MULTI", 0)
        | getattr(ida_typeinf, "PRTYPE_TYPE", 0)
        | getattr(ida_typeinf, "PRTYPE_SEMI", 0)
        | getattr(ida_typeinf, "PRTYPE_DEF", 0)
    )
    try:
        c_decl = tif._print(name, pr_flags) or str(tif)
    except Exception:
        c_decl = str(tif)

    members = []
    if kind in ("struct", "union"):
        udt = ida_typeinf.udt_type_data_t()
        if tif.get_udt_details(udt):
            for udm in udt:
                m_off = max(0, int(udm.offset) // 8)
                m_sz = max(0, int(udm.size) // 8)
                m_cmt = getattr(udm, "cmt", None) or None
                members.append(
                    {
                        "offset": m_off,
                        "name": udm.name or "",
                        "ty": str(udm.type),
                        "size": m_sz,
                        "comment": m_cmt,
                    }
                )
    elif kind == "enum":
        edt = ida_typeinf.enum_type_data_t()
        if tif.get_enum_details(edt):
            for edm in edt:
                m_val = int(edm.value) & 0xFFFFFFFFFFFFFFFF
                m_cmt = getattr(edm, "cmt", None) or None
                members.append(
                    {
                        "offset": m_val,
                        "name": edm.name or "",
                        "ty": "",
                        "size": size,
                        "comment": m_cmt,
                    }
                )

    return {
        "name": name,
        "kind": kind,
        "size": size,
        "align": align,
        "c_decl": c_decl,
        "members": members,
    }


# ---------------------------------------------------------------------------
# Xrefs, Bytes, EA Info, Search, Patched Bytes
# ---------------------------------------------------------------------------


def _xref_kind_label(xtype, is_code):
    if is_code:
        if xtype in (ida_xref.fl_CN, ida_xref.fl_CF):
            return "call"
        if xtype in (ida_xref.fl_JN, ida_xref.fl_JF):
            return "jump"
        return "jump"
    if xtype == ida_xref.dr_R:
        return "read"
    if xtype == ida_xref.dr_W:
        return "write"
    if xtype == ida_xref.dr_O:
        return "offset"
    return "data"


def _ea_preview(ea):
    tagged = ida_lines.generate_disasm_line(ea, 0) or ""
    plain = ida_lines.tag_remove(tagged).strip()
    if plain:
        return " ".join(plain.split())
    return name_of(ea)


def _rpc_xrefs(params):
    _db()
    ea = _parse_ea(params["ea"])
    max_entries = 500

    to_list = []
    xb = ida_xref.xrefblk_t()
    ok = xb.first_to(ea, ida_xref.XREF_NOFLOW)
    while ok and len(to_list) < max_entries:
        if xb.type != ida_xref.fl_F:
            src = int(xb.frm)
            to_list.append(
                {
                    "ea": src,
                    "func": _func_name(src),
                    "kind": _xref_kind_label(xb.type, bool(xb.iscode)),
                    "preview": _ea_preview(src),
                }
            )
        ok = xb.next_to()

    from_list = []
    f = _get_func(ea)
    sources = list(idautils.FuncItems(f.start_ea)) if f is not None and int(f.start_ea) == ea else [ea]
    seen_from = set()
    for src in sources:
        if len(from_list) >= max_entries:
            break
        xb = ida_xref.xrefblk_t()
        ok = xb.first_from(src, ida_xref.XREF_NOFLOW)
        while ok and len(from_list) < max_entries:
            if xb.type != ida_xref.fl_F and xb.to != ida_idaapi.BADADDR:
                dst = int(xb.to)
                kind = _xref_kind_label(xb.type, bool(xb.iscode))
                key = (dst, kind)
                if key not in seen_from:
                    seen_from.add(key)
                    from_list.append(
                        {
                            "ea": dst,
                            "func": _func_name(dst),
                            "kind": kind,
                            "preview": _ea_preview(dst),
                        }
                    )
            ok = xb.next_from()

    return {"ea": int(ea), "name": name_of(ea), "to": to_list, "from": from_list}


def _rpc_read_bytes(params):
    _db()
    ea = _parse_ea(params["ea"])
    size = max(0, min(1024 * 1024, int(params.get("size") or 0)))
    raw = ida_bytes.get_bytes(ea, size) or b""
    return {
        "ea": int(ea),
        "bytes": list(raw),
        "file_offset": _file_offset(ea),
    }


def _rpc_ea_info(params):
    _db()
    ea = _parse_ea(params["ea"])
    name = ida_name.get_name(ea) or None
    dem = _demangle(name) if name else None
    f = _get_func(ea)
    func_ea = int(f.start_ea) if f is not None else None
    func_name = ida_funcs.get_func_name(func_ea) if func_ea is not None else None

    ty = None
    tif = ida_typeinf.tinfo_t()
    if ida_nalt.get_tinfo(tif, ea):
        ty = str(tif)

    cmt = ida_bytes.get_cmt(ea, False) or None
    rpt = ida_bytes.get_cmt(ea, True) or None
    raw = ida_bytes.get_bytes(ea, 16) or b""

    return {
        "ea": int(ea),
        "file_offset": _file_offset(ea),
        "seg": _seg_name_at(ea),
        "name": name,
        "demangled": dem,
        "func_name": func_name,
        "func_ea": func_ea,
        "ty": ty,
        "comment": cmt,
        "rpt_comment": rpt,
        "raw_bytes": list(raw),
    }


def _search_bytes(query, limit):
    """Search hex byte pattern with ?? wildcards across mapped segments."""
    tokens = query.replace(",", " ").split()
    if len(tokens) == 1 and len(tokens[0]) > 2 and len(tokens[0]) % 2 == 0:
        s = tokens[0]
        tokens = [s[i : i + 2] for i in range(0, len(s), 2)]
    pattern = []
    mask = []
    ida_pat_parts = []
    for tok in tokens:
        t = tok.strip()
        if not t:
            continue
        if t in ("?", "??"):
            pattern.append(0)
            mask.append(0)
            ida_pat_parts.append("?")
        else:
            b = int(t, 16)
            if not 0 <= b <= 0xFF:
                raise ValueError(f"invalid hex byte: {t}")
            pattern.append(b)
            mask.append(0xFF)
            ida_pat_parts.append(f"{b:02X}")
    if not pattern:
        return []

    hits = []
    ida_pat = " ".join(ida_pat_parts)
    use_find_bytes = hasattr(ida_bytes, "find_bytes")

    for seg_name, start_ea, end_ea, _perm, _sclass, _bitness in _segments_full():
        if len(hits) >= limit:
            break
        if use_find_bytes:
            cur = start_ea
            while cur < end_ea and len(hits) < limit:
                found = ida_bytes.find_bytes(
                    ida_pat,
                    cur,
                    range_end=end_ea,
                    flags=getattr(ida_bytes, "BIN_SEARCH_FORWARD", 0),
                )
                if found == ida_idaapi.BADADDR or found < cur or found >= end_ea:
                    break
                fea = int(found)
                hits.append(
                    {
                        "ea": fea,
                        "context": _func_name(fea) or seg_name,
                        "preview": _ea_preview(fea),
                    }
                )
                cur = fea + 1
            continue

        # Portable fallback: chunked scan over segment bytes
        chunk_size = 1024 * 1024
        pat_len = len(pattern)
        pos = start_ea
        while pos < end_ea and len(hits) < limit:
            read_len = min(end_ea - pos, chunk_size + pat_len - 1)
            data = ida_bytes.get_bytes(pos, read_len)
            if not data or len(data) < pat_len:
                pos += chunk_size
                continue
            limit_i = len(data) - pat_len + 1
            first_b, first_m = pattern[0], mask[0]
            for i in range(limit_i):
                if (data[i] & first_m) != first_b:
                    continue
                matched = True
                for j in range(1, pat_len):
                    if (data[i + j] & mask[j]) != pattern[j]:
                        matched = False
                        break
                if matched:
                    fea = pos + i
                    hits.append(
                        {
                            "ea": int(fea),
                            "context": _func_name(fea) or seg_name,
                            "preview": _ea_preview(fea),
                        }
                    )
                    if len(hits) >= limit:
                        break
            pos += chunk_size
    return hits


def _search_immediate(query, limit):
    db = _db()
    s = query.strip()
    val = int(s, 16) if s[:2].lower() == "0x" else int(s, 0)
    hits = []
    cur = int(db.minimum_ea)
    max_ea = int(db.maximum_ea)
    flags = ida_search.SEARCH_DOWN | ida_search.SEARCH_NEXT
    first = True
    while cur < max_ea and len(hits) < limit:
        res = ida_search.find_imm(cur, ida_search.SEARCH_DOWN if first else flags, val)
        first = False
        fea = res[0] if isinstance(res, tuple) else res
        if fea == ida_idaapi.BADADDR or fea >= max_ea:
            break
        fea = int(fea)
        hits.append(
            {
                "ea": fea,
                "context": _func_name(fea) or _seg_name_at(fea),
                "preview": _ea_preview(fea),
            }
        )
        cur = fea
    return hits


def _search_text(query, limit):
    db = _db()
    rx = _regex(query)
    if rx is None:
        return []
    hits = []
    seen = set()

    # 1. Names
    for ea, name in idautils.Names():
        if len(hits) >= limit:
            return hits
        dem = _demangle(name)
        if rx.search(name) or (dem and rx.search(dem)):
            iea = int(ea)
            if iea not in seen:
                seen.add(iea)
                hits.append(
                    {
                        "ea": iea,
                        "context": _func_name(iea) or _seg_name_at(iea),
                        "preview": dem or name,
                    }
                )

    # 2. Strings
    for item in db.strings.get_all():
        if len(hits) >= limit:
            return hits
        iea = int(item.address)
        if iea in seen:
            continue
        raw = ida_bytes.get_strlit_contents(iea, item.length, item.internal_type) or b""
        text = raw.decode("utf-8", "replace")
        if rx.search(text):
            seen.add(iea)
            hits.append(
                {
                    "ea": iea,
                    "context": _seg_name_at(iea),
                    "preview": json.dumps(text[:160], ensure_ascii=False),
                }
            )

    # 3. Disassembly lines (bounded scan across code items)
    checked = 0
    max_scan = 200_000
    for seg_name, start_ea, end_ea, _perm, _sclass, _bitness in _segments_full():
        if len(hits) >= limit or checked >= max_scan:
            break
        ea = start_ea
        while ea < end_ea and len(hits) < limit and checked < max_scan:
            flags = ida_bytes.get_flags(ea)
            if ida_bytes.is_code(flags):
                checked += 1
                if ea not in seen:
                    plain = ida_lines.tag_remove(ida_lines.generate_disasm_line(ea, 0) or "")
                    if rx.search(plain):
                        seen.add(ea)
                        hits.append(
                            {
                                "ea": int(ea),
                                "context": _func_name(ea) or seg_name,
                                "preview": " ".join(plain.split()),
                            }
                        )
                ea += max(1, int(ida_bytes.get_item_size(ea)))
            elif ida_bytes.is_data(flags):
                ea += max(1, int(ida_bytes.get_item_size(ea)))
            else:
                ea = _next_defined(ea, end_ea)
    return hits


def _rpc_search(params):
    _db()
    kind = (params.get("kind") or "text").lower()
    query = (params.get("query") or "").strip()
    limit = max(1, min(1000, int(params.get("limit") or 100)))
    if not query:
        return []
    if kind == "bytes":
        return _search_bytes(query, limit)
    if kind == "immediate":
        return _search_immediate(query, limit)
    if kind == "text":
        return _search_text(query, limit)
    raise ValueError(f"unknown search kind: {kind}")


def _rpc_patched_bytes(params):
    db = _db()
    out = []

    def _visit(ea, fpos, org_val, patch_val):
        out.append(
            {
                "ea": int(ea),
                "original": int(org_val) & 0xFF,
                "patched": int(patch_val) & 0xFF,
            }
        )
        return 0

    ida_bytes.visit_patched_bytes(db.minimum_ea, db.maximum_ea, _visit)
    return out


# ---------------------------------------------------------------------------
# Mutation RPCs (returning MutationResult)
# ---------------------------------------------------------------------------


def _rpc_rename(params):
    ea = resolve(params["target"])
    new_name = params["name"]
    if not ida_name.set_name(ea, new_name, ida_name.SN_CHECK | ida_name.SN_NOWARN):
        raise ValueError(f"rename failed at 0x{ea:x}")
    _mark_cfunc_dirty_if_needed(ea)
    _invalidate_linear_cache()
    actual = ida_name.get_name(ea) or new_name
    return {
        "ea": int(ea),
        "summary": f"Renamed 0x{ea:x} to {actual}",
        "invalidated": ["disasm", "cfg", "pseudo", "functions", "tables"],
    }


def _rpc_rename_lvar(params):
    _db()
    ea = _parse_ea(params["func_ea"])
    old_name = params["old_name"]
    new_name = params["new_name"]
    f = _get_func(ea)
    if f is None:
        raise LookupError(f"no function at 0x{ea:x}")
    func_ea = int(f.start_ea)
    if not _HAS_HEXRAYS:
        raise RuntimeError("Hex-Rays decompiler is not available")
    ok = ida_hexrays.rename_lvar(func_ea, old_name, new_name)
    if not ok:
        # Ensure cfunc is initialized and retry
        ida_hexrays.decompile(func_ea)
        _arm_sigint()
        ok = ida_hexrays.rename_lvar(func_ea, old_name, new_name)
    if not ok:
        raise ValueError(f"failed to rename local variable {old_name!r} to {new_name!r} at 0x{func_ea:x}")
    _mark_dirty()
    ida_hexrays.mark_cfunc_dirty(func_ea)
    return {
        "ea": func_ea,
        "summary": f"Renamed {old_name} to {new_name}",
        "invalidated": ["pseudo"],
    }


def _rpc_comment(params):
    _db()
    target = params.get("ea") if "ea" in params else params.get("target")
    ea = _parse_ea(target)
    text = params.get("text") or ""
    repeatable = bool(params.get("repeatable", False))
    kind = (params.get("kind") or ("repeatable" if repeatable else "regular")).lower()

    if kind == "anterior":
        if text:
            ida_lines.update_extra_cmt(ea, ida_lines.E_PREV, text)
        else:
            ida_lines.del_extra_cmt(ea, ida_lines.E_PREV)
        _invalidate_linear_cache()
        return {
            "ea": int(ea),
            "summary": f"Updated anterior comment at 0x{ea:x}",
            "invalidated": ["disasm", "cfg"],
        }
    if kind == "posterior":
        if text:
            ida_lines.update_extra_cmt(ea, ida_lines.E_NEXT, text)
        else:
            ida_lines.del_extra_cmt(ea, ida_lines.E_NEXT)
        _invalidate_linear_cache()
        return {
            "ea": int(ea),
            "summary": f"Updated posterior comment at 0x{ea:x}",
            "invalidated": ["disasm", "cfg"],
        }
    if kind == "pseudo":
        if not _HAS_HEXRAYS:
            raise RuntimeError("Hex-Rays decompiler is not available")
        f = _get_func(ea)
        if f is None:
            raise LookupError(f"no function at 0x{ea:x}")
        cfunc = ida_hexrays.decompile(int(f.start_ea))
        _arm_sigint()
        if cfunc is None:
            raise RuntimeError(f"decompile failed at 0x{f.start_ea:x}")
        tl = ida_hexrays.treeloc_t()
        tl.ea = ea
        tl.itp = ida_hexrays.ITP_SEMI
        cfunc.set_user_cmt(tl, text)
        cfunc.save_user_cmts()
        _mark_dirty()
        return {
            "ea": int(ea),
            "summary": f"Updated pseudocode comment at 0x{ea:x}",
            "invalidated": ["pseudo"],
        }

    rpt = kind == "repeatable" or repeatable
    if not ida_bytes.set_cmt(ea, text, rpt):
        raise ValueError(f"comment failed at 0x{ea:x}")
    f = _get_func(ea)
    if f is not None and int(f.start_ea) == ea:
        _set_func_cmt(ea, text, rpt)
    return {
        "ea": int(ea),
        "summary": f"Updated comment at 0x{ea:x}",
        "invalidated": ["disasm", "cfg", "pseudo"],
    }


def _rpc_set_type(params):
    res = set_type(params["target"], params["decl"])
    ea = int(res["ea"], 16)
    return {
        "ea": ea,
        "summary": f"Applied type {res['type']} at 0x{ea:x}",
        "invalidated": ["disasm", "cfg", "pseudo", "types"],
    }


def _rpc_upsert_type(params):
    _db()
    decl = (params.get("decl") or "").strip()
    if not decl:
        raise ValueError("upsert_type requires a C declaration")
    if not decl.endswith(";"):
        decl += ";"
    til = ida_typeinf.get_idati()
    if til is None:
        raise RuntimeError("no local type library available")
    errors = ida_typeinf.parse_decls(til, decl, None, ida_typeinf.HTI_DCL)
    if errors:
        raise ValueError(f"failed to parse type declaration ({errors} error(s))")
    _mark_dirty()
    return {
        "ea": None,
        "summary": "Updated local type",
        "invalidated": ["types", "disasm", "pseudo"],
    }


def _rpc_delete_type(params):
    _db()
    name = (params.get("name") or "").strip()
    if not name:
        raise ValueError("delete_type requires a type name")
    til = ida_typeinf.get_idati()
    if til is None:
        raise RuntimeError("no local type library available")
    ok = False
    if hasattr(ida_typeinf, "del_named_type"):
        ok = bool(ida_typeinf.del_named_type(til, name, ida_typeinf.NTF_TYPE))
    if not ok:
        ordinal = ida_typeinf.get_type_ordinal(til, name)
        if ordinal > 0 and hasattr(ida_typeinf, "del_numbered_type"):
            ok = bool(ida_typeinf.del_numbered_type(til, ordinal))
    if not ok:
        raise LookupError(f"could not delete type: {name}")
    _mark_dirty()
    return {
        "ea": None,
        "summary": f"Deleted type {name}",
        "invalidated": ["types", "disasm", "pseudo"],
    }


def _rpc_make_code(params):
    _db()
    ea = _parse_ea(params["ea"])
    length = ida_ua.create_insn(ea)
    if not length:
        raise ValueError(f"cannot create instruction at 0x{ea:x}")
    ida_auto.auto_wait()
    _arm_sigint()
    _invalidate_linear_cache()
    return {
        "ea": int(ea),
        "summary": f"Defined code at 0x{ea:x} ({length} bytes)",
        "invalidated": ["disasm", "cfg", "nav_band"],
    }


def _rpc_make_data(params):
    _db()
    ea = _parse_ea(params["ea"])
    size = int(params.get("size") or 1)
    creators = {
        1: ida_bytes.create_byte,
        2: ida_bytes.create_word,
        4: ida_bytes.create_dword,
        8: ida_bytes.create_qword,
    }
    creator = creators.get(size)
    if creator is None:
        raise ValueError(f"unsupported data size: {size} (expected 1, 2, 4, or 8)")
    if not creator(ea, size, True):
        ida_bytes.del_items(ea, ida_bytes.DELIT_SIMPLE, size)
        if not creator(ea, size, True):
            raise ValueError(f"cannot define {size}-byte data at 0x{ea:x}")
    _invalidate_linear_cache()
    return {
        "ea": int(ea),
        "summary": f"Defined {size}-byte data at 0x{ea:x}",
        "invalidated": ["disasm", "nav_band"],
    }


def _rpc_make_string(params):
    _db()
    ea = _parse_ea(params["ea"])
    if not ida_bytes.create_strlit(ea, 0, ida_nalt.STRTYPE_C):
        raise ValueError(f"cannot define string at 0x{ea:x}")
    _invalidate_linear_cache()
    return {
        "ea": int(ea),
        "summary": f"Defined string at 0x{ea:x}",
        "invalidated": ["disasm", "strings", "nav_band"],
    }


def _rpc_make_array(params):
    _db()
    ea = _parse_ea(params["ea"])
    count = int(params.get("count") or 0)
    if count < 1:
        raise ValueError("array count must be >= 1")
    flags = ida_bytes.get_flags(ea)
    if not ida_bytes.is_data(flags):
        ida_bytes.create_byte(ea, 1, True)
        flags = ida_bytes.get_flags(ea)
    elem_size = max(1, int(ida_bytes.get_item_size(ea)))
    data_flag = flags & ida_bytes.DT_TYPE
    if not data_flag:
        data_flag = ida_bytes.FF_BYTE
    if not ida_bytes.create_data(ea, data_flag, elem_size * count, ida_idaapi.BADADDR):
        raise ValueError(f"cannot create array of {count} items at 0x{ea:x}")
    _invalidate_linear_cache()
    return {
        "ea": int(ea),
        "summary": f"Defined array[{count}] at 0x{ea:x}",
        "invalidated": ["disasm", "nav_band"],
    }


def _rpc_undefine(params):
    _db()
    ea = _parse_ea(params["ea"])
    if not ida_bytes.del_items(ea, ida_bytes.DELIT_SIMPLE, 1):
        raise ValueError(f"cannot undefine item at 0x{ea:x}")
    _invalidate_linear_cache()
    return {
        "ea": int(ea),
        "summary": f"Undefined item at 0x{ea:x}",
        "invalidated": ["disasm", "cfg", "functions", "strings", "nav_band"],
    }


def _rpc_make_function(params):
    target = params.get("ea") if "ea" in params else params.get("target")
    res = make_function(target)
    ea = int(res["ea"], 16)
    return {
        "ea": ea,
        "summary": f"Created function {res['name']} at 0x{ea:x}",
        "invalidated": ["disasm", "cfg", "functions", "nav_band"],
    }


def _rpc_set_operand_repr(params):
    _db()
    ea = _parse_ea(params["ea"])
    op_index = int(params.get("op_index") or 0)
    rep = (params.get("repr") or "hex").lower()
    if rep == "hex":
        ok = ida_bytes.op_hex(ea, op_index)
    elif rep == "decimal":
        ok = ida_bytes.op_dec(ea, op_index)
    elif rep == "char":
        ok = ida_bytes.op_chr(ea, op_index)
    elif rep == "binary":
        ok = ida_bytes.op_bin(ea, op_index)
    elif rep == "offset":
        ok = ida_offset.op_plain_offset(ea, op_index, 0)
    elif rep == "negate":
        ok = ida_bytes.toggle_sign(ea, op_index)
    elif rep == "invert":
        ok = ida_bytes.toggle_bnot(ea, op_index)
    else:
        raise ValueError(f"unknown operand representation: {rep}")
    if not ok:
        raise ValueError(f"failed to change operand {op_index} to {rep} at 0x{ea:x}")
    return {
        "ea": int(ea),
        "summary": f"Changed operand {op_index} at 0x{ea:x} to {rep}",
        "invalidated": ["disasm", "cfg"],
    }


def _rpc_patch_bytes(params):
    _db()
    ea = _parse_ea(params["ea"])
    raw = bytes(int(b) & 0xFF for b in (params.get("bytes") or ()))
    if not raw:
        raise ValueError("patch_bytes requires at least one byte")
    ida_bytes.patch_bytes(ea, raw)
    _invalidate_caches()
    _mark_cfunc_dirty_if_needed(ea)
    return {
        "ea": int(ea),
        "summary": f"Patched {len(raw)} byte(s) at 0x{ea:x}",
        "invalidated": ["disasm", "cfg", "pseudo", "bytes"],
    }


def _rpc_undo(params):
    _db()
    if ida_undo is None or not hasattr(ida_undo, "perform_undo"):
        raise RuntimeError("undo is not supported by this IDA version")
    if not ida_undo.perform_undo():
        raise RuntimeError("nothing to undo")
    _invalidate_caches()
    return {
        "ea": None,
        "summary": "Undid last database action",
        "invalidated": ["all"],
    }


def _rpc_redo(params):
    _db()
    if ida_undo is None or not hasattr(ida_undo, "perform_redo"):
        raise RuntimeError("redo is not supported by this IDA version")
    if not ida_undo.perform_redo():
        raise RuntimeError("nothing to redo")
    _invalidate_caches()
    return {
        "ea": None,
        "summary": "Redid database action",
        "invalidated": ["all"],
    }


def _rpc_exec(params):
    code = params.get("code") or ""
    buf = io.StringIO()
    value = None
    error = None
    try:
        tree = ast.parse(code, _EXEC_FILE, "exec")
        last = None
        if tree.body and isinstance(tree.body[-1], ast.Expr):
            last = ast.Expression(tree.body.pop().value)
        _arm_sigint()
        with redirect_stdout(buf), redirect_stderr(buf):
            if tree.body:
                exec(compile(tree, _EXEC_FILE, "exec"), NS)
            if last is not None:
                v = eval(compile(last, _EXEC_FILE, "eval"), NS)
                if v is not None:
                    value = repr(v)
    except KeyboardInterrupt:
        error = "KeyboardInterrupt: interrupted (timeout or cancel)"
    except BaseException:
        error = traceback.format_exc()
    _invalidate_caches()
    return {"output": buf.getvalue(), "value": value, "error": error, "invalidated": ["all"]}


def _rpc_save(params):
    global _DIRTY
    _db()
    p = _idb_path()
    if not p or not ida_loader.save_database(p, 0):
        raise RuntimeError("save failed")
    _DIRTY = False
    return {"path": p}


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
    "rename": _rpc_rename,
    "rename_lvar": _rpc_rename_lvar,
    "comment": _rpc_comment,
    "set_type": _rpc_set_type,
    "upsert_type": _rpc_upsert_type,
    "delete_type": _rpc_delete_type,
    "make_code": _rpc_make_code,
    "make_data": _rpc_make_data,
    "make_string": _rpc_make_string,
    "make_array": _rpc_make_array,
    "undefine": _rpc_undefine,
    "make_function": _rpc_make_function,
    "set_operand_repr": _rpc_set_operand_repr,
    "patch_bytes": _rpc_patch_bytes,
    "undo": _rpc_undo,
    "redo": _rpc_redo,
    "exec": _rpc_exec,
    "save": _rpc_save,
}


# ---------------------------------------------------------------------------
# Protocol loop
# ---------------------------------------------------------------------------


def _error(e):
    message = "interrupted" if isinstance(e, KeyboardInterrupt) else str(e) or type(e).__name__
    return {"type": type(e).__name__, "message": message}


def _send(frame):
    data = (json.dumps(frame, ensure_ascii=False, default=str) + "\n").encode("utf-8")
    with _conn_lock:
        conn = _conn
        if conn is None:
            # The supervisor is gone; after it reconnects it asks `status` instead.
            return
        if _WINDOWS:
            _sendall(conn, data)
            return
        # Defer SIGINT while writing so a late interrupt cannot truncate a frame; it is
        # delivered after unblocking and swallowed by the idle loop.
        signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGINT})
        try:
            _sendall(conn, data)
        finally:
            signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGINT})


def _sendall(conn, data):
    try:
        conn.sendall(data)
    except OSError:
        traceback.print_exc()


# Windows cannot deliver SIGINT to one child process (kill terminates it), so the supervisor writes
# `{"interrupt": <id>}` to the socket instead. The connection's reader thread schedules
# KeyboardInterrupt in the main thread (at most once) while that request runs. Scheduling is
# asynchronous, so `_run` absorbs a pending interrupt before the response is written: it can
# never truncate a frame or hit the next request.
_WINDOWS = sys.platform == "win32"
# How long `_run` spins for a scheduled interrupt the request's own code already swallowed.
_INTERRUPT_ABSORB_S = 0.5
# How long the worker keeps its database open with no supervisor connected before it saves and exits.
_ORPHAN_S = 600.0
_requests = queue.Queue()
_running_lock = threading.Lock()
_running_id = None
_interrupt_pending = False
_conn_lock = threading.Lock()
_conn = None
_disconnected_at = time.monotonic()


def _accept_connections():
    """Serve one supervisor connection at a time; a new connection replaces the previous one."""
    while True:
        try:
            conn, _ = _listener.accept()
        except OSError:
            traceback.print_exc()
            return
        threading.Thread(target=_read_requests, args=(conn,), name="omp-ida-conn", daemon=True).start()


def _read_requests(conn):
    global _interrupt_pending, _conn, _disconnected_at
    authenticated = False
    try:
        for line in conn.makefile("r", encoding="utf-8", newline="\n"):
            try:
                frame = json.loads(line)
            except ValueError:
                frame = None
            if not authenticated:
                if not isinstance(frame, dict) or frame.get("token") != _TOKEN:
                    break
                authenticated = True
                with _conn_lock:
                    previous, _conn = _conn, conn
                if previous is not None:
                    try:
                        previous.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass
                continue
            if isinstance(frame, dict) and "interrupt" in frame:
                with _running_lock:
                    if not _interrupt_pending and _running_id is not None and _running_id == frame["interrupt"]:
                        _interrupt_pending = True
                        _thread.interrupt_main()
                continue
            _requests.put(line)
    except OSError:
        pass
    with _conn_lock:
        if _conn is conn:
            _conn = None
            _disconnected_at = time.monotonic()
    conn.close()


def _run(req_id, handler, params):
    """Run `handler` as request `req_id`; returns (ok, result or exception) with no interrupt left pending.

    A KeyboardInterrupt can surface at any bytecode boundary from the moment `req_id` is
    running until the pending interrupt is absorbed, so every step sits inside one retry loop.
    """
    global _running_id, _interrupt_pending
    ok, value, started, finished, delivered = False, None, False, False, False
    while True:
        try:
            if not started:
                started = True
                with _running_lock:
                    _running_id = req_id
            if not finished:
                finished = True
                try:
                    value, ok = handler(params), True
                except (KeyboardInterrupt, SystemExit):
                    raise
                except Exception as e:
                    value = e
            with _running_lock:
                _running_id = None
                pending = _interrupt_pending and not delivered
                _interrupt_pending = False
            # A scheduled interrupt fires at the next bytecode boundary; let it fire here.
            deadline = time.monotonic() + _INTERRUPT_ABSORB_S if pending else 0
            while time.monotonic() < deadline:
                pass
            return ok, value
        except KeyboardInterrupt as e:
            delivered = True
            if not ok:
                value = e


def _close_and_exit(save):
    global DB
    code = 0
    if DB is not None:
        try:
            DB.close(save=save)
        except Exception:
            traceback.print_exc()
            code = 1
        DB = None
    sys.exit(code)


def _handle(line):
    _arm_sigint()
    req_id = None
    try:
        req = json.loads(line)
        if not isinstance(req, dict):
            raise ValueError("request must be a JSON object")
        req_id = req.get("id")
        method = req.get("method")
        params = req.get("params") or {}
        if method == "close":
            save = bool(params.get("save"))
            try:
                if DB is not None:
                    DB.close(save=save)
            except Exception as e:
                _send({"id": req_id, "ok": False, "error": _error(e)})
                traceback.print_exc()
                sys.exit(1)
            _send({"id": req_id, "ok": True, "result": {"closed": True, "saved": save}})
            sys.exit(0)
        handler = _METHODS.get(method)
        if handler is None:
            raise ValueError(f"unknown method: {method}")
    except SystemExit:
        raise
    except BaseException as e:
        _send({"id": req_id, "ok": False, "error": _error(e)})
        return
    ok, result = _run(req_id, handler, params)
    if ok:
        _send({"id": req_id, "ok": True, "result": result, "dirty": _DIRTY})
    else:
        _send({"id": req_id, "ok": False, "error": _error(result)})


def main():
    threading.Thread(target=_accept_connections, name="omp-ida-accept", daemon=True).start()
    while not _terminate:
        try:
            try:
                line = _requests.get(timeout=1)
            except queue.Empty:
                with _conn_lock:
                    orphaned = _conn is None and time.monotonic() - _disconnected_at > _ORPHAN_S
                if orphaned:
                    break
                continue
            if line.strip():
                _handle(line)
        except KeyboardInterrupt:
            continue
    _close_and_exit(True)


if __name__ == "__main__":
    main()
