"""Tern / omp Ghidra 12+ worker: drives one PyGhidra program over an NDJSON v2 socket protocol.

Launched as `ghidra_worker.py --socket PATH` (Unix socket) or `ghidra_worker.py --port-file PATH`
(loopback TCP; the bound port is written atomically to PATH). The supervisor connects, sends
`{"token": $OMP_DISASM_WORKER_TOKEN}` as its first line, then speaks:

Request:   {"id": int, "method": str, "params": dict}
Interrupt: {"interrupt": int}
Response:  {"id", "ok": true, "result", "dirty"} | {"id", "ok": false, "error": {"type", "message"}}

A dropped connection does not close the program: the supervisor reconnects after a restart.
With no connection for `_ORPHAN_S` the worker saves and exits.
"""

import _thread
import ast
import bisect
import hashlib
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
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path


def _listen():
    """Bind the protocol listener before the slow JVM start so the supervisor can connect at once."""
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
        with open(tmp, "w") as f:
            f.write(str(sock.getsockname()[1]))
        os.replace(tmp, args[1])
        return sock
    raise SystemExit("usage: ghidra_worker.py --socket PATH | --port-file PATH")


_TOKEN = os.environ.pop("OMP_DISASM_WORKER_TOKEN", "")
_listener = _listen()

# Set by SIGTERM: the main loop saves and exits once the running request (if any) finishes.
_terminate = False


def _on_sigterm(signum, frame):
    global _terminate
    _terminate = True


# SIGTERM must not kill us mid-request or mid-save: it only asks the main loop to save and exit
# at the next request boundary. -Xrs keeps the JVM from replacing this disposition when it starts.
signal.signal(signal.SIGTERM, _on_sigterm)

import jpype  # noqa: E402
import pyghidra  # noqa: E402
from pyghidra.launcher import HeadlessPyGhidraLauncher  # noqa: E402

PROJECT = None
PROGRAM = None
CONSUMER = None
FLAT = None
MONITOR = None
DECOMP = None
NS = {}

_EXEC_FILE = "<ghidra-exec>"
_OVERVIEW_ENTRY_LIMIT = 50
_JAVA_READY = False
_DATABASE_PATH = None
_GHIDRA_VERSION = "12"
_BINARY_SHA256 = None

# Cached linear disassembly virtual-row index; cleared on any mutation.
_LINEAR_CACHE = None

# Patched bytes tracked in-session: ea -> (original_byte, patched_byte).
_PATCHED_BYTES = {}

# Row kind tags stored compactly in the linear index.
_ROW_SEG_HEADER = 0
_ROW_FUNC_HEADER = 1
_ROW_ANTERIOR = 2
_ROW_LABEL = 3
_ROW_INSN = 4
_ROW_DATA = 5
_ROW_FOLDED = 6
_ROW_POSTERIOR = 7

