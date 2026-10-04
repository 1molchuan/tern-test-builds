// Tern against Ghostty as the apps you run: each in a window on this Mac's main display, on the
// same grid with the same font, timed by the CPU (user + system) and GPU time its processes
// spend. Ghostty is one process; Tern is its window and its session daemon, which both parse
// what the pane prints. Run it on an otherwise idle machine and leave the windows be.
//
//   just tern-window-bench stream [--corpus a,b] [--size MiB] [--runs N] [--warmup N]
//                                 [--scrollback N] [--window WxH] [--bin PATH] [--ghostty APP]
//                                 [--save NAME]
//   just tern-window-bench omp [--runs N] [--scrollback N] [--window WxH] [--bin PATH]
//                              [--ghostty APP] [--save NAME]
//
// The setup is Tern's baked profile (crates/tern/src/profile.rs), opaque: Tern's window at
// --window points (default 1440x900, its default size) sets the grid, and Ghostty opens on that
// grid at the same place, both with SF Mono 13, 10 pt padding, +calt +liga, a blinking block
// cursor, --scrollback rows (default 200000, Tern's; Ghostty's byte limit lifted), and programs
// kept from the clipboard and from desktop notifications. Tern (--bin, default
// target/release/tern) gets a private daemon and otherwise default settings, Ghostty (--ghostty,
// default /Applications/Ghostty.app) none of the user's config. In each, window-bench.sh
// carries out the harness's commands from inside the terminal.
//
// stream: every corpus of tools/tern/corpora.ts (--corpus, default all; --size MiB, default 32)
// is `cat` into each app, --warmup times unmeasured, then --runs times (defaults 1 and 3), each
// app in a fresh window per corpus, the screen and scrollback cleared and the app idle before
// each run. `osc` is Ghostty's OSC corpus without what reaches past the window (notifications,
// clipboard, controls that cut a string short and ring the bell). A run lasts until the app's
// CPU goes quiet (150 ms under a quarter core) after `cat` returns, since Tern's window can
// still be drawing what its daemon has taken: MB/s comes from that. The CPU and GPU time run
// on until the app settles (two seconds in a row, each under a fifth of a core and alike), so
// work it defers counts (Ghostty compresses its scrollback once output has been quiet for
// 250 ms; the CPU column shows the deferred share in brackets), but not what it spends idling
// on the screen the stream left, which `idle after` shows in % of a core.
//
// omp: one turn of omp (the `omp` on PATH) against tools/tern/omp-rig.ts's fake model over this
// repository: thinking, text and grep, read and bash calls, then a long Markdown answer, all
// cut from crates/tern/SURFACE_PROTOCOL.md. omp's ANSI renderer runs in Ghostty (`ghostty`) and
// in Tern (`tern-tui`, PI_TUI_NATIVE=0); the Tern Surface Protocol in Tern (`tern-tsp`). Each
// run opens a fresh window and starts omp with the prompt on its command line under script(1),
// which records every byte omp writes and reads, timed; the apps take turns, --runs times
// (default 3). `startup` runs from launching omp to its first model request, `turn` from there
// to 3 s after the last reply streamed. Prints the median CPU of the terminal and of omp (its
// own process; tools run in others), the terminal's GPU and the bytes each way.
//
// Every sample goes to target/window-bench/<scenario>.json (and <scenario>-NAME.json with
// --save NAME).
import { closeSync, constants, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync, writeSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { $ } from 'bun';
import { dlopen, FFIType, ptr } from 'bun:ffi';
import { buildGhosttyTools, CORPORA, corpusPath, GEN, generate, quote, ROOT, sha256 } from './corpora';
import { Model, ompHome, paneEnv, type Reply, TERN_DIR, trim } from './omp-rig';

const OUT = join(ROOT, 'target', 'window-bench');
const DRIVER = join(import.meta.dir, 'window-bench.sh');

/** CPU polling period while timing (ms). */
const POLL_MS = 10;
/** A stream is drawn once the app's CPU stays under DRAWN_SHARE of a core for DRAWN_MS. */
const DRAWN_MS = 150;
const DRAWN_SHARE = 0.25;
/**
 * An app has settled once two STEADY_MS stretches in a row each kept it under STEADY_CEILING of
 * a core, within STEADY_MARGIN of a core (or a quarter of the rate) of each other: work it
 * deferred is done, and what it spends now is idling (a cursor blink, an animation), however
 * much that is.
 */
const STEADY_MS = 1000;
const STEADY_CEILING = 0.2;
const STEADY_MARGIN = 0.02;
/** How long omp runs on after its last reply streamed. */
const TAIL_MS = 3000;

// ---------------------------------------------------------------------------------------------
// Options

const [scenario = '', ...args] = process.argv.slice(2);
/** Each scenario's options, all taking a value. */
const COMMON = ['--runs', '--scrollback', '--window', '--bin', '--ghostty', '--save'];
const FLAGS: Record<string, string[]> = {
   stream: [...COMMON, '--corpus', '--size', '--warmup'],
   omp: COMMON,
};
const flags = FLAGS[scenario];
if (!flags) throw new Error('window-bench takes stream or omp (see the header)');
const options = new Map<string, string>();
for (let i = 0; i < args.length; i++) {
   const flag = args[i] ?? '';
   if (!flags.includes(flag)) throw new Error(`${scenario}: unknown option ${flag}`);
   const value = args[++i];
   if (!value || value.startsWith('--')) throw new Error(`${flag}: missing value`);
   if (options.has(flag)) throw new Error(`${flag}: specified more than once`);
   options.set(flag, value);
}
const option = (flag: string, fallback: string) => options.get(flag) ?? fallback;
function integer(flag: string, fallback: string, min: number) {
   const value = Number(option(flag, fallback));
   if (!Number.isSafeInteger(value) || value < min) throw new Error(`${flag}: expected an integer of at least ${min}`);
   return value;
}
const scrollback = integer('--scrollback', '200000', 0);
const [, width = '', height = ''] = /^(\d+)x(\d+)$/.exec(option('--window', '1440x900')) ?? [];
if (!width || !height) throw new Error('--window: expected WxH in points, e.g. 1440x900');
const bin = resolve(option('--bin', join(ROOT, 'target', 'release', 'tern')));
const ghosttyApp = resolve(option('--ghostty', '/Applications/Ghostty.app'));
const save = option('--save', '');
if (save && !/^[\w-]+$/.test(save)) throw new Error('--save: expected letters, numbers, _ or -');
if (!existsSync(bin)) throw new Error(`no ${bin}: build it (cargo build --release -p stencil-tern) or pass --bin`);
if (!existsSync(ghosttyApp)) throw new Error(`no ${ghosttyApp}: pass --ghostty`);

// ---------------------------------------------------------------------------------------------
// What processes spend

const libc = dlopen('/usr/lib/libSystem.B.dylib', {
   proc_pid_rusage: { args: [FFIType.i32, FFIType.i32, FFIType.ptr], returns: FFIType.i32 },
   mach_timebase_info: { args: [FFIType.ptr], returns: FFIType.i32 },
});
const RUSAGE_INFO_V6 = 6;
/** `struct rusage_info_v6` (464 bytes) as words; user and system time are words 2 and 3. */
const rusage = new BigUint64Array(64);
const timebase = new Uint32Array(2);
libc.symbols.mach_timebase_info(ptr(timebase));
const [numer = 1, denom = 1] = timebase;

/** The CPU time (user + system, in mach ticks on Apple silicon) process `pid` has spent, in s. */
function cpu(pid: number) {
   if (libc.symbols.proc_pid_rusage(pid, RUSAGE_INFO_V6, ptr(rusage)) !== 0) throw new Error(`process ${pid} is gone`);
   const [, , user = 0n, system = 0n] = rusage;
   return (Number(user + system) * numer) / denom / 1e9;
}

/** GPU time per process so far (s): the `accumulatedGPUTime` of each Metal client it opened. */
async function gpu() {
   const registry = await $`ioreg -r -c IOAccelerator -l -w0 -d 2`.quiet().text();
   const times = new Map<number, number>();
   for (const client of registry.split('+-o ')) {
      const pid = Number(/"IOUserClientCreator" = "pid (\d+),/.exec(client)?.[1]);
      if (!pid) continue;
      let ns = 0;
      for (const [, time] of client.matchAll(/"accumulatedGPUTime"=(\d+)/g)) ns += Number(time);
      times.set(pid, (times.get(pid) ?? 0) + ns / 1e9);
   }
   return times;
}

/** Processes by role: Ghostty's `ghostty`; Tern's `window` and `daemon`; `omp`. */
type Pids = Record<string, number>;
/** CPU and GPU seconds per role, at `at` (`performance.now()`). */
interface Sample {
   at: number;
   cpu: Record<string, number>;
   gpu: Record<string, number>;
}

async function sample(pids: Pids): Promise<Sample> {
   const at = performance.now();
   const cpus = Object.fromEntries(Object.entries(pids).map(([role, pid]) => [role, cpu(pid)]));
   const times = await gpu();
   return { at, cpu: cpus, gpu: Object.fromEntries(Object.entries(pids).map(([role, pid]) => [role, times.get(pid) ?? 0])) };
}

/** `after` less `before`, per role, and the total over `roles`. */
function spent(before: Record<string, number>, after: Record<string, number>, roles: string[]) {
   const each = Object.fromEntries(roles.map(role => [role, (after[role] ?? 0) - (before[role] ?? 0)]));
   return { total: roles.reduce((sum, role) => sum + (each[role] ?? 0), 0), each };
}

/** One poll of a trace: when (`performance.now()`), CPU seconds per role and their sum. */
interface Point {
   at: number;
   cpu: Record<string, number>;
   total: number;
}

/** The CPU seconds of `pids` from now on, polled every POLL_MS. */
class Trace {
   readonly points: Point[] = [];
   readonly #pids: Pids;

   constructor(pids: Pids) {
      this.#pids = pids;
      this.#read();
   }

   async poll() {
      await Bun.sleep(POLL_MS);
      this.#read();
   }

   /** The first point. */
   get start() {
      return this.points[0] ?? this.#read();
   }

   /** The last point at or before `at`. */
   at(at: number) {
      return this.points.findLast(point => point.at <= at) ?? this.start;
   }

   /**
    * Where the CPU went quiet for `ms` (no poll interval over `share` of a core) once `from` has
    * passed: the end of the last busy interval before that quiet, which may precede `from`.
    * Undefined until the trace shows such a stretch.
    */
   drawn(from: number, ms: number, share: number) {
      let busy = this.start.at;
      for (let i = 1; i < this.points.length; i++) {
         const { at: t0, total: c0 } = this.points[i - 1] ?? this.start;
         const { at: t1, total: c1 } = this.points[i] ?? this.start;
         if (c1 - c0 > (share * (t1 - t0)) / 1000) busy = t1;
         else if (t1 >= from && t1 - busy >= ms) return busy;
      }
      return undefined;
   }

   /**
    * The point where the app settled after `from` (see STEADY_MS): the start of the trace's last
    * two steady stretches. Undefined until the trace ends in two.
    */
   settled(from: number) {
      const end = this.points.at(-1) ?? this.start;
      const mid = this.at(end.at - STEADY_MS);
      const begin = this.at(mid.at - STEADY_MS);
      if (begin.at < from || begin === mid || mid === end) return undefined;
      const [first, second] = [rate(begin, mid).total, rate(mid, end).total];
      const margin = Math.max(STEADY_MARGIN, Math.max(first, second) / 4);
      const steady = first < STEADY_CEILING && second < STEADY_CEILING && Math.abs(first - second) <= margin;
      return steady ? begin : undefined;
   }

   #read() {
      const cpus: Record<string, number> = {};
      let total = 0;
      for (const role in this.#pids) {
         const seconds = cpu(this.#pids[role] ?? 0);
         cpus[role] = seconds;
         total += seconds;
      }
      const point = { at: performance.now(), cpu: cpus, total };
      this.points.push(point);
      return point;
   }
}

/** Cores busy between points `a` and `b`, per role and in all. */
function rate(a: Point, b: Point) {
   const seconds = (b.at - a.at) / 1000;
   const roles: Record<string, number> = {};
   for (const role in b.cpu) roles[role] = ((b.cpu[role] ?? 0) - (a.cpu[role] ?? 0)) / seconds;
   return { roles, total: (b.total - a.total) / seconds };
}

/** Polls `pids` until they settle (see STEADY_MS); throws after `ms`. */
async function settle(pids: Pids, ms = 60_000) {
   const trace = new Trace(pids);
   for (const end = performance.now() + ms; performance.now() < end; ) {
      await trace.poll();
      if (trace.settled(trace.start.at)) return;
   }
   throw new Error(`${Object.keys(pids).join('+')} never settled`);
}

// ---------------------------------------------------------------------------------------------
// The terminals

type App = 'ghostty' | 'tern';

/** A window's frame on screen (points, from the main display's top left). */
interface Frame {
   x: number;
   y: number;
   width: number;
   height: number;
}

/** The main display (points) and the inset of its visible area (menu bar, Dock). */
interface Display {
   width: number;
   height: number;
   scale: number;
   left: number;
   top: number;
}

/** Where a terminal's window is and the grid it holds. */
interface Placement {
   /** The pane's grid, `rows cols`. */
   grid: string;
   frame: Frame;
   display: Display;
}

/** A terminal app in a window on this display, running window-bench.sh. */
interface Terminal extends Placement {
   app: App;
   /** Its processes by role. */
   pids: Pids;
   /** Has window-bench.sh carry out `verb arg`; its answer. */
   send(verb: string, arg?: string, ms?: number): Promise<string>;
   /** Ends the script and the app. */
   close(): Promise<void>;
   /** Kills the app's processes at once. */
   kill(): void;
}

/** Terminals open now and every scratch directory made, for Ctrl+C and the final sweep. */
const open = new Set<Terminal>();
const scratches = new Set<string>();
process.on('SIGINT', () => {
   for (const term of open) term.kill();
   sweep();
   process.exit(130);
});

/** A fresh scratch directory; short, since it holds Unix sockets. */
function scratch() {
   const dir = mkdtempSync('/tmp/window-bench-');
   scratches.add(dir);
   return dir;
}

/** Removes every scratch directory. */
function sweep() {
   for (const dir of scratches) rmSync(dir, { recursive: true, force: true });
}

/** Sends `sig` to `pid`, if it still runs. */
function kill(pid: number, sig: NodeJS.Signals) {
   try {
      process.kill(pid, sig);
   } catch {
      // Gone already.
   }
}

/** Polls `probe` every `every` ms until it gives a value; throws `failure` after `ms`. */
async function until<T>(probe: () => T | undefined | Promise<T | undefined>, ms: number, failure: string, every = 5) {
   for (const end = performance.now() + ms; performance.now() < end; await Bun.sleep(every)) {
      const value = await probe();
      if (value !== undefined) return value;
   }
   throw new Error(failure);
}

/** The newest process whose command line matches `pattern`. */
function pgrep(pattern: string) {
   const pid = Number(Bun.spawnSync(['pgrep', '-n', '-f', '--', pattern]).stdout.toString().trim());
   return pid > 0 ? pid : undefined;
}

/** window-bench.sh's command line, taking commands through the FIFO `dir`/cmd. */
class Driver {
   readonly #dir: string;
   #sent = 0;

   constructor(dir: string) {
      this.#dir = dir;
      mkdirSync(dir, { recursive: true });
      Bun.spawnSync(['mkfifo', join(dir, 'cmd')]);
   }

   get command() {
      return ['/bin/bash', DRIVER, this.#dir];
   }

   /** Answer `n`, once the script gives it. */
   answer(n: number, ms = 30_000) {
      const file = join(this.#dir, String(n));
      return until(() => (existsSync(file) ? readFileSync(file, 'utf8').trim() : undefined), ms, `window-bench.sh never answered ${n}`);
   }

   async send(verb: string, arg = '', ms = 30_000) {
      const n = ++this.#sent;
      // Non-blocking: a script that isn't reading (between commands, or dead) fails the open
      // instead of hanging the harness.
      await until(
         () => {
            try {
               const fd = openSync(join(this.#dir, 'cmd'), constants.O_WRONLY | constants.O_NONBLOCK);
               writeSync(fd, `${n} ${verb} ${arg}\n`);
               closeSync(fd);
               return true;
            } catch (error) {
               if (error instanceof Error && 'code' in error && error.code === 'ENXIO') return undefined;
               throw error;
            }
         },
         ms,
         `window-bench.sh stopped reading commands (${verb})`,
      );
      return this.answer(n, ms);
   }
}

/** The on-screen frame of `pid`'s window, checked to lie on the main display, and that display. */
function frameOf(pid: number) {
   const jxa = `ObjC.import('CoreGraphics'); ObjC.import('AppKit');
      const windows = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, $.kCGNullWindowID)));
      const main = $.NSScreen.screens.objectAtIndex(0);
      const [f, v] = [main.frame, main.visibleFrame];
      JSON.stringify({
         windows: windows.filter(w => w.kCGWindowOwnerPID === ${pid} && w.kCGWindowLayer === 0).map(w => w.kCGWindowBounds),
         display: { width: f.size.width, height: f.size.height, scale: main.backingScaleFactor, left: v.origin.x - f.origin.x, top: f.origin.y + f.size.height - v.origin.y - v.size.height },
      });`;
   const run = Bun.spawnSync(['osascript', '-l', 'JavaScript', '-e', jxa]);
   const { windows, display }: { windows: { X: number; Y: number; Width: number; Height: number }[]; display: Display } = JSON.parse(run.stdout.toString());
   const [bounds] = windows;
   if (!bounds) throw new Error(`process ${pid} shows no window`);
   const frame = { x: bounds.X, y: bounds.Y, width: bounds.Width, height: bounds.Height };
   if (frame.x < 0 || frame.y < 0 || frame.x + frame.width > display.width || frame.y + frame.height > display.height) {
      throw new Error(`process ${pid}'s window at ${JSON.stringify(frame)} isn't wholly on the main display (${display.width}x${display.height})`);
   }
   return { frame, display };
}

/** Tern's settings.json: defaults, opaque, with --scrollback rows, and nothing outside the window. */
const TERN_SETTINGS = {
   opacity: 100,
   blur: 0,
   scrollback_lines: scrollback,
   clipboard_write: 'deny',
   notifications: false,
   auto_update: false,
   ask_to_move: false,
   reconnect_hosts: false,
};

/** The pane's grid once it has held still for a moment (and is `want`, if given). */
function gridOf(driver: Driver, app: App, want?: string) {
   let last = '';
   return until(
      async () => {
         const now = await driver.send('size');
         const held = now === last && (want === undefined || now === want);
         last = now;
         return held ? now : undefined;
      },
      10_000,
      `${app}'s grid never settled${want ? ` on ${want}` : ''}`,
      100,
   );
}

/** Tern at --window, on a private daemon, its pane running window-bench.sh in `dir`. */
async function openTern(dir: string): Promise<Terminal> {
   const driver = new Driver(join(dir, 'driver'));
   // The pane runs the script itself, as its shell: nothing is typed into a shell that keys
   // pressed elsewhere while the window takes focus could garble.
   const shell = join(dir, 'shell');
   writeFileSync(shell, `#!/bin/sh\nexec ${driver.command.map(quote).join(' ')}\n`, { mode: 0o755 });
   const config = join(dir, 'tern');
   mkdirSync(config, { recursive: true });
   writeFileSync(join(config, 'settings.json'), JSON.stringify({ ...TERN_SETTINGS, shell }));
   const control = join(dir, 'control.sock');
   const daemon = join(dir, 'daemon.sock');
   const log = join(dir, 'tern.log');
   // STENCIL_PERF would print frame reports.
   const { STENCIL_PERF: _printed, ...inherited } = process.env;
   const env = { ...inherited, TERN_DAEMON_SOCKET: daemon, TERN_CONFIG_DIR: config };
   const window = Bun.spawn([bin, '--control', control], { cwd: dir, env, stdout: 'ignore', stderr: Bun.file(log) });
   const ctl = (...command: string[]) => {
      const run = Bun.spawnSync([bin, 'ctl', '--control', control, ...command], { env });
      const reply = run.stdout.toString();
      if (run.exitCode !== 0 || reply.includes('"ok":false')) throw new Error(`tern ctl ${command.join(' ')}: ${reply.trim()} ${run.stderr.toString().trim()}`);
   };
   let closed = false;
   const term: Terminal = {
      app: 'tern',
      pids: { window: window.pid },
      grid: '',
      frame: { x: 0, y: 0, width: 0, height: 0 },
      display: { width: 0, height: 0, scale: 0, left: 0, top: 0 },
      send: (verb, arg, ms) => driver.send(verb, arg, ms),
      async close() {
         if (closed) return;
         closed = true;
         open.delete(term);
         await Promise.race([driver.send('exit', '', 3000).catch(() => undefined), Bun.sleep(3000)]);
         try {
            ctl('quit');
         } catch {
            window.kill();
         }
         await Promise.race([window.exited, Bun.sleep(10_000)]);
         term.kill();
      },
      kill() {
         open.delete(term);
         window.kill('SIGKILL');
         // Killed outright, the daemon writes no state file into the scratch directory.
         Bun.spawnSync(['pkill', '-KILL', '-f', '--', `daemon --socket ${daemon}`]);
      },
   };
   open.add(term);
   try {
      await until(() => existsSync(control) || undefined, 30_000, 'Tern never opened its control socket', 20);
      ctl('size', width, height);
      await driver.answer(0);
      term.grid = await gridOf(driver, 'tern');
      term.pids.daemon = await until(() => pgrep(`daemon --socket ${daemon}`), 10_000, 'no Tern daemon');
      Object.assign(term, frameOf(window.pid));
      return term;
   } catch (error) {
      const tail = existsSync(log) ? readFileSync(log, 'utf8').trimEnd().split('\n').slice(-8).join('\n') : '';
      await term.close();
      throw new Error(`${error instanceof Error ? error.message : String(error)}\ntern.log:\n${tail}`);
   }
}

/** Ghostty on Tern's grid with its window where Tern's was, running window-bench.sh in `dir`. */
async function openGhostty(dir: string, tern: Placement): Promise<Terminal> {
   const driver = new Driver(join(dir, 'driver'));
   const [rows, cols] = tern.grid.split(' ');
   const config = [
      '--config-default-files=false',
      '--window-save-state=never',
      '--confirm-close-surface=false',
      '--quit-after-last-window-closed=true',
      '--auto-update=off',
      '--resize-overlay=never',
      '--font-family=SF Mono',
      '--font-size=13',
      '--font-feature=+calt',
      '--font-feature=+liga',
      '--window-padding-x=10',
      '--window-padding-y=10',
      '--cursor-style=block',
      '--cursor-style-blink=true',
      '--bold-color=bright',
      `--window-width=${cols}`,
      `--window-height=${rows}`,
      // From the top left of the main display's visible area.
      `--window-position-x=${tern.frame.x - tern.display.left}`,
      `--window-position-y=${tern.frame.y - tern.display.top}`,
      `--scrollback-limit-lines=${scrollback}`,
      '--scrollback-limit-bytes=unlimited',
      '--clipboard-read=deny',
      '--clipboard-write=deny',
      '--desktop-notifications=false',
      // A tty that looks like a password prompt would take the system's secure input and draw
      // an animated lock, which Tern has no counterpart of.
      '--macos-auto-secure-input=false',
      // Names this instance's process; harmless otherwise.
      `--working-directory=${dir}`,
      '-e',
      ...driver.command,
   ];
   const opened = Bun.spawnSync(['open', '-n', '-a', ghosttyApp, '--args', ...config]);
   if (opened.exitCode !== 0) throw new Error(`open ${ghosttyApp}: ${opened.stderr.toString().trim()}`);
   const pid = await until(() => pgrep(`--working-directory=${dir}`), 15_000, 'Ghostty never started', 25);
   let closed = false;
   const term: Terminal = {
      app: 'ghostty',
      pids: { ghostty: pid },
      grid: '',
      frame: { x: 0, y: 0, width: 0, height: 0 },
      display: tern.display,
      send: (verb, arg, ms) => driver.send(verb, arg, ms),
      async close() {
         if (closed) return;
         closed = true;
         open.delete(term);
         await Promise.race([driver.send('exit', '', 3000).catch(() => undefined), Bun.sleep(3000)]);
         const gone = () => {
            try {
               process.kill(pid, 0);
               return undefined;
            } catch {
               return true;
            }
         };
         await until(gone, 10_000, '', 50).catch(() => term.kill());
      },
      kill() {
         open.delete(term);
         kill(pid, 'SIGKILL');
      },
   };
   open.add(term);
   try {
      await driver.answer(0);
      // Ghostty sizes its window once the command runs.
      term.grid = await gridOf(driver, 'ghostty', tern.grid);
      Object.assign(term, frameOf(pid));
      return term;
   } catch (error) {
      await term.close();
      throw error;
   }
}

const APPS: App[] = ['ghostty', 'tern'];

/** Tern's window at --window, which Ghostty then copies: its grid, frame and display. */
async function calibrate(): Promise<Placement> {
   const dir = scratch();
   try {
      const { grid, frame, display } = await openTern(dir);
      return { grid, frame, display };
   } finally {
      for (const term of open) await term.close();
      rmSync(dir, { recursive: true, force: true });
   }
}

/** `app` in a fresh window in `dir`, on the calibrated grid. */
async function launch(app: App, dir: string, placement: Placement) {
   const term = app === 'tern' ? await openTern(dir) : await openGhostty(dir, placement);
   if (term.grid !== placement.grid) {
      await term.close();
      throw new Error(`${app} came up on the grid ${term.grid}, not ${placement.grid}`);
   }
   return term;
}

/** This machine, its main display and the apps compared, for the results. */
async function setup(placement: Placement) {
   const text = (...command: string[]) => Bun.spawnSync(command).stdout.toString().trim();
   return {
      date: new Date().toISOString(),
      machine: `${text('sysctl', '-n', 'hw.model')}, ${text('sysctl', '-n', 'machdep.cpu.brand_string')}, macOS ${text('sw_vers', '-productVersion')}`,
      display: placement.display,
      window: { width: Number(width), height: Number(height) },
      grid: placement.grid,
      scrollback,
      tern: { bin, sha256: await sha256(bin), settings: TERN_SETTINGS },
      ghostty: { app: ghosttyApp, version: text(join(ghosttyApp, 'Contents', 'MacOS', 'ghostty'), '+version').split('\n')[0] },
   };
}

function median(values: number[]) {
   const sorted = values.toSorted((a, b) => a - b);
   const mid = Math.floor(sorted.length / 2);
   return sorted.length % 2 === 1 ? (sorted[mid] ?? NaN) : ((sorted[mid - 1] ?? NaN) + (sorted[mid] ?? NaN)) / 2;
}

/** Writes `result` to target/window-bench/<name>.json, and to <name>-<--save>.json. */
function write(name: string, result: unknown) {
   mkdirSync(OUT, { recursive: true });
   const json = `${JSON.stringify(result, null, 2)}\n`;
   writeFileSync(join(OUT, `${name}.json`), json);
   if (save) writeFileSync(join(OUT, `${name}-${save}.json`), json);
   console.error(`every sample: ${join(OUT, `${name}.json`)}`);
}

// ---------------------------------------------------------------------------------------------
// stream

/** OSC numbers whose effects stay in the window: titles, cwd, hyperlinks, pointer shapes, shell marks. */
const WINDOW_OSC: Record<string, true> = { 0: true, 1: true, 2: true, 7: true, 8: true, 22: true, 133: true };

/** Corpus `name` at `mib` MiB, generated when missing. */
async function corpus(name: string, mib: number) {
   const path = corpusPath(name, mib);
   if (existsSync(path)) return path;
   if (!existsSync(GEN)) await buildGhosttyTools();
   await generate(name, path, mib);
   return path;
}

/**
 * The `osc` corpus as a window can take it: OSCs that reach past the window (notifications,
 * clipboard, palette queries…) dropped, and the bytes of the rest outside printable ASCII made
 * `?`, so no control cuts a string short and lets its BEL ring.
 */
async function quietOsc(mib: number) {
   const path = corpusPath('osc-quiet', mib);
   if (existsSync(path)) return path;
   const input = new Uint8Array(await Bun.file(await corpus('osc', mib)).arrayBuffer());
   const output = new Uint8Array(input.length);
   const latin1 = new TextDecoder('latin1');
   let length = 0;
   // The generator writes `ESC ] payload BEL` back to back, payloads free of ESC and BEL.
   for (let at = 0; at < input.length; ) {
      if (input[at] !== 0x1b || input[at + 1] !== 0x5d) throw new Error(`osc corpus: no OSC at byte ${at}`);
      const end = input.indexOf(0x07, at + 2);
      if (end < 0) break;
      const payload = input.subarray(at + 2, end);
      at = end + 1;
      const number = /^(\d+)(?:;|$)/.exec(latin1.decode(payload.subarray(0, 8)))?.[1];
      if (number !== undefined && !WINDOW_OSC[number]) continue;
      output[length++] = 0x1b;
      output[length++] = 0x5d;
      for (const byte of payload) output[length++] = byte >= 0x20 && byte < 0x7f ? byte : 0x3f;
      output[length++] = 0x07;
   }
   await Bun.write(path, output.subarray(0, length));
   return path;
}

/** One stream into one app, per role. */
interface StreamRun {
   /** Until the app had drawn the stream, and until `cat` returned (s). */
   seconds: number;
   cat: number;
   /** CPU seconds until drawn (`stream`), and what the app deferred past that until it settled, beyond idling. */
   cpu: { stream: Record<string, number>; deferred: Record<string, number> };
   /** GPU seconds, deferred work included, idling after the stream not. */
   gpu: Record<string, number>;
   /** Cores and GPUs busy once the app settled on the screen the stream left. */
   idle: { cpu: Record<string, number>; gpu: Record<string, number> };
}

/** The sum of `each`'s values. */
const sum = (each: Record<string, number>) => Object.values(each).reduce((total, value) => total + value, 0);

/** Streams `path` into `term` once. */
async function streamOnce(term: Terminal, path: string): Promise<StreamRun> {
   await term.send('clear');
   await settle(term.pids);
   const before = await sample(term.pids);
   const trace = new Trace(term.pids);
   let returned: number | undefined;
   let failed: unknown;
   const cat = term.send('cat', path, 600_000).then(
      () => {
         returned = performance.now();
      },
      error => {
         failed = error;
      },
   );
   let drawn: number | undefined;
   let settled: Point | undefined;
   for (const deadline = performance.now() + 600_000; !settled; ) {
      if (performance.now() > deadline) throw new Error(`${term.app} never settled after the stream`);
      await trace.poll();
      if (failed) throw failed;
      if (returned === undefined) continue;
      drawn ??= trace.drawn(returned, DRAWN_MS, DRAWN_SHARE);
      if (drawn !== undefined) settled = trace.settled(drawn);
   }
   await cat;
   if (drawn === undefined || returned === undefined) throw new Error('settled before drawn');
   const last = trace.points.at(-1) ?? settled;
   // The GPU it spends settled, over one more stretch.
   const after = await sample(term.pids);
   await Bun.sleep(STEADY_MS);
   const later = await sample(term.pids);
   const roles = Object.keys(term.pids);
   const per = (value: (role: string) => number) => Object.fromEntries(roles.map(role => [role, value(role)]));
   const gpuSeconds = (later.at - after.at) / 1000;
   const idle = { cpu: rate(settled, last).roles, gpu: per(role => ((later.gpu[role] ?? 0) - (after.gpu[role] ?? 0)) / gpuSeconds) };
   const { start } = trace;
   const done = trace.at(drawn);
   // Past `done`, idling is the screen's cost, not the stream's: only work above it counts.
   const lag = (settled.at - done.at) / 1000;
   const tail = (after.at - drawn) / 1000;
   return {
      seconds: (drawn - start.at) / 1000,
      cat: (returned - start.at) / 1000,
      cpu: {
         stream: per(role => (done.cpu[role] ?? 0) - (start.cpu[role] ?? 0)),
         deferred: per(role => Math.max(0, (settled.cpu[role] ?? 0) - (done.cpu[role] ?? 0) - (idle.cpu[role] ?? 0) * lag)),
      },
      gpu: per(role => Math.max(0, (after.gpu[role] ?? 0) - (before.gpu[role] ?? 0) - (idle.gpu[role] ?? 0) * tail)),
      idle,
   };
}

async function stream() {
   const mib = integer('--size', '32', 1);
   const runs = integer('--runs', '3', 1);
   const warmup = integer('--warmup', '1', 0);
   const names = option('--corpus', Object.keys(CORPORA).join(',')).split(',');
   for (const name of names) if (!CORPORA[name]) throw new Error(`unknown corpus ${name}; have ${Object.keys(CORPORA).join(', ')}`);
   if (new Set(names).size !== names.length) throw new Error('--corpus: duplicate corpus');
   const corpora: Record<string, { path: string; bytes: number; sha256: string }> = {};
   for (const name of names) {
      const path = name === 'osc' ? await quietOsc(mib) : await corpus(name, mib);
      corpora[name] = { path, bytes: Bun.file(path).size, sha256: await sha256(path) };
   }
   const placement = await calibrate();
   const about = await setup(placement);
   console.error(`stream: ${names.join(', ')} (${mib} MiB), ${warmup} warmup + ${runs} runs per app; grid ${placement.grid} (rows cols), ${about.machine}`);
   const samples: Record<string, Record<App, StreamRun[]>> = {};
   const frames: Record<string, Partial<Record<App, Frame>>> = {};
   for (const [i, name] of names.entries()) {
      const { path, bytes } = corpora[name] ?? { path: '', bytes: 0 };
      const runsOf: Record<App, StreamRun[]> = { ghostty: [], tern: [] };
      const framesOf: Partial<Record<App, Frame>> = {};
      samples[name] = runsOf;
      frames[name] = framesOf;
      // The apps take turns going first.
      for (const app of i % 2 === 0 ? APPS : APPS.toReversed()) {
         const dir = scratch();
         try {
            const term = await launch(app, dir, placement);
            framesOf[app] = term.frame;
            for (let run = -warmup; run < runs; run++) {
               const measured = await streamOnce(term, path);
               if (run >= 0) runsOf[app].push(measured);
               const label = run < 0 ? 'warmup' : `run ${run + 1}/${runs}`;
               const { cpu, gpu, idle } = measured;
               console.error(
                  `${name} ${app} ${label}: ${(bytes / 1e6 / measured.seconds).toFixed(1)} MB/s, CPU ${sum(cpu.stream).toFixed(3)} s + ${sum(cpu.deferred).toFixed(3)} s deferred, GPU ${(sum(gpu) * 1000).toFixed(1)} ms, idle after ${(sum(idle.cpu) * 100).toFixed(1)} % of a core`,
               );
            }
         } finally {
            for (const term of open) await term.close();
            rmSync(dir, { recursive: true, force: true });
         }
      }
   }

   const medians: Record<string, Record<App, { mbps: number; cpu: number; deferred: number; gpu: number; idle: number }>> = {};
   const header = ['corpus', 'MB', 'ghostty MB/s', 'tern MB/s', 'tern/ghostty', 'ghostty CPU s (deferred)', 'tern CPU s (deferred)'];
   console.log([...header, 'ghostty GPU ms', 'tern GPU ms', 'ghostty idle after %', 'tern idle after %'].join('\t'));
   for (const name of names) {
      const bytes = corpora[name]?.bytes ?? 0;
      const of = (app: App) => {
         const runsOf = samples[name]?.[app] ?? [];
         return {
            mbps: bytes / 1e6 / median(runsOf.map(run => run.seconds)),
            cpu: median(runsOf.map(run => sum(run.cpu.stream) + sum(run.cpu.deferred))),
            deferred: median(runsOf.map(run => sum(run.cpu.deferred))),
            gpu: median(runsOf.map(run => sum(run.gpu))),
            idle: median(runsOf.map(run => sum(run.idle.cpu))),
         };
      };
      const [ghostty, tern] = [of('ghostty'), of('tern')];
      medians[name] = { ghostty, tern };
      const cpuCell = ({ cpu, deferred }: { cpu: number; deferred: number }) => `${cpu.toFixed(3)} (${deferred.toFixed(3)})`;
      const cells = [name, (bytes / 1e6).toFixed(1), ghostty.mbps.toFixed(1), tern.mbps.toFixed(1), `${(tern.mbps / ghostty.mbps).toFixed(3)}×`, cpuCell(ghostty), cpuCell(tern)];
      console.log([...cells, (ghostty.gpu * 1000).toFixed(1), (tern.gpu * 1000).toFixed(1), (ghostty.idle * 100).toFixed(1), (tern.idle * 100).toFixed(1)].join('\t'));
   }
   write('stream', { scenario: 'stream', ...about, mib, runs, warmup, corpora, frames, medians, samples });
}

// ---------------------------------------------------------------------------------------------
// omp

/** What the turn asks; the fake model answers it. */
const PROMPT = 'Walk me through how a surface frame reaches the screen.';
/** The turn's tool calls, a reply each before the answer; they only read this repository. */
const TOOLS = [
   { name: 'grep', args: { i: 'Finding surface ids', pattern: 'SurfaceId', path: 'crates/term/src' } },
   { name: 'read', args: { i: 'Reading the surface model', path: 'crates/term/src/surface/mod.rs' } },
   { name: 'bash', args: { i: 'Listing recent commits', command: 'git log --oneline -n 40' } },
   { name: 'read', args: { i: 'Reading the frame ops', path: 'crates/term/src/surface/doc.rs' } },
   { name: 'grep', args: { i: 'Finding the wire parser', pattern: 'fn parse', path: 'crates/term/src/surface' } },
   { name: 'bash', args: { i: 'Sizing the surface code', command: 'wc -l crates/term/src/surface/*.rs' } },
];
/** Characters of thinking and of text each reply streams, and of the answer. */
const THINKING = 600;
const TEXT = 800;
const ANSWER = 5000;
/** Where omp runs and the renderer it picks there. */
const OMP: Record<string, { app: App; env: Record<string, string> }> = {
   ghostty: { app: 'ghostty', env: {} },
   'tern-tui': { app: 'tern', env: { PI_TUI_NATIVE: '0' } },
   'tern-tsp': { app: 'tern', env: {} },
};

/**
 * The turn the fake model streams: a reply per tool call, thinking and saying what
 * crates/tern/SURFACE_PROTOCOL.md says next, then an answer of the rest.
 */
function turn(): Reply[] {
   // The spec's blocks: paragraphs, lists, tables, whole code fences.
   const blocks: string[] = [];
   let block: string[] = [];
   let fenced = false;
   for (const line of readFileSync(join(TERN_DIR, 'SURFACE_PROTOCOL.md'), 'utf8').split('\n')) {
      if (line.startsWith('```')) fenced = !fenced;
      if (fenced || line.trim() !== '') block.push(line);
      else if (block.length > 0) {
         blocks.push(block.join('\n'));
         block = [];
      }
   }
   let next = 0;
   /** The next whole blocks, up to about `max` characters. */
   const take = (max: number) => {
      const out: string[] = [];
      for (let size = 0; size < max && next < blocks.length; next++) {
         const text = blocks[next] ?? '';
         out.push(text);
         size += text.length;
      }
      return out.join('\n\n');
   };
   const replies: Reply[] = TOOLS.map(tool => ({ thinking: trim(take(THINKING), THINKING), text: take(TEXT), tools: [tool] }));
   replies.push({ text: take(ANSWER) });
   return replies;
}

/** Bytes omp wrote to the terminal (`out`) and read from it (`in`). */
interface Bytes {
   out: number;
   in: number;
}

/**
 * script(1)'s `-r` recording at `path` (records of a 24-byte header, little-endian: length,
 * seconds, microseconds, direction; then the bytes): the bytes each way between consecutive
 * `edges` (epoch ms), and the TSP frames omp sent in all.
 */
function stdio(path: string, edges: number[]) {
   const data = readFileSync(path);
   const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
   const phases: Bytes[] = edges.slice(1).map(() => ({ out: 0, in: 0 }));
   const written: Buffer[] = [];
   for (let at = 0; at + 24 <= data.length; ) {
      const length = Number(view.getBigUint64(at, true));
      const ms = Number(view.getBigUint64(at + 8, true)) * 1000 + view.getUint32(at + 16, true) / 1000;
      const direction = String.fromCharCode(view.getUint32(at + 20, true));
      if (direction === 'o') written.push(data.subarray(at + 24, at + 24 + length));
      at += 24 + length;
      const phase = phases[edges.findLastIndex(edge => edge <= ms)];
      if (phase && direction === 'o') phase.out += length;
      if (phase && direction === 'i') phase.in += length;
   }
   const frames = Buffer.concat(written).toString('latin1').split('\x1b_tsp;f;').length - 1;
   return { phases, frames };
}

/** One phase of an omp run: the terminal's CPU and GPU seconds (CPU per role too), omp's CPU. */
interface Phase {
   seconds: number;
   cpu: { terminal: number; omp: number; roles: Record<string, number> };
   gpu: number;
   bytes: Bytes;
}

type PhaseName = 'startup' | 'turn';
const PHASES: PhaseName[] = ['startup', 'turn'];

interface OmpRun extends Record<PhaseName, Phase> {
   /** TSP frames omp sent. */
   frames: number;
}

/** A phase's medians over an app's runs. */
interface OmpMedians {
   seconds: number;
   terminal: number;
   gpu: number;
   omp: number;
   out: number;
   in: number;
}

/** Runs omp's turn once in `config`'s app and renderer. */
async function ompOnce(config: string, placement: Placement, replies: Reply[], omp: string): Promise<OmpRun> {
   const target = OMP[config];
   if (!target) throw new Error(`no omp config ${config}`);
   const { app, env } = target;
   const dir = scratch();
   const home = join(dir, 'home');
   ompHome(home);
   const model = new Model({ [PROMPT]: replies }, 'Surface frames', join(dir, 'requests.jsonl'));
   model.install(home);
   try {
      const term = await launch(app, dir, placement);
      await settle(term.pids);
      const record = join(dir, 'stdio.rec');
      const pidFile = join(dir, 'omp.pid');
      const assignments = Object.entries({ ...paneEnv(home), ...env }).map(([key, value]) => `${key}=${value}`);
      const command = ['env', ...assignments, omp, '--model', 'demo/demo', '--no-lsp', '--no-extensions', PROMPT].map(quote).join(' ');
      // omp under script(1): `-r` records every byte each way with its time, `-F` as it goes.
      const script = `exec script -q -r -F ${quote(record)} /bin/sh -c ${quote(`echo $$ > ${quote(pidFile)} && exec ${command}`)}`;
      writeFileSync(join(dir, 'omp.sh'), `cd ${quote(ROOT)}\n${script}\n`);
      const launched = await sample(term.pids);
      const exited = term.send('run', join(dir, 'omp.sh'), 900_000);
      const pid = await until(
         () => {
            const text = existsSync(pidFile) ? readFileSync(pidFile, 'utf8').trim() : '';
            return text ? Number(text) : undefined;
         },
         30_000,
         'omp never started',
         POLL_MS,
      );
      const pids = { ...term.pids, omp: pid };
      await until(() => model.firstRequest, 120_000, 'omp never asked the model', POLL_MS);
      const asked = await sample(pids);
      await model.finished(PROMPT, 600_000);
      await Bun.sleep(TAIL_MS);
      const done = await sample(pids);
      kill(pid, 'SIGTERM');
      if (!(await Promise.race([exited.then(() => true), Bun.sleep(15_000).then(() => false)]))) kill(pid, 'SIGKILL');
      const { phases, frames } = stdio(record, [launched, asked, done].map(({ at }) => performance.timeOrigin + at));
      if ((config === 'tern-tsp') !== frames > 0) throw new Error(`${config}: omp sent ${frames} TSP frames`);
      const roles = Object.keys(term.pids);
      const phase = (from: Sample, to: Sample, bytes: Bytes = { out: 0, in: 0 }): Phase => {
         const terminal = spent(from.cpu, to.cpu, roles);
         return {
            seconds: (to.at - from.at) / 1000,
            cpu: { terminal: terminal.total, omp: (to.cpu.omp ?? 0) - (from.cpu.omp ?? 0), roles: terminal.each },
            gpu: spent(from.gpu, to.gpu, roles).total,
            bytes,
         };
      };
      return { startup: phase(launched, asked, phases[0]), turn: phase(asked, done, phases[1]), frames };
   } finally {
      for (const term of open) await term.close();
      model.stop();
      rmSync(dir, { recursive: true, force: true });
   }
}

async function ompTurns() {
   const runs = integer('--runs', '3', 1);
   const omp = Bun.which('omp');
   if (!omp) throw new Error('no omp on PATH');
   const replies = turn();
   const placement = await calibrate();
   const about = await setup(placement);
   const version = Bun.spawnSync([omp, '--version']).stdout.toString().trim();
   console.error(`omp: ${version}, ${replies.length} replies, ${runs} runs per app; grid ${placement.grid} (rows cols), ${about.machine}`);
   const configs = Object.keys(OMP);
   const samples: Record<string, OmpRun[]> = {};
   for (let run = 0; run < runs; run++) {
      // The apps take turns going first.
      for (const config of [...configs.slice(run % configs.length), ...configs.slice(0, run % configs.length)]) {
         const measured = await ompOnce(config, placement, replies, omp);
         (samples[config] ??= []).push(measured);
         const { turn: t } = measured;
         console.error(`${config} run ${run + 1}/${runs}: turn ${t.seconds.toFixed(1)} s, terminal CPU ${t.cpu.terminal.toFixed(3)} s, omp CPU ${t.cpu.omp.toFixed(3)} s, ${(t.bytes.out / 1024).toFixed(1)} KiB out`);
      }
   }

   const medians: Record<string, Record<string, OmpMedians>> = {};
   const kib = (bytes: number) => (bytes / 1024).toFixed(1);
   console.log(['phase', 'app', 's', 'terminal CPU s', 'terminal GPU ms', 'omp CPU s', 'CPU s', 'omp→terminal KiB', 'terminal→omp KiB'].join('\t'));
   for (const phase of PHASES) {
      const mediansOf: Record<string, OmpMedians> = {};
      medians[phase] = mediansOf;
      for (const config of configs) {
         const of = (pick: (run: Phase) => number) => median((samples[config] ?? []).map(run => pick(run[phase])));
         const m: OmpMedians = {
            seconds: of(run => run.seconds),
            terminal: of(run => run.cpu.terminal),
            gpu: of(run => run.gpu),
            omp: of(run => run.cpu.omp),
            out: of(run => run.bytes.out),
            in: of(run => run.bytes.in),
         };
         mediansOf[config] = m;
         const cpu = of(run => run.cpu.terminal + run.cpu.omp);
         console.log([phase, config, m.seconds.toFixed(1), m.terminal.toFixed(3), (m.gpu * 1000).toFixed(1), m.omp.toFixed(3), cpu.toFixed(3), kib(m.out), kib(m.in)].join('\t'));
      }
   }
   write('omp', { scenario: 'omp', ...about, omp: { path: omp, version }, prompt: PROMPT, replies, runs, medians, samples });
}

try {
   await (scenario === 'stream' ? stream() : ompTurns());
} finally {
   for (const term of open) term.kill();
   sweep();
}