_C_KEYWORDS = frozenset({
    "auto", "break", "case", "const", "continue", "default", "do",
    "else", "enum", "extern", "for", "goto", "if",
    "inline", "register", "restrict", "return",
    "sizeof", "static", "struct", "switch", "typedef", "union",
    "volatile", "while", "true", "false",
    "NULL", "nullptr",
})
_C_TYPE_WORDS = frozenset({
    "void", "bool", "_Bool", "char", "short", "int", "long", "signed", "unsigned",
    "float", "double", "int8_t", "uint8_t", "int16_t", "uint16_t", "int32_t", "uint32_t",
    "int64_t", "uint64_t", "size_t", "ssize_t", "ptrdiff_t", "intptr_t", "uintptr_t",
    "byte", "word", "dword", "qword", "uint", "ulong", "ushort", "uchar",
    "undefined", "undefined1", "undefined2", "undefined4", "undefined8", "undefined16",
    "code", "pointer", "BOOL", "BYTE", "WORD", "DWORD", "QWORD", "HANDLE", "PVOID", "LPVOID",
})
_ASM_KEYWORDS = frozenset({
    "ptr", "byte", "word", "dword", "qword", "oword", "tbyte", "fword",
    "xmmword", "ymmword", "zmmword", "short", "near", "far", "offset",
})
_ASM_CHUNK_RE = re.compile(
    r'("(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|-?0x[0-9a-fA-F]+\b|\b[0-9][0-9a-fA-F]*[hH]\b|\b[0-9]+\b|[A-Za-z_.@?$][A-Za-z0-9_.@?$]*|\s+|.)'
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


def _jclass_opt(name):
    """Load an optional Java class, returning None if unavailable."""
    try:
        return jpype.JClass(name)
    except Exception:
        return None


def _init_java():
    """Bind Java classes once, only after the launcher has started the JVM."""
    global _JAVA_READY, MONITOR, _GHIDRA_VERSION
    global ConsoleTaskMonitor, TaskMonitorAdapter, ProjectLocator, FlatProgramAPI
    global GhidraProgramUtilities, DecompInterface, SourceType, RefType, CommentType
    global DefinedStringIterator, StringDataInstance, FunctionSignatureParser
    global ApplyFunctionSignatureCmd, DataTypeParser, AllowedDataTypes
    global DataUtilities, ClearDataMode, DisassembleCommand, CreateFunctionCmd
    global AutoAnalysisManager, BasicBlockModel, CodeUnitFormat, AddressSet
    global Register, Scalar, Address, Instruction, Data
    global Structure, Union, EnumDataType, TypeDef, PointerDataType, ArrayDataType
    global ByteDataType, WordDataType, DWordDataType, QWordDataType, StringDataType
    global Undefined, DataTypeConflictHandler, HighFunctionDBUtil
    global ClangToken, ClangLine, ClangFuncNameToken, ClangVariableToken
    global ClangTypeToken, ClangFieldToken, ClangCommentToken, ClangLabelToken
    global ClangOpToken, ClangSyntaxToken, ClangBreak, DecompilerUtils
    global CParser, ClearCmd, ClearOptions, DemanglerUtil, Application
    if _JAVA_READY:
        return
    ConsoleTaskMonitor = _jclass_opt("ghidra.util.task.ConsoleTaskMonitor")
    TaskMonitorAdapter = jpype.JClass("ghidra.util.task.TaskMonitorAdapter")
    ProjectLocator = jpype.JClass("ghidra.framework.model.ProjectLocator")
    FlatProgramAPI = jpype.JClass("ghidra.program.flatapi.FlatProgramAPI")
    GhidraProgramUtilities = jpype.JClass("ghidra.program.util.GhidraProgramUtilities")
    DecompInterface = jpype.JClass("ghidra.app.decompiler.DecompInterface")
    SourceType = jpype.JClass("ghidra.program.model.symbol.SourceType")
    RefType = jpype.JClass("ghidra.program.model.symbol.RefType")
    CommentType = jpype.JClass("ghidra.program.model.listing.CommentType")
    DefinedStringIterator = jpype.JClass("ghidra.program.util.DefinedStringIterator")
    StringDataInstance = jpype.JClass("ghidra.program.model.data.StringDataInstance")
    FunctionSignatureParser = jpype.JClass("ghidra.app.util.parser.FunctionSignatureParser")
    ApplyFunctionSignatureCmd = jpype.JClass("ghidra.app.cmd.function.ApplyFunctionSignatureCmd")
    DataTypeParser = jpype.JClass("ghidra.util.data.DataTypeParser")
    AllowedDataTypes = jpype.JClass("ghidra.util.data.DataTypeParser$AllowedDataTypes")
    DataUtilities = jpype.JClass("ghidra.program.model.data.DataUtilities")
    ClearDataMode = jpype.JClass("ghidra.program.model.data.DataUtilities$ClearDataMode")
    DisassembleCommand = jpype.JClass("ghidra.app.cmd.disassemble.DisassembleCommand")
    CreateFunctionCmd = jpype.JClass("ghidra.app.cmd.function.CreateFunctionCmd")
    AutoAnalysisManager = jpype.JClass("ghidra.app.plugin.core.analysis.AutoAnalysisManager")
    BasicBlockModel = jpype.JClass("ghidra.program.model.block.BasicBlockModel")
    CodeUnitFormat = jpype.JClass("ghidra.program.model.listing.CodeUnitFormat")
    AddressSet = jpype.JClass("ghidra.program.model.address.AddressSet")
    Register = jpype.JClass("ghidra.program.model.lang.Register")
    Scalar = jpype.JClass("ghidra.program.model.scalar.Scalar")
    Address = jpype.JClass("ghidra.program.model.address.Address")
    Instruction = jpype.JClass("ghidra.program.model.listing.Instruction")
    Data = jpype.JClass("ghidra.program.model.listing.Data")
    Structure = jpype.JClass("ghidra.program.model.data.Structure")
    Union = jpype.JClass("ghidra.program.model.data.Union")
    EnumDataType = jpype.JClass("ghidra.program.model.data.Enum")
    TypeDef = jpype.JClass("ghidra.program.model.data.TypeDef")
    PointerDataType = jpype.JClass("ghidra.program.model.data.PointerDataType")
    ArrayDataType = jpype.JClass("ghidra.program.model.data.ArrayDataType")
    ByteDataType = jpype.JClass("ghidra.program.model.data.ByteDataType")
    WordDataType = jpype.JClass("ghidra.program.model.data.WordDataType")
    DWordDataType = jpype.JClass("ghidra.program.model.data.DWordDataType")
    QWordDataType = jpype.JClass("ghidra.program.model.data.QWordDataType")
    StringDataType = jpype.JClass("ghidra.program.model.data.StringDataType")
    Undefined = jpype.JClass("ghidra.program.model.data.Undefined")
    DataTypeConflictHandler = jpype.JClass("ghidra.program.model.data.DataTypeConflictHandler")
    HighFunctionDBUtil = _jclass_opt("ghidra.program.model.pcode.HighFunctionDBUtil")
    ClangToken = _jclass_opt("ghidra.app.decompiler.ClangToken")
    ClangLine = _jclass_opt("ghidra.app.decompiler.ClangLine")
    ClangFuncNameToken = _jclass_opt("ghidra.app.decompiler.ClangFuncNameToken")
    ClangVariableToken = _jclass_opt("ghidra.app.decompiler.ClangVariableToken")
    ClangTypeToken = _jclass_opt("ghidra.app.decompiler.ClangTypeToken")
    ClangFieldToken = _jclass_opt("ghidra.app.decompiler.ClangFieldToken")
    ClangCommentToken = _jclass_opt("ghidra.app.decompiler.ClangCommentToken")
    ClangLabelToken = _jclass_opt("ghidra.app.decompiler.ClangLabelToken")
    ClangOpToken = _jclass_opt("ghidra.app.decompiler.ClangOpToken")
    ClangSyntaxToken = _jclass_opt("ghidra.app.decompiler.ClangSyntaxToken")
    ClangBreak = _jclass_opt("ghidra.app.decompiler.ClangBreak")
    DecompilerUtils = _jclass_opt("ghidra.app.decompiler.component.DecompilerUtils")
    CParser = _jclass_opt("ghidra.app.util.cparser.C.CParser")
    ClearCmd = _jclass_opt("ghidra.app.plugin.core.clear.ClearCmd")
    ClearOptions = _jclass_opt("ghidra.app.plugin.core.clear.ClearOptions")
    DemanglerUtil = _jclass_opt("ghidra.app.util.demangler.DemanglerUtil")
    Application = _jclass_opt("ghidra.framework.Application")

    if ConsoleTaskMonitor is not None:
        MONITOR = ConsoleTaskMonitor()
    else:
        MONITOR = TaskMonitorAdapter(True)

    if Application is not None:
        try:
            ver = str(Application.getApplicationVersion()).strip()
            if ver:
                _GHIDRA_VERSION = ver
        except Exception:
            pass
    _JAVA_READY = True


def _clear_monitor():
    if MONITOR is not None:
        try:
            MONITOR.clearCancelled()
        except Exception:
            pass


def _invalidate_caches():
    global _LINEAR_CACHE
    _LINEAR_CACHE = None


# ---------------------------------------------------------------------------
# Shared helpers (also preloaded into the exec namespace)
# ---------------------------------------------------------------------------


def _program():
    if PROGRAM is None:
        raise RuntimeError("no Ghidra program open")
    return PROGRAM


def _iter(iterator):
    if iterator is None:
        return
    while iterator.hasNext():
        yield iterator.next()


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


def _address(ea):
    # JPype otherwise selects the int overload and rejects 64-bit Mach-O addresses.
    return FLAT.toAddr(jpype.JLong(int(ea)))


def _addr_ea(addr):
    return int(addr.getOffset()) & 0xFFFFFFFFFFFFFFFF


def _ram_blocks(program=None):
    """Return non-overlay, default-memory-space blocks sorted by start EA."""
    prog = program or _program()
    default_space = prog.getAddressFactory().getDefaultAddressSpace()
    blocks = []
    for block in prog.getMemory().getBlocks():
        if block.isOverlay():
            continue
        start = block.getStart()
        if start.getAddressSpace() != default_space:
            continue
        blocks.append(block)
    blocks.sort(key=lambda b: _addr_ea(b.getStart()))
    return blocks


def _all_blocks(program=None):
    """Return mapped RAM blocks (falling back to all blocks if none in default space)."""
    prog = program or _program()
    blocks = _ram_blocks(prog)
    if blocks:
        return blocks
    out = list(prog.getMemory().getBlocks())
    out.sort(key=lambda b: _addr_ea(b.getStart()))
    return out


def _seg_name(ea):
    block = _program().getMemory().getBlock(_address(ea))
    return str(block.getName()) if block is not None else ""


def _file_offset_of(address):
    try:
        info = _program().getMemory().getAddressSourceInfo(address)
        if info is not None:
            off = int(info.getFileOffset())
            if off >= 0:
                return off
    except Exception:
        pass
    return None


def _demangle(name):
    if not name or DemanglerUtil is None:
        return None
    try:
        demangled = DemanglerUtil.demangle(_program(), name)
        if demangled is not None:
            s = str(demangled.getSignature(False))
            if s and s != name:
                return s
    except Exception:
        pass
    return None


def _normalize_arch(program):
    proc = str(program.getLanguage().getProcessor()).strip().lower()
    bits = int(program.getDefaultPointerSize()) * 8
    if proc in ("x86", "x86-64", "x86_64", "amd64", "i386"):
        return "x86_64" if bits == 64 else "x86"
    if proc in ("aarch64", "arm64"):
        return "arm64"
    if proc.startswith("arm"):
        return "arm64" if bits == 64 else "arm"
    if proc.startswith("riscv"):
        return "riscv64" if bits == 64 else "riscv32"
    if proc.startswith("mips"):
        return "mips64" if bits == 64 else "mips"
    if proc.startswith("powerpc") or proc.startswith("ppc"):
        return "ppc64" if bits == 64 else "ppc"
    if proc:
        return proc
    return f"unknown{bits}"


def _normalize_format(program):
    raw = str(program.getExecutableFormat() or "").strip()
    low = raw.lower()
    bits = int(program.getDefaultPointerSize()) * 8
    if "mach-o" in low:
        return "Mach-O"
    if "elf" in low:
        return "ELF64" if bits == 64 else "ELF32"
    if "portable executable" in low or low == "pe":
        return "PE32+" if bits == 64 else "PE32"
    if "wasm" in low or "webassembly" in low:
        return "WebAssembly"
    return raw or "Raw"


def resolve(t):
    """Resolve a symbol name, "0x" address string or int ea to an int ea."""
    program = _program()
    if isinstance(t, bool):
        raise TypeError(f"invalid target: {t!r}")
    if isinstance(t, int):
        ea = t
    elif isinstance(t, str):
        s = t.strip()
        if s[:2].lower() != "0x":
            table = program.getSymbolTable()
            for name in (s, "_" + s):
                for symbol in table.getGlobalSymbols(name):
                    return _addr_ea(symbol.getAddress())
            try:
                ea = int(s, 16)
            except ValueError:
                raise LookupError(f"unknown symbol or address: {s}") from None
        else:
            try:
                ea = int(s, 16)
            except ValueError:
                raise LookupError(f"unknown symbol or address: {s}") from None
    else:
        raise TypeError(f"invalid target: {t!r}")
    if not program.getMemory().contains(_address(ea)):
        raise LookupError(f"unknown symbol or address: {_hex(ea)}")
    return ea


def _parse_ea_loose(val):
    """Parse an EA (int or hex string) without requiring memory containment."""
    if isinstance(val, bool):
        raise TypeError(f"invalid address: {val!r}")
    if isinstance(val, int):
        return val
    if isinstance(val, str):
        s = val.strip()
        return int(s, 16) if s.lower().startswith("0x") else int(s, 0)
    raise TypeError(f"invalid address: {val!r}")


def func(t):
    """The Ghidra function containing the target."""
    ea = resolve(t)
    f = _program().getFunctionManager().getFunctionContaining(_address(ea))
    if f is None:
        raise LookupError(f"no function at 0x{ea:x}")
    return f


def name_of(ea):
    """Name at int ea, or its hex address when unnamed."""
    symbol = _program().getSymbolTable().getPrimarySymbol(_address(ea))
    return str(symbol.getName()) if symbol is not None else _hex(ea)


def _func_name(address):
    f = _program().getFunctionManager().getFunctionContaining(address)
    return str(f.getName()) if f is not None else None


def _asm_lines(f):
    return [
        f"0x{_addr_ea(ins.getAddress()):x}  {ins}"
        for ins in _iter(_program().getListing().getInstructions(f.getBody(), True))
    ]


def asm(t):
    """Disassembly of the function containing the target."""
    return _text(_asm_lines(func(t)))


def _ensure_decomp():
    """Open and cache a DecompInterface for the current program."""
    global DECOMP
    if DECOMP is not None:
        return DECOMP, None
    decomp = DecompInterface()
    try:
        if not decomp.openProgram(_program()):
            msg = str(decomp.getLastMessage())
            decomp.dispose()
            return None, msg or "decompiler failed to open program"
    except BaseException as e:
        decomp.dispose()
        return None, str(e)
    DECOMP = decomp
    return DECOMP, None


def _can_decompile():
    decomp, _ = _ensure_decomp()
    return decomp is not None


def pseudocode(t):
    """Ghidra pseudocode of the function; falls back to disassembly."""
    f = func(t)
    start = _addr_ea(f.getEntryPoint())
    end = _addr_ea(f.getBody().getMaxAddress()) + 1
    header = f"// {f.getName()} @ 0x{start:x}-0x{end:x}"
    try:
        decomp, err = _ensure_decomp()
        if decomp is None:
            return _text([header, f"// decompiler unavailable: {err}; showing disassembly", *_asm_lines(f)])
        result = decomp.decompileFunction(f, 60, MONITOR)
        if not result.decompileCompleted():
            return _text([
                header,
                f"// decompilation failed: {result.getErrorMessage()}; showing disassembly",
                *_asm_lines(f),
            ])
        return _text([header, *str(result.getDecompiledFunction().getC()).splitlines()])
    except Exception as e:
        return _text([header, f"// decompiler unavailable: {e}; showing disassembly", *_asm_lines(f)])


def _xrefs_to(ea):
    return (
        ref for ref in _iter(_program().getReferenceManager().getReferencesTo(_address(ea)))
        if ref.getReferenceType() != RefType.FALL_THROUGH
    )


def _xref_count_to(address):
    cnt = 0
    for ref in _iter(_program().getReferenceManager().getReferencesTo(address)):
        if ref.getReferenceType() != RefType.FALL_THROUGH:
            cnt += 1
    return cnt


def _xrefs_from(t):
    ea = resolve(t)
    program = _program()
    address = _address(ea)
    f = program.getFunctionManager().getFunctionAt(address)
    sources = (
        (ins.getAddress() for ins in _iter(program.getListing().getInstructions(f.getBody(), True)))
        if f is not None else (address,)
    )
    for source in sources:
        for ref in program.getReferenceManager().getReferencesFrom(source):
            if ref.getReferenceType() != RefType.FALL_THROUGH:
                yield ref


def xrefs_to(t):
    """Cross-references to the target: [{"from", "type", "func"}]."""
    return [
        {"from": _addr_ea(ref.getFromAddress()), "type": str(ref.getReferenceType()),
         "func": _func_name(ref.getFromAddress())}
        for ref in _xrefs_to(resolve(t))
    ]


def xrefs_from(t):
    """Cross-references from the target (whole body for a function start): [{"to", "type", "func"}]."""
    return [
        {"to": _addr_ea(ref.getToAddress()), "type": str(ref.getReferenceType()),
         "func": _func_name(ref.getToAddress())}
        for ref in _xrefs_from(t)
    ]


def _unique(names):
    return list(dict.fromkeys(name for name in names if name))


def callers(t):
    """Unique names of functions calling or jumping to the target."""
    return _unique(
        _func_name(ref.getFromAddress()) for ref in _xrefs_to(resolve(t))
        if ref.getReferenceType().isCall() or ref.getReferenceType().isJump()
    )


def callees(t):
    """Unique names of functions called from the function body."""
    return _unique(str(f.getName()) for f in func(t).getCalledFunctions(MONITOR))


def _funcs():
    return _iter(_program().getFunctionManager().getFunctions(True))


def functions(pattern=None):
    """[(ea, name)] of all functions, optionally filtered by case-insensitive regex."""
    rx = _regex(pattern)
    out = []
    for f in _funcs():
        name = str(f.getName())
        if rx is None or rx.search(name):
            out.append((_addr_ea(f.getEntryPoint()), name))
    return out


def strings(pattern=None):
    """[(ea, text)] of all defined strings, optionally filtered by case-insensitive regex."""
    rx = _regex(pattern)
    out = []
    for data in _iter(DefinedStringIterator.forProgram(_program())):
        value = StringDataInstance.getStringDataInstance(data).getStringValue()
        if value is None:
            continue
        text = str(value)
        if rx is None or rx.search(text):
            out.append((_addr_ea(data.getAddress()), text))
    return out


def imports(pattern=None):
    """[(ea or None, library, name)] of all imports, regex-filtered on "library!name"."""
    rx = _regex(pattern)
    out = []
    program = _program()
    manager = program.getExternalManager()
    refs = program.getReferenceManager()
    for library in manager.getExternalLibraryNames():
        for location in _iter(manager.getExternalLocations(library)):
            name = str(location.getLabel())
            lib = str(library)
            if rx is not None and not rx.search(f"{lib}!{name}"):
                continue
            ea = None
            for ref in _iter(refs.getReferencesTo(location.getExternalSpaceAddress())):
                ea = _addr_ea(ref.getFromAddress())
                break
            out.append((ea, lib, name))
    return out


def read_bytes(t, size):
    """Raw bytes at the target."""
    return bytes(b & 0xFF for b in FLAT.getBytes(_address(resolve(t)), int(size)))


def hexdump(t, size=64):
    """Classic 16-bytes-per-line hex dump at the target."""
    ea = resolve(t)
    data = read_bytes(ea, size)
    lines = []
    for off in range(0, len(data), 16):
        chunk = data[off:off + 16]
        hexpart = " ".join(f"{b:02x}" for b in chunk)
        ascii_part = "".join(chr(b) if 32 <= b < 127 else "." for b in chunk)
        lines.append(f"0x{ea + off:x}  {hexpart:<47}  |{ascii_part}|")
    return _text(lines)


def rename(t, name):
    """Rename the target; returns {"ea", "old", "new"}."""
    ea = resolve(t)
    program = _program()
    address = _address(ea)
    table = program.getSymbolTable()
    symbol = table.getPrimarySymbol(address)
    old = str(symbol.getName()) if symbol is not None else ""
    with pyghidra.transaction(program, "omp rename"):
        f = program.getFunctionManager().getFunctionAt(address)
        if f is not None:
            f.setName(name, SourceType.USER_DEFINED)
        elif symbol is not None:
            symbol.setName(name, SourceType.USER_DEFINED)
        else:
            table.createLabel(address, name, SourceType.USER_DEFINED)
    _invalidate_caches()
    return {"ea": _hex(ea), "old": old, "new": name_of(ea)}


def comment(t, text, repeatable=False):
    """Set an address comment, and the function comment at a function start."""
    ea = resolve(t)
    program = _program()
    address = _address(ea)
    value = text if text else None
    with pyghidra.transaction(program, "omp comment"):
        kind = CommentType.REPEATABLE if repeatable else CommentType.EOL
        program.getListing().setComment(address, kind, value)
        f = program.getFunctionManager().getFunctionAt(address)
        if f is not None:
            if repeatable:
                f.setRepeatableComment(value)
            else:
                f.setComment(value)
    _invalidate_caches()
    return {"ea": _hex(ea)}


def set_type(t, decl):
    """Apply a C function prototype at an entry point, or a data type expression elsewhere."""
    ea = resolve(t)
    program = _program()
    address = _address(ea)
    dtm = program.getDataTypeManager()
    declaration = decl.rstrip("; ")
    with pyghidra.transaction(program, "omp set_type"):
        f = program.getFunctionManager().getFunctionAt(address)
        if f is not None:
            signature = FunctionSignatureParser(dtm, None).parse(f.getSignature(), declaration)
            cmd = ApplyFunctionSignatureCmd(address, signature, SourceType.USER_DEFINED)
            if not cmd.applyTo(program):
                raise ValueError(str(cmd.getStatusMsg()))
            applied = str(f.getSignature())
        else:
            data_type = DataTypeParser(dtm, dtm, None, AllowedDataTypes.FIXED_LENGTH).parse(declaration)
            DataUtilities.createData(program, address, data_type, -1, ClearDataMode.CLEAR_ALL_CONFLICT_DATA)
            applied = str(data_type.getDisplayName())
    _invalidate_caches()
    return {"ea": _hex(ea), "type": applied}


def make_function(t):
    """Disassemble and create a function at the target; returns {"ea", "name"}."""
    ea = resolve(t)
    program = _program()
    address = _address(ea)
    with pyghidra.transaction(program, "omp make_function"):
        if program.getListing().getInstructionAt(address) is None:
            cmd = DisassembleCommand(address, None, True)
            if not cmd.applyTo(program):
                raise ValueError(str(cmd.getStatusMsg()))
        cmd = CreateFunctionCmd(address)
        if not cmd.applyTo(program):
            raise ValueError(str(cmd.getStatusMsg()))
        AutoAnalysisManager.getAnalysisManager(program).startAnalysis(MONITOR, False)
        _clear_monitor()
    _invalidate_caches()
    return {"ea": _hex(ea), "name": str(func(ea).getName())}


def help_ghidra():
    """One line per preloaded helper and the available program objects."""
    return "\n".join([
        "program/currentProgram: Ghidra Program; project, flat, monitor, pyghidra, jpype",
        *(f"{h.__name__}{_signature(h)}: {h.__doc__}" for h in _HELPERS),
    ])


def _signature(fn):
    code = fn.__code__
    names = code.co_varnames[:code.co_argcount]
    defaults = fn.__defaults__ or ()
    first_default = len(names) - len(defaults)
    parts = [n if i < first_default else f"{n}={defaults[i - first_default]!r}" for i, n in enumerate(names)]
    return f"({', '.join(parts)})"


_HELPERS = (
    resolve, func, pseudocode, asm, xrefs_to, xrefs_from, callers, callees,
    functions, strings, imports, name_of, hexdump, read_bytes, rename, comment,
    set_type, make_function, help_ghidra,
)


# ---------------------------------------------------------------------------
# Token helpers & Instruction / Data formatting
# ---------------------------------------------------------------------------


def _tok(text, kind="plain", target=None, ident=None):
    t = {"text": _strip_ctrl(text), "kind": kind}
    if target is not None:
        t["target"] = int(target)
    if ident is not None:
        t["ident"] = str(ident)
    return t


def _read_bytes_safe(address, count):
    """Read up to `count` bytes starting at `address`, returning a Python list of 0..255."""
    program = _program()
    mem = program.getMemory()
    block = mem.getBlock(address)
    if block is None or not block.isInitialized():
        return []
    avail = _addr_ea(block.getEnd()) - _addr_ea(address) + 1
    n = min(int(count), max(0, int(avail)))
    if n <= 0:
        return []
    buf = jpype.JArray(jpype.JByte)(n)
    try:
        got = int(mem.getBytes(address, buf))
    except Exception:
        return []
    return [int(buf[i]) & 0xFF for i in range(got)]


def _hex_bytes_str(address, size, max_len=16):
    raw = _read_bytes_safe(address, min(int(size), max_len))
    return " ".join(f"{b:02x}" for b in raw)


def _is_import_address(addr):
    program = _program()
    if addr.isExternalAddress():
        return True
    f = program.getFunctionManager().getFunctionAt(addr)
    if f is not None and (f.isExternal() or f.isThunk()):
        return True
    block = program.getMemory().getBlock(addr)
    if block is not None and block.isExternalBlock():
        return True
    return False


def _symbol_token_for_addr(addr, fallback_text=None):
    program = _program()
    ea = _addr_ea(addr)
    sym = program.getSymbolTable().getPrimarySymbol(addr)
    is_imp = _is_import_address(addr)
    if sym is not None:
        name = str(sym.getName())
        kind = "import" if is_imp else "symbol"
        return _tok(name, kind, target=ea, ident=f"sym:{name}")
    text = fallback_text if fallback_text is not None else _hex(ea)
    return _tok(text, "import" if is_imp else "address", target=ea)


def _tokenize_asm_text(text, op_refs, tokens):
    """Sub-tokenize a plain/compound operand string into semantic disassembly tokens."""
    program = _program()
    symtab = program.getSymbolTable()
    for m in _ASM_CHUNK_RE.finditer(_strip_ctrl(text)):
        part = m.group(0)
        if not part:
            continue
        if part.isspace():
            tokens.append(_tok(part, "plain"))
            continue
        if part[0] in ('"', "'"):
            tokens.append(_tok(part, "string_lit"))
            continue
        if part[0].isdigit() or (part.startswith("-0x") and len(part) > 3):
            target_ea = None
            kind = "immediate"
            for ref in op_refs:
                to_addr = ref.getToAddress()
                if to_addr is not None and to_addr.getAddressSpace().isMemorySpace():
                    target_ea = _addr_ea(to_addr)
                    kind = "import" if _is_import_address(to_addr) else "address"
                    break
            tokens.append(_tok(part, kind, target=target_ea))
            continue
        if all(ch in "[](),+-*:#$@=>!~^&|<>." for ch in part):
            tokens.append(_tok(part, "punctuation"))
            continue
        low = part.lower()
        if low in _ASM_KEYWORDS:
            tokens.append(_tok(part, "keyword"))
            continue
        if program.getRegister(part) is not None or program.getRegister(part.upper()) is not None:
            tokens.append(_tok(part, "register", ident=f"reg:{low}"))
            continue
        target_ea = None
        is_imp = False
        for sym in symtab.getGlobalSymbols(part):
            a = sym.getAddress()
            if a is not None and a.getAddressSpace().isMemorySpace():
                target_ea = _addr_ea(a)
                is_imp = _is_import_address(a)
                break
        if target_ea is not None:
            tokens.append(_tok(part, "import" if is_imp else "symbol", target=target_ea, ident=f"sym:{part}"))
        else:
            tokens.append(_tok(part, "symbol"))


def _tokenize_operand_item(item, op_refs, tokens):
    """Recursively convert one element of Ghidra's operand representation list into Tokens."""
    if item is None:
        return
    if isinstance(item, Register):
        name = str(item.getName())
        tokens.append(_tok(name, "register", ident=f"reg:{name.lower()}"))
        return
    if isinstance(item, Address):
        tokens.append(_symbol_token_for_addr(item))
        return
    if isinstance(item, Scalar):
        s = str(item)
        # Check whether an operand reference gives this scalar a navigation target.
        target_ea = None
        target_kind = "immediate"
        for ref in op_refs:
            to_addr = ref.getToAddress()
            if to_addr is not None and to_addr.getAddressSpace().isMemorySpace():
                target_ea = _addr_ea(to_addr)
                if _is_import_address(to_addr):
                    target_kind = "import"
                else:
                    target_kind = "address"
                break
        tokens.append(_tok(s, target_kind, target=target_ea))
        return
    # Handle nested Java Lists (e.g. memory expressions `[rbp - 0x10]`)
    if hasattr(item, "iterator") and not isinstance(item, (str, bytes)):
        for sub in item:
            _tokenize_operand_item(sub, op_refs, tokens)
        return
    # Character or String or LabelString / VariableOffset
    cls_name = type(item).__name__
    text = _strip_ctrl(item)
    if not text:
        return
    if "LabelString" in cls_name:
        target_ea = None
        is_imp = False
        for ref in op_refs:
            to_addr = ref.getToAddress()
            if to_addr is not None:
                if to_addr.getAddressSpace().isMemorySpace():
                    target_ea = _addr_ea(to_addr)
                is_imp = _is_import_address(to_addr)
                break
        tokens.append(_tok(text, "import" if is_imp else "symbol", target=target_ea, ident=f"sym:{text}"))
        return
    if "VariableOffset" in cls_name:
        tokens.append(_tok(text, "variable", ident=f"lvar:{text}"))
        return
    if text.strip() == "":
        tokens.append(_tok(text, "plain"))
        return
    if all(ch in "[](),+-*:#$@=>!~^&|<>. " for ch in text):
        tokens.append(_tok(text, "punctuation"))
        return
    _tokenize_asm_text(text, op_refs, tokens)


def _string_preview_from_refs(ins):
    """If an instruction references a defined string, return a concise preview."""
    program = _program()
    listing = program.getListing()
    for ref in ins.getReferencesFrom():
        to_addr = ref.getToAddress()
        if to_addr is None or not to_addr.getAddressSpace().isMemorySpace():
            continue
        data = listing.getDefinedDataAt(to_addr)
        if data is not None and StringDataInstance.isString(data):
            val = StringDataInstance.getStringDataInstance(data).getStringValue()
            if val is not None:
                s = str(val)
                if len(s) > 64:
                    s = s[:61] + "..."
                return json.dumps(s, ensure_ascii=False)
    return None


def _format_instruction_line(ins, row_idx, seg_name):
    program = _program()
    addr = ins.getAddress()
    ea = _addr_ea(addr)
    size = int(ins.getLength())
    flow = ins.getFlowType()
    is_call = bool(flow.isCall())
    is_cond = bool(flow.isConditional())
    is_branch = is_call or bool(flow.isJump()) or bool(flow.isTerminal())

    mnem = str(ins.getMnemonicString())
    tokens = [_tok(mnem, "branch_mnemonic" if is_branch else "mnemonic")]

    num_ops = int(ins.getNumOperands())
    if num_ops > 0:
        tokens.append(_tok(" ", "plain"))
        for i in range(num_ops):
            if i > 0:
                tokens.append(_tok(", ", "punctuation"))
            op_refs = list(ins.getOperandReferences(i))
            try:
                rep_list = CodeUnitFormat.DEFAULT.getOperandRepresentationList(ins, i)
            except Exception:
                rep_list = None
            if rep_list is None:
                try:
                    rep_list = ins.getDefaultOperandRepresentationList(i)
                except Exception:
                    rep_list = None
            if rep_list is not None:
                for item in rep_list:
                    _tokenize_operand_item(item, op_refs, tokens)
            else:
                op_str = str(ins.getDefaultOperandRepresentation(i))
                _tokenize_asm_text(op_str, op_refs, tokens)

    # Determine intra-function or direct jump branch target
    branch_to = None
    if not is_call and (bool(flow.isJump()) or is_cond):
        flows = ins.getFlows()
        if flows is not None and len(flows) > 0:
            dst = flows[0]
            if dst is not None and dst.getAddressSpace().isMemorySpace():
                branch_to = _addr_ea(dst)

    listing = program.getListing()
    eol = listing.getComment(CommentType.EOL, addr)
    rpt = listing.getComment(CommentType.REPEATABLE, addr)
    cmt = str(eol) if eol else (str(rpt) if rpt else None)
    if cmt is None:
        cmt = _string_preview_from_refs(ins)

    patched = any((ea + off) in _PATCHED_BYTES for off in range(size))

    return {
        "row_idx": int(row_idx),
        "ea": ea,
        "seg": seg_name,
        "kind": "instruction",
        "bytes": _hex_bytes_str(addr, size),
        "size": size,
        "label": None,
        "tokens": tokens,
        "comment": cmt,
        "xref_count": _xref_count_to(addr),
        "branch_to": branch_to,
        "is_cond": is_cond,
        "is_call": is_call,
        "patched": patched,
    }


def _format_data_line(data, row_idx, seg_name):
    program = _program()
    addr = data.getAddress()
    ea = _addr_ea(addr)
    size = int(data.getLength())
    mnem = str(data.getMnemonicString())
    tokens = []

    if StringDataInstance.isString(data):
        sdi = StringDataInstance.getStringDataInstance(data)
        val = sdi.getStringValue()
        text = json.dumps(str(val) if val is not None else "", ensure_ascii=False)
        tokens.append(_tok(mnem or "ds", "directive"))
        tokens.append(_tok(" ", "plain"))
        tokens.append(_tok(text, "string_lit"))
    else:
        tokens.append(_tok(mnem or "db", "directive"))
        val = data.getValue()
        rep = str(data.getDefaultValueRepresentation())
        if rep:
            tokens.append(_tok(" ", "plain"))
            if isinstance(val, Address) and val.getAddressSpace().isMemorySpace():
                tokens.append(_symbol_token_for_addr(val, rep))
            elif isinstance(val, Scalar):
                tokens.append(_tok(rep, "immediate"))
            elif (rep.startswith('"') and rep.endswith('"')) or (rep.startswith("'") and rep.endswith("'")):
                tokens.append(_tok(rep, "string_lit"))
            elif rep.startswith("0x") or rep.startswith("-0x") or rep.rstrip("hH").isdigit():
                tokens.append(_tok(rep, "immediate"))
            else:
                tokens.append(_tok(rep, "plain"))

    listing = program.getListing()
    eol = listing.getComment(CommentType.EOL, addr)
    rpt = listing.getComment(CommentType.REPEATABLE, addr)
    cmt = str(eol) if eol else (str(rpt) if rpt else None)
    patched = any((ea + off) in _PATCHED_BYTES for off in range(min(size, 64)))

    return {
        "row_idx": int(row_idx),
        "ea": ea,
        "seg": seg_name,
        "kind": "data",
        "bytes": _hex_bytes_str(addr, size),
        "size": size,
        "label": None,
        "tokens": tokens,
        "comment": cmt,
        "xref_count": _xref_count_to(addr),
        "branch_to": None,
        "is_cond": False,
        "is_call": False,
        "patched": patched,
    }


# ---------------------------------------------------------------------------
# Cached Linear Disassembly Index
# ---------------------------------------------------------------------------


def _ensure_linear_index():
    """Build (or return cached) compact virtual-row index across all RAM blocks."""
    global _LINEAR_CACHE
    if _LINEAR_CACHE is not None:
        return _LINEAR_CACHE

    program = _program()
    listing = program.getListing()
    symtab = program.getSymbolTable()
    fm = program.getFunctionManager()
    blocks = _all_blocks(program)

    # Pre-collect function entries, comment addresses, and non-default labels in bulk sets.
    func_entries = set()
    for f in _iter(fm.getFunctions(True)):
        func_entries.add(_addr_ea(f.getEntryPoint()))

    pre_addrs = set()
    for a in _iter(listing.getCommentAddressIterator(CommentType.PRE, True)):
        pre_addrs.add(_addr_ea(a))
    for a in _iter(listing.getCommentAddressIterator(CommentType.PLATE, True)):
        pre_addrs.add(_addr_ea(a))

    post_addrs = set()
    for a in _iter(listing.getCommentAddressIterator(CommentType.POST, True)):
        post_addrs.add(_addr_ea(a))

    label_addrs = set()
    for sym in _iter(symtab.getAllSymbols(True)):
        a = sym.getAddress()
        if a is not None and a.getAddressSpace().isMemorySpace() and sym.isPrimary():
            label_addrs.add(_addr_ea(a))

    rows = []          # list of (kind_code, ea, size, seg_idx)
    row_eas = []       # parallel monotonic ea list for bisect
    seg_spans = []     # list of LinearSegmentSpan dicts
    seg_meta = []      # per-segment metadata (name, start, end, perm, cls)

    for seg_idx, block in enumerate(blocks):
        seg_name = str(block.getName())
        start_addr = block.getStart()
        end_addr = block.getEnd()
        start_ea = _addr_ea(start_addr)
        end_ea = _addr_ea(end_addr) + 1
        perm = "".join(
            c if ok else "-"
            for c, ok in (("r", block.isRead()), ("w", block.isWrite()), ("x", block.isExecute()))
        )
        cls = _block_class(block)
        seg_meta.append((seg_name, start_ea, end_ea, perm, cls))

        seg_start_row = len(rows)
        rows.append((_ROW_SEG_HEADER, start_ea, 0, seg_idx))
        row_eas.append(start_ea)

        aset = AddressSet(start_addr, end_addr)
        # Merge defined instructions and defined data in address order (skipping raw undefined bytes).
        ins_it = listing.getInstructions(aset, True)
        dat_it = listing.getDefinedData(aset, True)

        cur_ins = ins_it.next() if ins_it.hasNext() else None
        cur_dat = dat_it.next() if dat_it.hasNext() else None

        # Collect sorted label EAs within this segment for breaking undefined gaps at labels.
        seg_labels = sorted(ea for ea in label_addrs if start_ea <= ea < end_ea)
        lbl_pos = 0

        def _emit_undefined_gap(gap_start, gap_end):
            nonlocal lbl_pos
            pos = gap_start
            while lbl_pos < len(seg_labels) and seg_labels[lbl_pos] < pos:
                lbl_pos += 1
            while pos < gap_end:
                next_cut = gap_end
                if lbl_pos < len(seg_labels) and seg_labels[lbl_pos] < gap_end:
                    if seg_labels[lbl_pos] == pos:
                        if pos in pre_addrs:
                            rows.append((_ROW_ANTERIOR, pos, 0, seg_idx))
                            row_eas.append(pos)
                        rows.append((_ROW_LABEL, pos, 0, seg_idx))
                        row_eas.append(pos)
                        lbl_pos += 1
                        if lbl_pos < len(seg_labels) and seg_labels[lbl_pos] < gap_end:
                            next_cut = seg_labels[lbl_pos]
                    else:
                        next_cut = seg_labels[lbl_pos]
                run_len = next_cut - pos
                if run_len > 0:
                    rows.append((_ROW_FOLDED, pos, run_len, seg_idx))
                    row_eas.append(pos)
                    pos = next_cut

        cursor = start_ea
        while cur_ins is not None or cur_dat is not None:
            if cur_ins is not None and (
                cur_dat is None or _addr_ea(cur_ins.getAddress()) <= _addr_ea(cur_dat.getAddress())
            ):
                ea = _addr_ea(cur_ins.getAddress())
                length = int(cur_ins.getLength())
                kind = _ROW_INSN
                cur_ins = ins_it.next() if ins_it.hasNext() else None
            else:
                ea = _addr_ea(cur_dat.getAddress())
                length = int(cur_dat.getLength())
                kind = _ROW_DATA
                cur_dat = dat_it.next() if dat_it.hasNext() else None

            if ea > cursor:
                _emit_undefined_gap(cursor, ea)

            if ea in func_entries:
                rows.append((_ROW_FUNC_HEADER, ea, 0, seg_idx))
                row_eas.append(ea)
            if ea in pre_addrs:
                rows.append((_ROW_ANTERIOR, ea, 0, seg_idx))
                row_eas.append(ea)
            if ea in label_addrs and ea not in func_entries:
                rows.append((_ROW_LABEL, ea, 0, seg_idx))
                row_eas.append(ea)

            rows.append((kind, ea, length, seg_idx))
            row_eas.append(ea)

            if ea in post_addrs:
                rows.append((_ROW_POSTERIOR, ea, 0, seg_idx))
                row_eas.append(ea)

            cursor = max(cursor, ea + max(length, 1))

        if cursor < end_ea:
            _emit_undefined_gap(cursor, end_ea)

        seg_spans.append({
            "name": seg_name,
            "start_ea": start_ea,
            "end_ea": end_ea,
            "start_row": seg_start_row,
            "row_count": len(rows) - seg_start_row,
        })

    _LINEAR_CACHE = {
        "rows": rows,
        "row_eas": row_eas,
        "segments": seg_spans,
        "seg_meta": seg_meta,
    }
    return _LINEAR_CACHE


def _materialize_linear_row(cache, row_idx):
    kind_code, ea, size, seg_idx = cache["rows"][row_idx]
    seg_name, seg_start, seg_end, seg_perm, seg_cls = cache["seg_meta"][seg_idx]
    program = _program()
    listing = program.getListing()
    addr = _address(ea)

    if kind_code == _ROW_SEG_HEADER:
        return {
            "row_idx": int(row_idx),
            "ea": ea,
            "seg": seg_name,
            "kind": "segment_header",
            "bytes": "",
            "size": 0,
            "label": seg_name,
            "tokens": [
                _tok(f"; === Segment {seg_name}  0x{seg_start:x}..0x{seg_end:x} ({seg_perm} {seg_cls}) ===", "comment"),
            ],
            "comment": None,
            "xref_count": 0,
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    if kind_code == _ROW_FUNC_HEADER:
        f = program.getFunctionManager().getFunctionAt(addr)
        fname = str(f.getName()) if f is not None else name_of(ea)
        proto = str(f.getPrototypeString(False, False)) if f is not None else fname
        return {
            "row_idx": int(row_idx),
            "ea": ea,
            "seg": seg_name,
            "kind": "function_header",
            "bytes": "",
            "size": 0,
            "label": fname,
            "tokens": [
                _tok("; ", "comment"),
                _tok(proto, "symbol", target=ea, ident=f"func:{fname}"),
            ],
            "comment": None,
            "xref_count": _xref_count_to(addr),
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    if kind_code == _ROW_ANTERIOR:
        plate = listing.getComment(CommentType.PLATE, addr)
        pre = listing.getComment(CommentType.PRE, addr)
        parts = [str(p) for p in (plate, pre) if p]
        text = " | ".join(line.strip() for part in parts for line in part.splitlines() if line.strip())
        return {
            "row_idx": int(row_idx),
            "ea": ea,
            "seg": seg_name,
            "kind": "anterior",
            "bytes": "",
            "size": 0,
            "label": None,
            "tokens": [_tok(f"; {text}", "comment")],
            "comment": None,
            "xref_count": 0,
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    if kind_code == _ROW_LABEL:
        sym = program.getSymbolTable().getPrimarySymbol(addr)
        lbl = str(sym.getName()) if sym is not None else f"loc_{ea:x}"
        return {
            "row_idx": int(row_idx),
            "ea": ea,
            "seg": seg_name,
            "kind": "label",
            "bytes": "",
            "size": 0,
            "label": lbl,
            "tokens": [_tok(f"{lbl}:", "label", target=ea, ident=f"sym:{lbl}")],
            "comment": None,
            "xref_count": _xref_count_to(addr),
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    if kind_code == _ROW_POSTERIOR:
        post = listing.getComment(CommentType.POST, addr)
        text = " | ".join(line.strip() for line in str(post or "").splitlines() if line.strip())
        return {
            "row_idx": int(row_idx),
            "ea": ea,
            "seg": seg_name,
            "kind": "posterior",
            "bytes": "",
            "size": 0,
            "label": None,
            "tokens": [_tok(f"; {text}", "comment")],
            "comment": None,
            "xref_count": 0,
            "branch_to": None,
            "is_cond": False,
            "is_call": False,
            "patched": False,
        }

    if kind_code == _ROW_INSN:
        ins = listing.getInstructionAt(addr)
        if ins is not None:
            return _format_instruction_line(ins, row_idx, seg_name)

    if kind_code == _ROW_DATA:
        data = listing.getDefinedDataAt(addr)
        if data is not None:
            return _format_data_line(data, row_idx, seg_name)

    # Folded undefined run (or fallback if item changed)
    raw_preview = _hex_bytes_str(addr, min(size, 8), max_len=8)
    return {
        "row_idx": int(row_idx),
        "ea": ea,
        "seg": seg_name,
        "kind": "folded",
        "bytes": raw_preview,
        "size": int(size),
        "label": None,
        "tokens": [
            _tok("db", "directive"),
            _tok(" ", "plain"),
            _tok(str(size), "immediate"),
            _tok(" ", "plain"),
            _tok("dup", "directive"),
            _tok("(?)", "punctuation"),
            _tok(f"  ; 0x{ea:x}..0x{ea + size:x} ({size} unexplored bytes)", "comment"),
        ],
        "comment": None,
        "xref_count": _xref_count_to(addr),
        "branch_to": None,
        "is_cond": False,
        "is_call": False,
        "patched": False,
    }


# ---------------------------------------------------------------------------
# Objective-C helpers & Legacy Text Views (preserved from /work/pi)
# ---------------------------------------------------------------------------


def _entries():
    return _iter(_program().getSymbolTable().getExternalEntryPointIterator())


def _view_overview():
    program = _program()
    blocks = _all_blocks(program)
    entries = list(_entries())
    funcs = list(_funcs())
    base = _addr_ea(program.getImageBase())
    entry = _addr_ea(entries[0]) if entries else base
    min_ea = _addr_ea(blocks[0].getStart()) if blocks else _addr_ea(program.getMinAddress())
    max_ea = _addr_ea(blocks[-1].getEnd()) + 1 if blocks else _addr_ea(program.getMaxAddress()) + 1
    lines = [
        f"{program.getName()} — {program.getExecutableFormat()}, {program.getLanguage().getProcessor()} {program.getDefaultPointerSize() * 8}-bit",
        f"base 0x{base:x} entry 0x{entry:x} range 0x{min_ea:x}-0x{max_ea:x}",
        f"md5 {program.getExecutableMD5()} sha256 {program.getExecutableSHA256()}",
        f"segments ({len(blocks)}):",
    ]
    for block in blocks:
        perm = "".join(c if enabled else "-" for c, enabled in (
            ("r", block.isRead()), ("w", block.isWrite()), ("x", block.isExecute()),
        ))
        lines.append(f"  {block.getName()} 0x{_addr_ea(block.getStart()):x}-0x{_addr_ea(block.getEnd()) + 1:x} {perm} ")
    lines.append(f"entry points ({len(entries)}):")
    for address in entries[:_OVERVIEW_ENTRY_LIMIT]:
        ea = _addr_ea(address)
        lines.append(f"  0x{ea:x} {name_of(ea)}")
    if len(entries) > _OVERVIEW_ENTRY_LIMIT:
        lines.append(f"  … {len(entries) - _OVERVIEW_ENTRY_LIMIT} more (:exports)")
    lines.append(f"counts: {len(funcs)} functions, {len(imports())} imports, {len(entries)} exports, {len(strings())} strings")
    lines.append(f"functions ({len(funcs)}):")
    for f in funcs:
        lines.append(f"  0x{_addr_ea(f.getEntryPoint()):x}  {int(f.getBody().getNumAddresses()):>6}  {f.getName()}")
    return _text(lines)


def _view_imports():
    return _text(f"{_hex(ea) if ea is not None else '-'}  {lib}!{name}" for ea, lib, name in imports())


def _view_exports():
    return _text(f"0x{_addr_ea(address):x}  {name_of(_addr_ea(address))}" for address in _entries())


def _view_strings():
    return _text(f"0x{ea:x}  {json.dumps(s, ensure_ascii=False)}" for ea, s in strings())


def _view_xrefs(target):
    ea = resolve(target)
    refs = xrefs_to(ea)
    lines = [f"xrefs to {name_of(ea)} (0x{ea:x}): {len(refs)}"]
    for ref in refs:
        lines.append(f"0x{ref['from']:x}  {ref['type']}  in {ref['func'] or '-'}")
    return _text(lines)


_TARGET_VIEWS = {"pseudocode": pseudocode, "asm": asm, "xrefs": _view_xrefs}
_PLAIN_VIEWS = {
    "overview": _view_overview,
    "imports": _view_imports,
    "exports": _view_exports,
    "strings": _view_strings,
}


def _has_objc_metadata(program):
    return any(str(block.getName()).startswith("__objc_") for block in program.getMemory().getBlocks())


def _seed_objc_types(program):
    """Cache-extracted images may lack the typedefs required by the message analyzer."""
    Objc2Constants = jpype.JClass("ghidra.app.util.bin.format.objc.objc2.Objc2Constants")
    TypedefDataType = jpype.JClass("ghidra.program.model.data.TypedefDataType")
    VoidDataType = jpype.JClass("ghidra.program.model.data.VoidDataType")
    CharDataType = jpype.JClass("ghidra.program.model.data.CharDataType")
    types = program.getDataTypeManager()
    category = Objc2Constants.CATEGORY_PATH
    added = False
    with pyghidra.transaction(program, "omp: Objective-C types"):
        for name, base in (("ID", VoidDataType.dataType), ("SEL", CharDataType.dataType)):
            if types.getDataType(category, name) is None:
                pointer = PointerDataType(base, program.getDefaultPointerSize())
                types.addDataType(TypedefDataType(category, name, pointer), DataTypeConflictHandler.DEFAULT_HANDLER)
                added = True
    return added


def _repair_objc_retain(program):
    """The arm64 retain fixups incorrectly preserve x0 instead of returning xN."""
    output = program.getRegister("x0")
    if output is None:
        return
    VoidDataType = jpype.JClass("ghidra.program.model.data.VoidDataType")
    ParameterImpl = jpype.JClass("ghidra.program.model.listing.ParameterImpl")
    ReturnParameterImpl = jpype.JClass("ghidra.program.model.listing.ReturnParameterImpl")
    VariableStorage = jpype.JClass("ghidra.program.model.listing.VariableStorage")
    FunctionUpdateType = jpype.JClass("ghidra.program.model.listing.Function$FunctionUpdateType")
    List = jpype.JClass("java.util.List")
    pointer = PointerDataType(VoidDataType.dataType, program.getDefaultPointerSize())
    with pyghidra.transaction(program, "omp: Objective-C retain registers"):
        for function in _iter(program.getFunctionManager().getFunctions(True)):
            match = re.fullmatch(r"_objc_retain_x([0-9]+)", str(function.getName()))
            if (match is None or function.getCallFixup() is None or
                    function.getSignatureSource() == SourceType.USER_DEFINED):
                continue
            input_register = program.getRegister("x" + match.group(1))
            if input_register is None:
                continue
            function.setCallFixup(None)
            parameter = ParameterImpl("object", pointer, VariableStorage(program, input_register), program)
            result = ReturnParameterImpl(pointer, VariableStorage(program, output), program)
            function.updateFunction("default", result, List.of(parameter),
                                    FunctionUpdateType.CUSTOM_STORAGE, True, SourceType.ANALYSIS)


# ---------------------------------------------------------------------------
# Metadata & Segments Helpers
# ---------------------------------------------------------------------------


def _block_class(block):
    if block.isExternalBlock():
        return "EXTERN"
    if not block.isInitialized():
        return "BSS"
    if block.isExecute():
        return "CODE"
    if not block.isWrite():
        return "CONST"
    return "DATA"


def _segments_list():
    program = _program()
    bits = int(program.getDefaultPointerSize()) * 8
    out = []
    for block in _all_blocks(program):
        perm = "".join(
            c if ok else "-"
            for c, ok in (("r", block.isRead()), ("w", block.isWrite()), ("x", block.isExecute()))
        )
        file_offset = None
        try:
            infos = block.getSourceInfos()
            if infos is not None and len(infos) > 0:
                off = int(infos[0].getFileBytesOffset())
                if off >= 0:
                    file_offset = off
        except Exception:
            pass
        out.append({
            "name": str(block.getName()),
            "start_ea": _addr_ea(block.getStart()),
            "end_ea": _addr_ea(block.getEnd()) + 1,
            "file_offset": file_offset,
            "perm": perm,
            "class": _block_class(block),
            "bitness": bits,
        })
    return out


def _collect_local_types():
    """Collect local structs, unions, enums, and typedefs deduplicated by name."""
    dtm = _program().getDataTypeManager()
    seen = {}
    for dt in _iter(dtm.getAllDataTypes()):
        if isinstance(dt, Structure):
            kind = "struct"
        elif isinstance(dt, Union):
            kind = "union"
        elif isinstance(dt, EnumDataType):
            kind = "enum"
        elif isinstance(dt, TypeDef):
            kind = "typedef"
        else:
            continue
        name = str(dt.getName())
        if not name:
            continue
        # Prefer program-local categories over generic/builtin duplicates.
        if name not in seen or str(dt.getCategoryPath()) == "/":
            seen[name] = (dt, kind)
    return seen


def _binary_meta():
    program = _program()
    blocks = _all_blocks(program)
    base = _addr_ea(program.getImageBase())
    min_ea = _addr_ea(blocks[0].getStart()) if blocks else _addr_ea(program.getMinAddress())
    max_ea = _addr_ea(blocks[-1].getEnd()) + 1 if blocks else _addr_ea(program.getMaxAddress()) + 1
    entries = list(_entries())
    entry_ea = _addr_ea(entries[0]) if entries else base

    # Item counts
    func_count = int(program.getFunctionManager().getFunctionCount())
    str_count = sum(1 for _ in _iter(DefinedStringIterator.forProgram(program)))
    ext_mgr = program.getExternalManager()
    imp_count = sum(
        1 for lib in ext_mgr.getExternalLibraryNames()
        for _ in _iter(ext_mgr.getExternalLocations(lib))
    )
    type_count = len(_collect_local_types())

    sha = str(program.getExecutableSHA256() or "").strip() or _BINARY_SHA256
    return {
        "backend": "ghidra",
        "backend_label": f"Ghidra {_GHIDRA_VERSION}",
        "module": str(program.getName()),
        "format": _normalize_format(program),
        "arch": _normalize_arch(program),
        "bitness": int(program.getDefaultPointerSize()) * 8,
        "endian": "big" if program.getLanguage().isBigEndian() else "little",
        "base_ea": base,
        "min_ea": min_ea,
        "max_ea": max_ea,
        "entry_ea": entry_ea,
        "db_path": _DATABASE_PATH,
        "sha256": sha,
        "fat": None,
        "capabilities": {
            "decompiler": _can_decompile(),
            "il_levels": ["pseudocode"],
            "undo": True,
            "patch_bytes": True,
            "edit_types": True,
            "python_repl": True,
        },
        "counts": {
            "functions": func_count,
            "strings": str_count,
            "types": type_count,
            "imports": imp_count,
            "exports": len(entries),
            "segments": len(blocks),
        },
    }


def _file_sha256(path):
    try:
        h = hashlib.sha256()
        with open(path, "rb") as f:
            while True:
                chunk = f.read(1 << 20)
                if not chunk:
                    break
                h.update(chunk)
        return h.hexdigest()
    except OSError:
        return None


# ---------------------------------------------------------------------------
# RPC methods (NDJSON v2)
# ---------------------------------------------------------------------------


def _rpc_open(params):
    global PROJECT, PROGRAM, CONSUMER, FLAT, _DATABASE_PATH, _BINARY_SHA256
    if PROJECT is not None:
        raise RuntimeError("a project is already open in this worker")

    launcher = HeadlessPyGhidraLauncher(install_dir=Path(os.environ["GHIDRA_INSTALL_DIR"]))
    launcher.add_vmargs("-Xrs")
    launcher.start()
    _init_java()

    raw_path = params.get("path") or params.get("binary")
    if not raw_path:
        raise ValueError("open requires 'path'")
    binary = os.path.abspath(raw_path)
    directory = os.path.dirname(binary)
    project_directory = (
        params.get("project_dir")
        or params.get("project")
        or os.environ.get("OMP_GHIDRA_PROJECT_DIR")
        or directory
    )
    os.makedirs(project_directory, exist_ok=True)
    name = params.get("program_name") or os.path.basename(binary)
    is_new = bool(params.get("new", False))

    # The supervisor holds its OS database lock, so only stale project locks can remain here.
    lock_path = str(ProjectLocator(project_directory, "omp").getProjectLockFile())
    for stale in (lock_path, lock_path + "~"):
        try:
            os.unlink(stale)
        except FileNotFoundError:
            pass

    PROJECT = pyghidra.open_project(project_directory, "omp", create=True)
    existing_file = PROJECT.getProjectData().getFile("/" + name)
    if existing_file is not None and is_new:
        try:
            existing_file.delete()
            existing_file = None
        except Exception:
            pass
    if existing_file is None:
        with pyghidra.program_loader().project(PROJECT).source(binary).projectFolderPath("/").name(name).load() as results:
            results.save(MONITOR)

    PROGRAM, CONSUMER = pyghidra.consume_program(PROJECT, "/" + name)
    _DATABASE_PATH = os.path.join(project_directory, "omp.gpr")
    _BINARY_SHA256 = _file_sha256(binary)

    with pyghidra.transaction(PROGRAM, "omp: analysis"):
        macho = str(PROGRAM.getExecutableFormat()) == "Mac OS X Mach-O"
        seeded = _seed_objc_types(PROGRAM) if macho and _has_objc_metadata(PROGRAM) else False
        if not GhidraProgramUtilities.isAnalyzed(PROGRAM) or seeded:
            pyghidra.analyze(PROGRAM, MONITOR)
            # PyGhidra cancels the supplied monitor on successful analysis completion.
            _clear_monitor()
        if macho:
            _repair_objc_retain(PROGRAM)
    if PROGRAM.isChanged():
        PROGRAM.save("omp: analysis", MONITOR)

    FLAT = FlatProgramAPI(PROGRAM)
    _PATCHED_BYTES.clear()
    _invalidate_caches()

    NS.clear()
    NS.update({
        "__name__": "__ghidra_exec__", "__builtins__": __builtins__,
        "program": PROGRAM, "currentProgram": PROGRAM, "project": PROJECT,
        "flat": FLAT, "monitor": MONITOR, "pyghidra": pyghidra, "jpype": jpype,
    })
    NS.update({h.__name__: h for h in _HELPERS})
    return _binary_meta()


def _rpc_status(params):
    if PROGRAM is None:
        return {"open": False, "dirty": False}
    return {"open": True, "dirty": bool(PROGRAM.isChanged()), **_binary_meta()}


def _rpc_nav_band(params):
    program = _program()
    bucket_count = max(1, min(4096, int(params.get("buckets", 512))))
    blocks = _all_blocks(program)
    segments = _segments_list()
    if not blocks:
        return {"min_ea": 0, "max_ea": 0, "buckets": [], "segments": segments}

    min_ea = _addr_ea(blocks[0].getStart())
    max_ea = _addr_ea(blocks[-1].getEnd()) + 1
    span = max(1, max_ea - min_ea)

    # Precompute block spans for fast bucket lookup
    block_spans = [
        (
            _addr_ea(b.getStart()),
            _addr_ea(b.getEnd()) + 1,
            b.isExternalBlock() or str(b.getName()).lower() in (
                "external", ".plt", ".plt.got", ".got", ".got.plt", ".iat",
                "__stubs", "__stub_helper", "__la_symbol_ptr", "__got",
            ),
        )
        for b in blocks
    ]

    fm = program.getFunctionManager()
    listing = program.getListing()
    buckets = []

    for i in range(bucket_count):
        b_start = min_ea + (span * i) // bucket_count
        b_end = min_ea + (span * (i + 1)) // bucket_count
        if b_end <= b_start:
            b_end = b_start + 1

        # Find overlapping block
        matched_block = None
        for bs, be, is_ext in block_spans:
            if bs < b_end and be > b_start:
                matched_block = (bs, be, is_ext)
                break

        if matched_block is None:
            kind = "hole"
        elif matched_block[2]:
            kind = "external"
        else:
            sample_ea = max(b_start, matched_block[0])
            mid_ea = (sample_ea + min(b_end, matched_block[1])) // 2
            sample_addr = _address(mid_ea)
            f = fm.getFunctionContaining(sample_addr)
            if f is None:
                f = fm.getFunctionContaining(_address(sample_ea))
            if f is not None:
                if f.isExternal() or f.isThunk():
                    kind = "external"
                elif f.getSignatureSource() == SourceType.IMPORTED:
                    kind = "library_func"
                else:
                    kind = "regular_func"
            else:
                cu = listing.getCodeUnitContaining(sample_addr)
                if cu is None:
                    cu = listing.getCodeUnitContaining(_address(sample_ea))
                if isinstance(cu, Instruction):
                    kind = "instruction"
                elif isinstance(cu, Data) and cu.isDefined():
                    if StringDataInstance.isString(cu):
                        kind = "string"
                    else:
                        kind = "data"
                else:
                    kind = "unexplored"

        buckets.append({"kind": kind, "start_ea": b_start, "end_ea": b_end})

    return {
        "min_ea": min_ea,
        "max_ea": max_ea,
        "buckets": buckets,
        "segments": segments,
    }


def _rpc_linear_metrics(params):
    cache = _ensure_linear_index()
    return {
        "total_rows": len(cache["rows"]),
        "segments": cache["segments"],
    }


def _rpc_linear_slice(params):
    cache = _ensure_linear_index()
    total = len(cache["rows"])
    start_row = max(0, int(params.get("start_row", 0)))
    count = max(0, min(2000, int(params.get("count", 100))))
    end_row = min(total, start_row + count)
    rows = [_materialize_linear_row(cache, idx) for idx in range(start_row, end_row)]
    return {
        "start_row": start_row,
        "total_rows": total,
        "rows": rows,
    }


def _rpc_linear_locate(params):
    ea = _parse_ea_loose(params["ea"])
    cache = _ensure_linear_index()
    rows = cache["rows"]
    row_eas = cache["row_eas"]
    if not rows:
        return {"row_idx": None}

    idx = bisect.bisect_left(row_eas, ea)
    # Prefer the actual instruction/data/folded row at `ea` over banners/labels if multiple share `ea`.
    if idx < len(rows) and row_eas[idx] == ea:
        best = idx
        j = idx
        while j < len(rows) and row_eas[j] == ea:
            if rows[j][0] in (_ROW_INSN, _ROW_DATA, _ROW_FOLDED):
                best = j
                break
            j += 1
        return {"row_idx": best}

    # Check if `ea` falls inside the previous row's address span `[r_ea, r_ea + r_size)`.
    if idx > 0:
        prev = idx - 1
        _, r_ea, r_size, _ = rows[prev]
        if r_ea <= ea < r_ea + max(r_size, 1):
            return {"row_idx": prev}
        # Walk back past zero-size posterior rows that share the previous item's EA.
        k = prev
        while k >= 0 and rows[k][2] == 0 and rows[k][1] == r_ea:
            k -= 1
        if k >= 0:
            _, k_ea, k_size, _ = rows[k]
            if k_ea <= ea < k_ea + max(k_size, 1):
                return {"row_idx": k}

    # Clamp to nearest mapped row if within overall range
    if idx < len(rows):
        return {"row_idx": idx}
    return {"row_idx": len(rows) - 1}


def _rpc_cfg(params):
    f = func(params["func_ea"])
    program = _program()
    listing = program.getListing()
    symtab = program.getSymbolTable()

    func_ea = _addr_ea(f.getEntryPoint())
    model = BasicBlockModel(program)
    raw_blocks = list(_iter(model.getCodeBlocksContaining(f.getBody(), MONITOR)))
    raw_blocks.sort(key=lambda b: _addr_ea(b.getMinAddress()))

    start_to_id = {}
    for idx, b in enumerate(raw_blocks):
        start_to_id[_addr_ea(b.getMinAddress())] = idx

    entry_id = 0
    for idx, b in enumerate(raw_blocks):
        if b.contains(f.getEntryPoint()):
            entry_id = idx
            break

    blocks_out = []
    edges_out = []
    seen_edges = set()

    for idx, b in enumerate(raw_blocks):
        b_start = _addr_ea(b.getMinAddress())
        b_end = _addr_ea(b.getMaxAddress()) + 1
        sym = symtab.getPrimarySymbol(b.getMinAddress())
        label = str(sym.getName()) if sym is not None else f"loc_{b_start:x}"
        seg_name = _seg_name(b_start)

        lines = []
        last_ins = None
        for ins in _iter(listing.getInstructions(b, True)):
            lines.append(_format_instruction_line(ins, len(lines), seg_name))
            last_ins = ins

        blocks_out.append({
            "id": idx,
            "start_ea": b_start,
            "end_ea": b_end,
            "label": label,
            "lines": lines,
        })

        last_cond = bool(last_ins.getFlowType().isConditional()) if last_ins is not None else False
        for ref in _iter(b.getDestinations(MONITOR)):
            flow = ref.getFlowType()
            if flow.isCall():
                continue
            dst_addr = ref.getDestinationAddress()
            if dst_addr is None:
                continue
            dst_ea = _addr_ea(dst_addr)
            dst_id = start_to_id.get(dst_ea)
            if dst_id is None:
                # Match destination inside a block if BasicBlockModel split differently
                for cand_id, cand_b in enumerate(raw_blocks):
                    if cand_b.contains(dst_addr):
                        dst_id = cand_id
                        break
            if dst_id is None:
                continue

            if flow.isConditional():
                ekind = "true"
            elif flow.isFallthrough():
                ekind = "false" if last_cond else "unconditional"
            elif flow.isComputed() and flow.isJump():
                ekind = "switch"
            else:
                ekind = "unconditional"

            key = (idx, dst_id, ekind)
            if key not in seen_edges:
                seen_edges.add(key)
                edges_out.append({"from": idx, "to": dst_id, "kind": ekind})

    return {
        "func_ea": func_ea,
        "func_name": str(f.getName()),
        "entry_id": entry_id,
        "blocks": blocks_out,
        "edges": edges_out,
    }


def _rpc_call_graph(params):
    program = _program()
    ea = resolve(params["ea"])
    depth = max(1, min(4, int(params.get("depth", 2))))
    direction = str(params.get("dir", "both")).lower()
    want_callers = direction in ("both", "callers")
    want_callees = direction in ("both", "callees")

    fm = program.getFunctionManager()
    center_func = fm.getFunctionContaining(_address(ea))
    center_ea = _addr_ea(center_func.getEntryPoint()) if center_func is not None else ea

    nodes = []
    ea_to_id = {}
    edges = []
    seen_edges = set()
    max_nodes = 200

    def _add_func_node(f):
        fea = _addr_ea(f.getEntryPoint())
        if fea in ea_to_id:
            return ea_to_id[fea]
        if len(nodes) >= max_nodes:
            return None
        nid = len(nodes)
        ea_to_id[fea] = nid
        kind = "import" if (f.isExternal() or f.isThunk()) else "func"
        nodes.append({
            "id": nid,
            "ea": fea,
            "name": str(f.getName()),
            "kind": kind,
            "is_center": fea == center_ea,
        })
        return nid

    if center_func is None:
        # Non-function symbol center: include symbol node + calling functions
        ea_to_id[center_ea] = 0
        nodes.append({
            "id": 0,
            "ea": center_ea,
            "name": name_of(center_ea),
            "kind": "data",
            "is_center": True,
        })
        if want_callers:
            for ref in _xrefs_to(center_ea):
                cf = fm.getFunctionContaining(ref.getFromAddress())
                if cf is not None:
                    cid = _add_func_node(cf)
                    if cid is not None and (cid, 0) not in seen_edges:
                        seen_edges.add((cid, 0))
                        edges.append({"from": cid, "to": 0, "kind": "unconditional"})
        return {"center_ea": center_ea, "nodes": nodes, "edges": edges}

    _add_func_node(center_func)
    frontier = [(center_func, 0)]
    visited = {center_ea}

    while frontier and len(nodes) < max_nodes:
        cur_f, d = frontier.pop(0)
        if d >= depth:
            continue
        cur_id = ea_to_id[_addr_ea(cur_f.getEntryPoint())]
        if want_callers:
            for caller in cur_f.getCallingFunctions(MONITOR):
                cid = _add_func_node(caller)
                if cid is None:
                    continue
                if (cid, cur_id) not in seen_edges:
                    seen_edges.add((cid, cur_id))
                    edges.append({"from": cid, "to": cur_id, "kind": "unconditional"})
                cea = _addr_ea(caller.getEntryPoint())
                if cea not in visited:
                    visited.add(cea)
                    frontier.append((caller, d + 1))
        if want_callees:
            for callee in cur_f.getCalledFunctions(MONITOR):
                cid = _add_func_node(callee)
                if cid is None:
                    continue
                if (cur_id, cid) not in seen_edges:
                    seen_edges.add((cur_id, cid))
                    edges.append({"from": cur_id, "to": cid, "kind": "unconditional"})
                cea = _addr_ea(callee.getEntryPoint())
                if cea not in visited:
                    visited.add(cea)
                    frontier.append((callee, d + 1))

    return {
        "center_ea": center_ea,
        "nodes": nodes,
        "edges": edges,
    }


def _classify_clang_token(tok, text):
    """Map a Ghidra ClangToken to (TokenKind, target_ea, ident)."""
    program = _program()
    target = None
    ident = None

    if ClangCommentToken is not None and isinstance(tok, ClangCommentToken):
        return "comment", None, None

    if ClangFuncNameToken is not None and isinstance(tok, ClangFuncNameToken):
        pcode_op = None
        try:
            pcode_op = tok.getPcodeOp()
        except Exception:
            pass
        if pcode_op is not None and pcode_op.getNumInputs() > 0:
            inp0 = pcode_op.getInput(0)
            if inp0 is not None:
                a = inp0.getAddress()
                if a is not None and a.getAddressSpace().isMemorySpace():
                    target = _addr_ea(a)
        if target is None:
            for sym in program.getSymbolTable().getGlobalSymbols(text):
                if sym.getAddress().getAddressSpace().isMemorySpace():
                    target = _addr_ea(sym.getAddress())
                    break
        is_imp = target is not None and _is_import_address(_address(target))
        return ("import" if is_imp else "symbol"), target, f"func:{text}"

    if ClangTypeToken is not None and isinstance(tok, ClangTypeToken):
        return "type_name", None, f"type:{text}"

    if ClangFieldToken is not None and isinstance(tok, ClangFieldToken):
        return "field", None, f"field:{text}"

    if ClangLabelToken is not None and isinstance(tok, ClangLabelToken):
        a = tok.getMinAddress()
        if a is not None and a.getAddressSpace().isMemorySpace():
            target = _addr_ea(a)
        return "label", target, f"sym:{text}"

    if ClangVariableToken is not None and isinstance(tok, ClangVariableToken):
        # Check whether this variable token is actually a string/number constant or global symbol.
        if (text.startswith('"') and text.endswith('"')) or (text.startswith("'") and text.endswith("'")):
            return "string_lit", None, None
        try:
            hv = tok.getHighVariable()
            if hv is not None:
                sym = hv.getSymbol()
                if sym is not None and sym.isGlobal():
                    storage = sym.getStorage()
                    if storage is not None and storage.getMinAddress() is not None:
                        a = storage.getMinAddress()
                        if a.getAddressSpace().isMemorySpace():
                            target = _addr_ea(a)
                    return "symbol", target, f"sym:{text}"
        except Exception:
            pass
        if text.startswith("0x") or text.startswith("-0x") or text.lstrip("-").isdigit():
            return "immediate", None, None
        return "variable", None, f"lvar:{text}"

    if ClangOpToken is not None and isinstance(tok, ClangOpToken):
        return "punctuation", None, None

    # ClangSyntaxToken or generic ClangToken
    try:
        stype = int(tok.getSyntaxType())
        if ClangToken is not None:
            if stype == int(ClangToken.KEYWORD_COLOR):
                return "keyword", None, None
            if stype == int(ClangToken.COMMENT_COLOR):
                return "comment", None, None
            if stype == int(ClangToken.TYPE_COLOR):
                return "type_name", None, f"type:{text}"
            if stype == int(ClangToken.FUNCTION_COLOR):
                return "symbol", None, f"func:{text}"
            if stype == int(ClangToken.VARIABLE_COLOR) or stype == int(ClangToken.PARAMETER_COLOR):
                return "variable", None, f"lvar:{text}"
            if stype == int(ClangToken.GLOBAL_COLOR):
                return "symbol", None, f"sym:{text}"
            if stype == int(ClangToken.CONST_COLOR):
                if text.startswith('"') or text.startswith("'"):
                    return "string_lit", None, None
                return "immediate", None, None
    except Exception:
        pass

    stripped = text.strip()
    if not stripped:
        return "plain", None, None
    if stripped in _C_KEYWORDS:
        return "keyword", None, None
    if stripped in _C_TYPE_WORDS:
        return "type_name", None, f"type:{stripped}"
    if stripped.startswith('"') or stripped.startswith("'"):
        return "string_lit", None, None
    if stripped.startswith("0x") or stripped.startswith("-0x") or stripped.isdigit():
        return "immediate", None, None
    if all(ch in "[](){};,+-*/%&|^!~=<>?:." for ch in stripped):
        return "punctuation", None, None
    return "plain", None, None


def _tokenize_c_line(raw):
    """Fallback C syntax tokenizer when Ghidra ClangToken markup is unavailable."""
    cleaned = _strip_ctrl(raw)
    if not cleaned:
        return []
    out = []
    # Split off trailing // comment outside quotes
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
    code_part = cleaned[:cmt_idx] if cmt_idx >= 0 else cleaned
    cmt_part = cleaned[cmt_idx:] if cmt_idx >= 0 else ""

    after_member = False
    for m in _C_CHUNK_RE.finditer(code_part):
        part = m.group(0)
        if part.isspace():
            out.append(_tok(part, "plain"))
            continue
        if part in (".", "->"):
            out.append(_tok(part, "punctuation"))
            after_member = True
            continue
        if part[0] in ('"', "'"):
            out.append(_tok(part, "string_lit"))
            after_member = False
            continue
        if part[0].isdigit():
            out.append(_tok(part, "immediate"))
            after_member = False
            continue
        if part[0].isalpha() or part[0] == "_":
            if after_member:
                out.append(_tok(part, "field", ident=f"field:{part}"))
            elif part in _C_KEYWORDS:
                out.append(_tok(part, "keyword"))
            elif part in _C_TYPE_WORDS:
                out.append(_tok(part, "type_name", ident=f"type:{part}"))
            else:
                out.append(_tok(part, "plain"))
            after_member = False
            continue
        out.append(_tok(part, "punctuation"))
        after_member = False
    if cmt_part:
        out.append(_tok(cmt_part, "comment"))
    return out


def _walk_clang_lines_fallback(markup):
    """Fallback line splitter if DecompilerUtils.toLines is unavailable."""
    lines = [[]]

    def _visit(node):
        if ClangBreak is not None and isinstance(node, ClangBreak):
            indent = " " * (int(node.getIndent()) * 2)
            lines.append([("indent", indent)])
            return
        if hasattr(node, "numChildren") and int(node.numChildren()) > 0:
            for i in range(int(node.numChildren())):
                _visit(node.Child(i))
        elif ClangToken is not None and isinstance(node, ClangToken):
            lines[-1].append(("tok", node))

    _visit(markup)
    return lines


def _extract_lvars(high_func):
    lvars = []
    if high_func is None:
        return lvars
    lsm = high_func.getLocalSymbolMap()
    if lsm is None:
        return lvars
    for sym in _iter(lsm.getSymbols()):
        name = str(sym.getName())
        dt = sym.getDataType()
        ty = str(dt.getDisplayName()) if dt is not None else ""
        is_arg = bool(sym.isParameter())
        storage = sym.getStorage()
        location = str(storage) if storage is not None else ""
        stack_off = None
        if storage is not None:
            try:
                if storage.isStackStorage():
                    stack_off = int(storage.getStackOffset())
            except Exception:
                pass
        lvars.append({
            "name": name,
            "ty": ty,
            "location": location,
            "is_arg": is_arg,
            "stack_off": stack_off,
        })
    return lvars


def _decompile_fallback(f, notice):
    program = _program()
    func_ea = _addr_ea(f.getEntryPoint())
    seg_name = _seg_name(func_ea)
    lines = []
    ea_map = []
    for idx, ins in enumerate(_iter(program.getListing().getInstructions(f.getBody(), True))):
        dline = _format_instruction_line(ins, idx, seg_name)
        text_len = sum(len(t["text"]) for t in dline["tokens"])
        lines.append({
            "line": idx,
            "ea": dline["ea"],
            "tokens": dline["tokens"],
        })
        ea_map.append({
            "ea": dline["ea"],
            "line": idx,
            "col_start": 0,
            "col_end": text_len,
        })
    return {
        "func_ea": func_ea,
        "func_name": str(f.getName()),
        "il_level": "pseudocode",
        "signature": str(f.getPrototypeString(False, False)),
        "lines": lines,
        "ea_map": ea_map,
        "lvars": [],
        "notice": notice,
    }


def _rpc_decompile(params):
    f = func(params["func_ea"])
    func_ea = _addr_ea(f.getEntryPoint())
    decomp, err = _ensure_decomp()
    if decomp is None:
        return _decompile_fallback(f, f"Decompiler unavailable: {err}; showing disassembly")

    try:
        res = decomp.decompileFunction(f, 60, MONITOR)
    except Exception as e:
        return _decompile_fallback(f, f"Decompiler error: {e}; showing disassembly")

    if not res.decompileCompleted():
        msg = str(res.getErrorMessage() or "unknown error")
        return _decompile_fallback(f, f"Decompilation failed: {msg}; showing disassembly")

    markup = res.getCCodeMarkup()
    high_func = res.getHighFunction()
    decomp_func = res.getDecompiledFunction()
    signature = str(decomp_func.getSignature()).strip() if decomp_func is not None else str(f.getPrototypeString(False, False))

    lines_out = []
    ea_map = []

    if markup is not None and DecompilerUtils is not None:
        clang_lines = DecompilerUtils.toLines(markup)
        for line_idx, cl in enumerate(clang_lines):
            tokens = []
            col = 0
            line_ea = None
            indent = str(cl.getIndentString() or "")
            if indent:
                tokens.append(_tok(indent, "plain"))
                col += len(indent)
            for tok in cl.getAllTokens():
                text = str(tok.getText())
                if not text:
                    continue
                kind, target, ident = _classify_clang_token(tok, text)
                tokens.append(_tok(text, kind, target=target, ident=ident))
                min_addr = tok.getMinAddress()
                if min_addr is not None and min_addr.getAddressSpace().isMemorySpace():
                    tea = _addr_ea(min_addr)
                    if line_ea is None:
                        line_ea = tea
                    ea_map.append({
                        "ea": tea,
                        "line": line_idx,
                        "col_start": col,
                        "col_end": col + len(text),
                    })
                col += len(text)
            lines_out.append({
                "line": line_idx,
                "ea": line_ea,
                "tokens": tokens,
            })
    elif markup is not None:
        raw_lines = _walk_clang_lines_fallback(markup)
        for line_idx, items in enumerate(raw_lines):
            tokens = []
            col = 0
            line_ea = None
            for tag, obj in items:
                if tag == "indent":
                    if obj:
                        tokens.append(_tok(obj, "plain"))
                        col += len(obj)
                else:
                    text = str(obj.getText())
                    if not text:
                        continue
                    kind, target, ident = _classify_clang_token(obj, text)
                    tokens.append(_tok(text, kind, target=target, ident=ident))
                    min_addr = obj.getMinAddress()
                    if min_addr is not None and min_addr.getAddressSpace().isMemorySpace():
                        tea = _addr_ea(min_addr)
                        if line_ea is None:
                            line_ea = tea
                        ea_map.append({
                            "ea": tea,
                            "line": line_idx,
                            "col_start": col,
                            "col_end": col + len(text),
                        })
                    col += len(text)
            lines_out.append({
                "line": line_idx,
                "ea": line_ea,
                "tokens": tokens,
            })
    else:
        c_code = str(decomp_func.getC()) if decomp_func is not None else ""
        for line_idx, raw in enumerate(c_code.splitlines()):
            lines_out.append({
                "line": line_idx,
                "ea": func_ea if line_idx == 0 else None,
                "tokens": _tokenize_c_line(raw),
            })

    return {
        "func_ea": func_ea,
        "func_name": str(f.getName()),
        "il_level": "pseudocode",
        "signature": signature,
        "lines": lines_out,
        "ea_map": ea_map,
        "lvars": _extract_lvars(high_func),
        "notice": None,
    }


def _rpc_list_functions(params):
    offset = max(0, int(params.get("offset", 0)))
    limit = max(1, min(1000, int(params.get("limit", 200))))
    rx = _regex(params.get("filter"))
    sort = str(params.get("sort", "address")).lower()
    need_all_xrefs = sort == "xrefs_desc"

    entries = []
    for f in _funcs():
        name = str(f.getName())
        demangled = _demangle(name)
        if rx is not None and not (rx.search(name) or (demangled and rx.search(demangled))):
            continue
        entry = f.getEntryPoint()
        ea = _addr_ea(entry)
        body = f.getBody()
        end_ea = _addr_ea(body.getMaxAddress()) + 1 if not body.isEmpty() else ea
        size = int(body.getNumAddresses())
        xrefs = _xref_count_to(entry) if need_all_xrefs else None
        entries.append((f, ea, end_ea, name, demangled, size, xrefs))

    if sort == "name":
        entries.sort(key=lambda e: e[3].lower())
    elif sort == "size_desc":
        entries.sort(key=lambda e: (-e[5], e[1]))
    elif sort == "xrefs_desc":
        entries.sort(key=lambda e: (-(e[6] or 0), e[1]))
    else:
        entries.sort(key=lambda e: e[1])

    total = len(entries)
    page = entries[offset:offset + limit]
    items = []
    for f, ea, end_ea, name, demangled, size, xrefs in page:
        flags = []
        if f.isThunk():
            flags.append("thunk")
        if f.isExternal() or f.getSignatureSource() == SourceType.IMPORTED:
            flags.append("lib")
        if f.hasNoReturn():
            flags.append("noreturn")
        if f.getSignatureSource() == SourceType.USER_DEFINED:
            flags.append("user")
        items.append({
            "ea": ea,
            "end_ea": end_ea,
            "name": name,
            "demangled": demangled,
            "size": size,
            "seg": _seg_name(ea),
            "flags": flags,
            "xrefs": xrefs if xrefs is not None else _xref_count_to(f.getEntryPoint()),
        })

    return {"total": total, "offset": offset, "items": items}


def _string_encoding(data, sdi):
    try:
        dt_name = str(data.getDataType().getName()).lower()
        if "pascal" in dt_name:
            return "pascal"
        charset = str(sdi.getCharsetName() or "").lower()
        if "utf-16be" in charset or "utf16be" in charset:
            return "utf16be"
        if "utf-16" in charset or "utf16" in charset or "unicode" in dt_name:
            return "utf16le"
        if "utf-8" in charset or "utf8" in charset:
            return "utf8"
    except Exception:
        pass
    return "ascii"


def _rpc_list_strings(params):
    offset = max(0, int(params.get("offset", 0)))
    limit = max(1, min(1000, int(params.get("limit", 200))))
    rx = _regex(params.get("filter"))
    sort = str(params.get("sort", "address")).lower()
    need_all_xrefs = sort == "xrefs_desc"

    entries = []
    for data in _iter(DefinedStringIterator.forProgram(_program())):
        sdi = StringDataInstance.getStringDataInstance(data)
        val = sdi.getStringValue()
        if val is None:
            continue
        text = str(val)
        if rx is not None and not rx.search(text):
            continue
        addr = data.getAddress()
        ea = _addr_ea(addr)
        length = int(data.getLength())
        xrefs = _xref_count_to(addr) if need_all_xrefs else None
        entries.append((data, sdi, addr, ea, text, length, xrefs))

    if sort == "name":
        entries.sort(key=lambda e: e[4].lower())
    elif sort == "size_desc":
        entries.sort(key=lambda e: (-e[5], e[3]))
    elif sort == "xrefs_desc":
        entries.sort(key=lambda e: (-(e[6] or 0), e[3]))
    else:
        entries.sort(key=lambda e: e[3])

    total = len(entries)
    page = entries[offset:offset + limit]
    items = []
    for data, sdi, addr, ea, text, length, xrefs in page:
        items.append({
            "ea": ea,
            "text": text,
            "len": length,
            "encoding": _string_encoding(data, sdi),
            "seg": _seg_name(ea),
            "xrefs": xrefs if xrefs is not None else _xref_count_to(addr),
        })

    return {"total": total, "offset": offset, "items": items}


def _rpc_list_imports(params):
    offset = max(0, int(params.get("offset", 0)))
    limit = max(1, min(1000, int(params.get("limit", 200))))
    rx = _regex(params.get("filter"))

    program = _program()
    ext_mgr = program.getExternalManager()
    refs = program.getReferenceManager()

    rows = []
    for library in ext_mgr.getExternalLibraryNames():
        lib = str(library)
        for loc in _iter(ext_mgr.getExternalLocations(library)):
            name = str(loc.getLabel())
            if rx is not None and not rx.search(f"{lib}!{name}"):
                continue
            ext_addr = loc.getExternalSpaceAddress()
            ea = None
            xref_cnt = 0
            for ref in _iter(refs.getReferencesTo(ext_addr)):
                if ea is None and ref.getFromAddress().getAddressSpace().isMemorySpace():
                    ea = _addr_ea(ref.getFromAddress())
                xref_cnt += 1
            if ea is None:
                ea = _addr_ea(ext_addr)
            else:
                # Include calls to the thunk/slot itself
                xref_cnt = max(xref_cnt, _xref_count_to(_address(ea)))
            rows.append({
                "ea": ea,
                "module": lib,
                "name": name,
                "ordinal": None,
                "xrefs": xref_cnt,
            })

    rows.sort(key=lambda r: (r["module"].lower(), r["name"].lower(), r["ea"]))
    total = len(rows)
    return {"total": total, "offset": offset, "items": rows[offset:offset + limit]}


def _rpc_list_exports(params):
    offset = max(0, int(params.get("offset", 0)))
    limit = max(1, min(1000, int(params.get("limit", 200))))
    rx = _regex(params.get("filter"))

    rows = []
    for addr in _entries():
        ea = _addr_ea(addr)
        name = name_of(ea)
        if rx is not None and not rx.search(name):
            continue
        rows.append({
            "ea": ea,
            "name": name,
            "ordinal": None,
            "forwarder": None,
        })

    rows.sort(key=lambda r: r["ea"])
    total = len(rows)
    return {"total": total, "offset": offset, "items": rows[offset:offset + limit]}


def _rpc_list_segments(params):
    return _segments_list()


def _type_member_count(dt, kind):
    if kind in ("struct", "union"):
        return int(dt.getNumDefinedComponents())
    if kind == "enum":
        return int(dt.getCount())
    return 0


def _rpc_list_types(params):
    offset = max(0, int(params.get("offset", 0)))
    limit = max(1, min(1000, int(params.get("limit", 200))))
    rx = _regex(params.get("filter"))

    seen = _collect_local_types()
    rows = []
    for name, (dt, kind) in seen.items():
        if rx is not None and not rx.search(name):
            continue
        size = max(0, int(dt.getLength())) if not dt.isZeroLength() else 0
        align = max(1, int(dt.getAlignment()))
        rows.append({
            "name": name,
            "kind": kind,
            "size": size,
            "align": align,
            "member_count": _type_member_count(dt, kind),
        })

    rows.sort(key=lambda r: r["name"].lower())
    total = len(rows)
    return {"total": total, "offset": offset, "items": rows[offset:offset + limit]}


def _find_type_by_name(name):
    seen = _collect_local_types()
    if name in seen:
        return seen[name]
    dtm = _program().getDataTypeManager()
    for dt in _iter(dtm.getAllDataTypes()):
        if str(dt.getName()) == name:
            if isinstance(dt, Structure):
                return dt, "struct"
            if isinstance(dt, Union):
                return dt, "union"
            if isinstance(dt, EnumDataType):
                return dt, "enum"
            if isinstance(dt, TypeDef):
                return dt, "typedef"
    raise LookupError(f"type not found: {name}")


def _rpc_type_detail(params):
    name = str(params["name"])
    dt, kind = _find_type_by_name(name)
    size = max(0, int(dt.getLength())) if not dt.isZeroLength() else 0
    align = max(1, int(dt.getAlignment()))
    members = []

    if kind in ("struct", "union"):
        kw = "struct" if kind == "struct" else "union"
        decl_lines = [f"{kw} {name} {{"]
        for comp in dt.getDefinedComponents():
            off = int(comp.getOffset())
            fname = str(comp.getFieldName() or f"field_0x{off:x}")
            fty = str(comp.getDataType().getDisplayName())
            fsize = max(0, int(comp.getLength()))
            fcmt = str(comp.getComment()) if comp.getComment() else None
            members.append({
                "offset": off,
                "name": fname,
                "ty": fty,
                "size": fsize,
                "comment": fcmt,
            })
            line = f"    {fty} {fname}; // +0x{off:x} (size {fsize})"
            if fcmt:
                line += f" - {fcmt}"
            decl_lines.append(line)
        decl_lines.append("};")
        c_decl = "\n".join(decl_lines)
    elif kind == "enum":
        decl_lines = [f"enum {name} {{"]
        for ename in dt.getNames():
            en = str(ename)
            val = int(dt.getValue(en))
            ecmt = str(dt.getComment(en)) if dt.getComment(en) else None
            members.append({
                "offset": val & 0xFFFFFFFFFFFFFFFF,
                "name": en,
                "ty": "",
                "size": size,
                "comment": ecmt,
            })
            decl_lines.append(f"    {en} = 0x{val & 0xFFFFFFFFFFFFFFFF:x},")
        decl_lines.append("};")
        c_decl = "\n".join(decl_lines)
    else:
        base = str(dt.getDataType().getDisplayName()) if dt.getDataType() is not None else "void"
        c_decl = f"typedef {base} {name};"

    return {
        "name": name,
        "kind": kind,
        "size": size,
        "align": align,
        "c_decl": c_decl,
        "members": members,
    }


def _ref_kind_label(ref):
    rt = ref.getReferenceType()
    if rt.isCall():
        return "call"
    if rt.isJump():
        return "jump"
    if rt.isWrite():
        return "write"
    if rt.isRead():
        return "read"
    if rt.isData():
        return "data"
    return "offset"


def _preview_at(addr):
    program = _program()
    cu = program.getListing().getCodeUnitAt(addr)
    if cu is not None:
        return str(cu)
    return name_of(_addr_ea(addr))


def _rpc_xrefs(params):
    ea = resolve(params["ea"])
    to_list = []
    for ref in _xrefs_to(ea):
        from_addr = ref.getFromAddress()
        if not from_addr.getAddressSpace().isMemorySpace():
            continue
        to_list.append({
            "ea": _addr_ea(from_addr),
            "func": _func_name(from_addr),
            "kind": _ref_kind_label(ref),
            "preview": _preview_at(from_addr),
        })

    from_list = []
    for ref in _xrefs_from(ea):
        to_addr = ref.getToAddress()
        if not to_addr.getAddressSpace().isMemorySpace():
            continue
        from_list.append({
            "ea": _addr_ea(to_addr),
            "func": _func_name(to_addr),
            "kind": _ref_kind_label(ref),
            "preview": _preview_at(to_addr),
        })

    return {
        "ea": ea,
        "name": name_of(ea),
        "to": to_list,
        "from": from_list,
    }


def _rpc_read_bytes(params):
    ea = _parse_ea_loose(params["ea"])
    size = max(0, min(1 << 20, int(params.get("size", 256))))
    addr = _address(ea)
    raw = _read_bytes_safe(addr, size)
    return {
        "ea": ea,
        "bytes": raw,
        "file_offset": _file_offset_of(addr),
    }


def _rpc_ea_info(params):
    program = _program()
    ea = _parse_ea_loose(params["ea"])
    addr = _address(ea)
    listing = program.getListing()
    sym = program.getSymbolTable().getPrimarySymbol(addr)
    sym_name = str(sym.getName()) if sym is not None else None
    demangled = _demangle(sym_name) if sym_name else None

    f = program.getFunctionManager().getFunctionContaining(addr)
    func_name = str(f.getName()) if f is not None else None
    func_ea = _addr_ea(f.getEntryPoint()) if f is not None else None

    ty = None
    f_at = program.getFunctionManager().getFunctionAt(addr)
    if f_at is not None:
        ty = str(f_at.getPrototypeString(False, False))
    else:
        data = listing.getDefinedDataContaining(addr)
        if data is not None and data.isDefined():
            ty = str(data.getDataType().getDisplayName())

    eol = listing.getComment(CommentType.EOL, addr)
    rpt = listing.getComment(CommentType.REPEATABLE, addr)

    return {
        "ea": ea,
        "file_offset": _file_offset_of(addr),
        "seg": _seg_name(ea),
        "name": sym_name,
        "demangled": demangled,
        "func_name": func_name,
        "func_ea": func_ea,
        "ty": ty,
        "comment": str(eol) if eol else None,
        "rpt_comment": str(rpt) if rpt else None,
        "raw_bytes": _read_bytes_safe(addr, 16),
    }


def _parse_hex_pattern(query):
    tokens = query.strip().split()
    if not tokens:
        raise ValueError("empty byte pattern")
    vals = []
    masks = []
    for tok in tokens:
        if tok in ("?", "??", "**"):
            vals.append(0)
            masks.append(0)
        else:
            b = int(tok, 16)
            if not 0 <= b <= 0xFF:
                raise ValueError(f"invalid hex byte: {tok}")
            vals.append(b - 256 if b >= 128 else b)
            masks.append(-1)
    return jpype.JArray(jpype.JByte)(vals), jpype.JArray(jpype.JByte)(masks)


def _rpc_search(params):
    program = _program()
    kind = str(params.get("kind", "text")).lower()
    query = str(params.get("query", "")).strip()
    limit = max(1, min(2000, int(params.get("limit", 200))))
    if not query:
        return []

    hits = []
    seen = set()

    def _add_hit(ea, preview):
        if ea in seen or len(hits) >= limit:
            return
        seen.add(ea)
        addr = _address(ea)
        ctx = _func_name(addr) or _seg_name(ea)
        hits.append({"ea": ea, "context": ctx, "preview": preview})

    if kind == "bytes":
        vals, masks = _parse_hex_pattern(query)
        mem = program.getMemory()
        for block in _all_blocks(program):
            if not block.isInitialized():
                continue
            cur = block.getStart()
            end = block.getEnd()
            while cur is not None and cur.compareTo(end) <= 0 and len(hits) < limit:
                found = mem.findBytes(cur, end, vals, masks, True, MONITOR)
                if found is None:
                    break
                fea = _addr_ea(found)
                _add_hit(fea, _hex_bytes_str(found, len(vals)))
                if found.compareTo(end) >= 0:
                    break
                cur = found.add(1)
        return hits

    if kind == "immediate":
        target_val = int(query, 0)
        target_u64 = target_val & 0xFFFFFFFFFFFFFFFF
        for ins in _iter(program.getListing().getInstructions(True)):
            if len(hits) >= limit:
                break
            matched = False
            for i in range(int(ins.getNumOperands())):
                for obj in ins.getOpObjects(i):
                    if isinstance(obj, Scalar):
                        sv = int(obj.getSignedValue())
                        uv = int(obj.getUnsignedValue())
                        if sv == target_val or uv == target_u64:
                            matched = True
                            break
                if matched:
                    break
            if matched:
                _add_hit(_addr_ea(ins.getAddress()), str(ins))
        return hits

    # Default: text search across symbols, strings, comments, and instructions
    rx = _regex(query)
    for sym in _iter(program.getSymbolTable().getAllSymbols(True)):
        if len(hits) >= limit:
            return hits
        name = str(sym.getName())
        if rx.search(name):
            a = sym.getAddress()
            if a is not None and a.getAddressSpace().isMemorySpace():
                _add_hit(_addr_ea(a), name)

    for data in _iter(DefinedStringIterator.forProgram(program)):
        if len(hits) >= limit:
            return hits
        val = StringDataInstance.getStringDataInstance(data).getStringValue()
        if val is not None and rx.search(str(val)):
            _add_hit(_addr_ea(data.getAddress()), json.dumps(str(val), ensure_ascii=False))

    listing = program.getListing()
    for ctype in (CommentType.EOL, CommentType.PRE, CommentType.POST, CommentType.REPEATABLE):
        for addr in _iter(listing.getCommentAddressIterator(ctype, True)):
            if len(hits) >= limit:
                return hits
            cmt = listing.getComment(ctype, addr)
            if cmt and rx.search(str(cmt)):
                _add_hit(_addr_ea(addr), str(cmt))

    if len(hits) < limit:
        for ins in _iter(listing.getInstructions(True)):
            if len(hits) >= limit:
                break
            s = str(ins)
            if rx.search(s):
                _add_hit(_addr_ea(ins.getAddress()), s)

    return hits


def _rpc_patched_bytes(params):
    program = _program()
    out = {}
    # Scan file-backed modified bytes persisted in Ghidra's FileBytes if any.
    try:
        mem = program.getMemory()
        for block in _all_blocks(program):
            if not block.isInitialized():
                continue
            for info in block.getSourceInfos():
                fb = info.getFileBytes()
                if fb is None:
                    continue
                base_off = int(info.getFileBytesOffset())
                length = int(info.getLength())
                start_ea = _addr_ea(info.getMinAddress())
                # Only scan reasonably small modified spans or check if file bytes differ
                if length <= 0 or base_off < 0:
                    continue
                # Quick check: skip blocks with no modifications if API exposes it
                if hasattr(fb, "getOriginalByte") and hasattr(fb, "getModifiedByte"):
                    # Only inspect blocks if in-session patches exist or small block
                    if length <= 256 * 1024:
                        for i in range(length):
                            orig = int(fb.getOriginalByte(base_off + i)) & 0xFF
                            mod = int(fb.getModifiedByte(base_off + i)) & 0xFF
                            if orig != mod:
                                out[start_ea + i] = (orig, mod)
    except Exception:
        pass

    for ea, pair in _PATCHED_BYTES.items():
        out[ea] = pair

    return [
        {"ea": ea, "original": orig, "patched": mod}
        for ea, (orig, mod) in sorted(out.items())
    ]


# ---------------------------------------------------------------------------
# Mutations (all transactional for undo/redo)
# ---------------------------------------------------------------------------


def _mutation(ea, summary, invalidated):
    return {
        "ea": int(ea) if ea is not None else None,
        "summary": summary,
        "invalidated": list(invalidated),
    }


def _rpc_rename(params):
    target = params["target"]
    name = str(params["name"]).strip()
    if not name:
        raise ValueError("new name must not be empty")
    res = rename(target, name)
    ea = int(res["ea"], 16)
    return _mutation(ea, f"Renamed {res['old'] or _hex(ea)} to {res['new']}", ["disasm", "cfg", "pseudo", "functions", "tables"])


def _rpc_rename_lvar(params):
    f = func(params["func_ea"])
    func_ea = _addr_ea(f.getEntryPoint())
    old_name = str(params["old_name"]).strip()
    new_name = str(params["new_name"]).strip()
    if not old_name or not new_name:
        raise ValueError("old_name and new_name must not be empty")

    program = _program()
    renamed = False
    decomp, _ = _ensure_decomp()
    if decomp is not None and HighFunctionDBUtil is not None:
        res = decomp.decompileFunction(f, 60, MONITOR)
        if res.decompileCompleted() and res.getHighFunction() is not None:
            lsm = res.getHighFunction().getLocalSymbolMap()
            for sym in _iter(lsm.getSymbols()):
                if str(sym.getName()) == old_name:
                    with pyghidra.transaction(program, f"omp rename_lvar {old_name}"):
                        HighFunctionDBUtil.updateDBVariable(sym, new_name, None, SourceType.USER_DEFINED)
                    renamed = True
                    break

    if not renamed:
        for var in f.getAllVariables():
            if str(var.getName()) == old_name:
                with pyghidra.transaction(program, f"omp rename_lvar {old_name}"):
                    var.setName(new_name, SourceType.USER_DEFINED)
                renamed = True
                break

    if not renamed:
        raise LookupError(f"local variable '{old_name}' not found in {f.getName()}")

    _invalidate_caches()
    return _mutation(func_ea, f"Renamed local {old_name} to {new_name}", ["pseudo", "disasm"])


def _rpc_comment(params):
    target = params.get("ea") if params.get("ea") is not None else params.get("target")
    ea = resolve(target)
    text = str(params.get("text", ""))
    repeatable = bool(params.get("repeatable", False))
    kind = str(params.get("kind") or ("repeatable" if repeatable else "regular")).lower()

    program = _program()
    address = _address(ea)
    value = text if text else None

    if kind == "anterior":
        ctype = CommentType.PRE
    elif kind == "posterior":
        ctype = CommentType.POST
    elif kind == "repeatable":
        ctype = CommentType.REPEATABLE
    else:
        ctype = CommentType.REPEATABLE if repeatable else CommentType.EOL

    with pyghidra.transaction(program, "omp comment"):
        program.getListing().setComment(address, ctype, value)
        f = program.getFunctionManager().getFunctionAt(address)
        if f is not None and ctype in (CommentType.EOL, CommentType.REPEATABLE):
            if ctype == CommentType.REPEATABLE:
                f.setRepeatableComment(value)
            else:
                f.setComment(value)

    _invalidate_caches()
    action = "Cleared comment" if value is None else "Updated comment"
    return _mutation(ea, f"{action} at {_hex(ea)}", ["disasm", "cfg", "pseudo"])


def _rpc_set_type(params):
    res = set_type(params["target"], params["decl"])
    ea = int(res["ea"], 16)
    return _mutation(ea, f"Set type at {_hex(ea)} to {res['type']}", ["disasm", "cfg", "pseudo", "functions", "types"])


def _rpc_upsert_type(params):
    decl = str(params["decl"]).strip()
    if not decl:
        raise ValueError("type declaration must not be empty")
    if not decl.endswith(";"):
        decl += ";"
    if CParser is None:
        raise RuntimeError("Ghidra CParser is not available")
    program = _program()
    dtm = program.getDataTypeManager()
    with pyghidra.transaction(program, "omp upsert_type"):
        parser = CParser(dtm)
        dt = parser.parse(decl)
        if dt is None:
            raise ValueError("CParser produced no data type from declaration")
        added = dtm.addDataType(dt, DataTypeConflictHandler.REPLACE_HANDLER)
        tname = str(added.getName()) if added is not None else str(dt.getName())
    _invalidate_caches()
    return _mutation(None, f"Upserted type {tname}", ["types", "disasm", "pseudo"])


def _rpc_delete_type(params):
    name = str(params["name"]).strip()
    dt, _ = _find_type_by_name(name)
    program = _program()
    dtm = program.getDataTypeManager()
    with pyghidra.transaction(program, f"omp delete_type {name}"):
        if not dtm.remove(dt, MONITOR):
            raise RuntimeError(f"failed to remove type {name}")
    _invalidate_caches()
    return _mutation(None, f"Deleted type {name}", ["types", "disasm", "pseudo"])


def _rpc_make_code(params):
    ea = resolve(params["ea"])
    program = _program()
    address = _address(ea)
    with pyghidra.transaction(program, "omp make_code"):
        listing = program.getListing()
        existing = listing.getDefinedDataContaining(address)
        if existing is not None:
            listing.clearCodeUnits(existing.getMinAddress(), existing.getMaxAddress(), False)
        cmd = DisassembleCommand(address, None, True)
        if not cmd.applyTo(program):
            raise ValueError(str(cmd.getStatusMsg()))
    _invalidate_caches()
    return _mutation(ea, f"Disassembled at {_hex(ea)}", ["disasm", "cfg", "nav_band"])


def _rpc_make_data(params):
    ea = resolve(params["ea"])
    size = int(params.get("size", 1))
    dt_map = {
        1: ByteDataType.dataType,
        2: WordDataType.dataType,
        4: DWordDataType.dataType,
        8: QWordDataType.dataType,
    }
    dt = dt_map.get(size) or Undefined.getUndefinedDataType(max(1, size))
    program = _program()
    address = _address(ea)
    with pyghidra.transaction(program, "omp make_data"):
        DataUtilities.createData(program, address, dt, -1, ClearDataMode.CLEAR_ALL_CONFLICT_DATA)
    _invalidate_caches()
    return _mutation(ea, f"Defined {size}-byte data at {_hex(ea)}", ["disasm", "nav_band"])


def _rpc_make_string(params):
    ea = resolve(params["ea"])
    program = _program()
    address = _address(ea)
    with pyghidra.transaction(program, "omp make_string"):
        DataUtilities.createData(
            program, address, StringDataType.dataType, -1, ClearDataMode.CLEAR_ALL_CONFLICT_DATA
        )
    _invalidate_caches()
    return _mutation(ea, f"Defined string at {_hex(ea)}", ["disasm", "strings", "nav_band"])


def _rpc_make_array(params):
    ea = resolve(params["ea"])
    count = max(1, int(params["count"]))
    program = _program()
    address = _address(ea)
    existing = program.getListing().getDefinedDataAt(address)
    elem_dt = existing.getDataType() if existing is not None else ByteDataType.dataType
    elem_len = max(1, int(elem_dt.getLength()))
    arr_dt = ArrayDataType(elem_dt, count, elem_len)
    with pyghidra.transaction(program, "omp make_array"):
        DataUtilities.createData(program, address, arr_dt, -1, ClearDataMode.CLEAR_ALL_CONFLICT_DATA)
    _invalidate_caches()
    return _mutation(ea, f"Defined array[{count}] at {_hex(ea)}", ["disasm", "nav_band"])


def _rpc_undefine(params):
    ea = resolve(params["ea"])
    program = _program()
    address = _address(ea)
    listing = program.getListing()
    cu = listing.getCodeUnitContaining(address)
    start_a = cu.getMinAddress() if cu is not None else address
    end_a = cu.getMaxAddress() if cu is not None else address
    with pyghidra.transaction(program, "omp undefine"):
        cleared = False
        if ClearCmd is not None and ClearOptions is not None:
            try:
                opts = ClearOptions(False)
                opts.setClearCode(True)
                cmd = ClearCmd(AddressSet(start_a, end_a), opts)
                cleared = bool(cmd.applyTo(program, MONITOR))
            except Exception:
                cleared = False
        if not cleared:
            listing.clearCodeUnits(start_a, end_a, False)
    _invalidate_caches()
    return _mutation(ea, f"Undefined at {_hex(ea)}", ["disasm", "cfg", "functions", "strings", "nav_band"])


def _rpc_make_function(params):
    target = params.get("ea") if params.get("ea") is not None else params.get("target")
    res = make_function(target)
    ea = int(res["ea"], 16)
    return _mutation(ea, f"Created function {res['name']} at {_hex(ea)}", ["disasm", "cfg", "pseudo", "functions", "nav_band"])


def _rpc_set_operand_repr(params):
    ea = resolve(params["ea"])
    op_index = int(params["op_index"])
    repr_kind = str(params["repr"]).lower()
    program = _program()
    address = _address(ea)
    ins = program.getListing().getInstructionAt(address)
    if ins is None:
        raise LookupError(f"no instruction at {_hex(ea)}")

    scalar = None
    for obj in ins.getOpObjects(op_index):
        if isinstance(obj, Scalar):
            scalar = obj
            break
    if scalar is None:
        raise ValueError(f"operand {op_index} at {_hex(ea)} has no scalar immediate")

    uval = int(scalar.getUnsignedValue())
    sval = int(scalar.getSignedValue())
    bit_len = max(8, int(scalar.bitLength()))
    mask = (1 << bit_len) - 1

    with pyghidra.transaction(program, "omp set_operand_repr"):
        eq_table = program.getEquateTable()
        for eq in list(eq_table.getEquates(address, op_index)):
            eq.removeReference(address, op_index)

        if repr_kind == "offset":
            target_addr = _address(uval)
            program.getReferenceManager().addMemoryReference(
                address, target_addr, RefType.DATA, SourceType.USER_DEFINED, op_index
            )
        elif repr_kind != "hex":
            if repr_kind == "decimal":
                label = str(sval)
            elif repr_kind == "binary":
                label = bin(uval)
            elif repr_kind == "char":
                ch = chr(uval) if 32 <= uval < 127 else f"\\x{uval:02x}"
                label = f"'{ch}'"
            elif repr_kind == "negate":
                label = f"-0x{(-sval) & mask:x}"
            elif repr_kind == "invert":
                label = f"~0x{(~uval) & mask:x}"
            else:
                raise ValueError(f"unsupported operand repr: {repr_kind}")
            eq = eq_table.getEquate(label)
            if eq is None:
                eq = eq_table.createEquate(label, jpype.JLong(sval))
            eq.addReference(address, op_index)

    _invalidate_caches()
    return _mutation(ea, f"Set operand {op_index} to {repr_kind} at {_hex(ea)}", ["disasm", "cfg"])


def _rpc_patch_bytes(params):
    ea = resolve(params["ea"])
    raw = params.get("bytes")
    if not isinstance(raw, list) or not raw:
        raise ValueError("patch_bytes requires non-empty byte array")
    new_bytes = [int(b) & 0xFF for b in raw]
    program = _program()
    address = _address(ea)
    mem = program.getMemory()
    listing = program.getListing()

    orig_bytes = _read_bytes_safe(address, len(new_bytes))
    was_code = listing.getInstructionContaining(address) is not None
    signed = jpype.JArray(jpype.JByte)([b - 256 if b >= 128 else b for b in new_bytes])

    with pyghidra.transaction(program, "omp patch_bytes"):
        end_addr = _address(ea + len(new_bytes) - 1)
        listing.clearCodeUnits(address, end_addr, False)
        mem.setBytes(address, signed)
        if was_code:
            DisassembleCommand(address, None, True).applyTo(program)

    for i, nb in enumerate(new_bytes):
        byte_ea = ea + i
        orig = _PATCHED_BYTES[byte_ea][0] if byte_ea in _PATCHED_BYTES else (
            orig_bytes[i] if i < len(orig_bytes) else 0
        )
        if orig == nb:
            _PATCHED_BYTES.pop(byte_ea, None)
        else:
            _PATCHED_BYTES[byte_ea] = (orig, nb)

    _invalidate_caches()
    return _mutation(ea, f"Patched {len(new_bytes)} byte(s) at {_hex(ea)}", ["disasm", "cfg", "pseudo", "bytes"])


def _rpc_undo(params):
    program = _program()
    if not program.canUndo():
        raise RuntimeError("nothing to undo")
    name = str(program.getUndoName() or "last change")
    program.undo()
    _invalidate_caches()
    return _mutation(None, f"Undid: {name}", ["all"])


def _rpc_redo(params):
    program = _program()
    if not program.canRedo():
        raise RuntimeError("nothing to redo")
    name = str(program.getRedoName() or "last change")
    program.redo()
    _invalidate_caches()
    return _mutation(None, f"Redid: {name}", ["all"])


def _rpc_view(params):
    _program()
    kind = params.get("kind") or "overview"
    if kind in _PLAIN_VIEWS:
        return {"text": _PLAIN_VIEWS[kind]()}
    if kind in _TARGET_VIEWS:
        target = params.get("target")
        if target is None or (isinstance(target, str) and not target.strip()):
            raise ValueError(f"view {kind} needs a target")
        return {"text": _TARGET_VIEWS[kind](target)}
    raise ValueError(f"unknown view: {kind}")


def _rpc_exec(params):
    program = _program()
    code = params.get("code") or ""
    buf = io.StringIO()
    value = None
    error = None
    tid = None
    try:
        tid = program.startTransaction("omp exec")
        tree = ast.parse(code, _EXEC_FILE, "exec")
        last = None
        if tree.body and isinstance(tree.body[-1], ast.Expr):
            last = ast.Expression(tree.body.pop().value)
        with redirect_stdout(buf), redirect_stderr(buf):
            if tree.body:
                exec(compile(tree, _EXEC_FILE, "exec"), NS)
            if last is not None:
                result = eval(compile(last, _EXEC_FILE, "eval"), NS)
                if result is not None:
                    value = repr(result)
    except KeyboardInterrupt:
        error = "KeyboardInterrupt: interrupted (timeout or cancel)"
    except BaseException:
        error = traceback.format_exc()
    finally:
        if tid is not None:
            program.endTransaction(tid, error is None)
    if error is None:
        _invalidate_caches()
    return {
        "output": buf.getvalue(),
        "value": value,
        "error": error,
        "invalidated": ["all"] if error is None else [],
    }


def _rpc_save(params):
    _program().save("omp", MONITOR)
    return {"path": _DATABASE_PATH or "", "idb": _DATABASE_PATH}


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
    "view": _rpc_view,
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
        # Defer SIGINT while writing so a late interrupt cannot truncate a frame.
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


_WINDOWS = sys.platform == "win32"
_INTERRUPT_ABSORB_S = 0.5
# How long the worker keeps its program open with no client connected before it saves and exits.
_ORPHAN_S = 600.0
_requests = queue.Queue()
_running_lock = threading.Lock()
_running_id = None
_interrupt_pending = False
_conn_lock = threading.Lock()
_conn = None
_disconnected_at = time.monotonic()


def _accept_connections():
    """Serve one client connection at a time; a new connection replaces the previous one."""
    while True:
        try:
            conn, _ = _listener.accept()
        except OSError:
            traceback.print_exc()
            return
        threading.Thread(target=_read_requests, args=(conn,), name="omp-ghidra-conn", daemon=True).start()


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
                        try:
                            if MONITOR is not None:
                                MONITOR.cancel()
                        except Exception:
                            traceback.print_exc()
                        finally:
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
    """Run a request and absorb any scheduled interrupt before writing its response."""
    global _running_id, _interrupt_pending
    ok, value, started, finished, delivered = False, None, False, False, False
    while True:
        try:
            if not started:
                started = True
                _clear_monitor()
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
            deadline = time.monotonic() + _INTERRUPT_ABSORB_S if pending else 0
            while time.monotonic() < deadline:
                pass
            return ok, value
        except KeyboardInterrupt as e:
            delivered = True
            if not ok:
                value = e


def _close(save):
    global PROJECT, PROGRAM, CONSUMER, FLAT, DECOMP
    try:
        try:
            if PROGRAM is not None and save and PROGRAM.isChanged():
                PROGRAM.save("omp", MONITOR)
        finally:
            try:
                if PROGRAM is not None:
                    PROGRAM.release(CONSUMER)
            finally:
                try:
                    if DECOMP is not None:
                        DECOMP.dispose()
                finally:
                    if PROJECT is not None:
                        PROJECT.close()
    finally:
        PROJECT = PROGRAM = CONSUMER = FLAT = DECOMP = None
        NS.clear()
        _PATCHED_BYTES.clear()
        _invalidate_caches()


def _close_and_exit(save):
    code = 0
    try:
        _clear_monitor()
        _close(save)
    except Exception:
        traceback.print_exc()
        code = 1
    sys.exit(code)


def _handle(line):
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
                _clear_monitor()
                _close(save)
            except Exception as e:
                _send({"id": req_id, "ok": False, "error": _error(e)})
                traceback.print_exc()
                sys.exit(1)
            _send({"id": req_id, "ok": True, "result": {"closed": True, "saved": save}, "dirty": False})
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
        _send({"id": req_id, "ok": True, "result": result,
               "dirty": bool(PROGRAM.isChanged()) if PROGRAM is not None else False})
    else:
        _send({"id": req_id, "ok": False, "error": _error(result)})


def main():
    # Ghidra uses monitor cancellation plus a frame-triggered Python interrupt on
    # every platform: POSIX signals alone cannot cancel JVM analysis/decompilation.
    threading.Thread(target=_accept_connections, name="omp-ghidra-accept", daemon=True).start()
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
