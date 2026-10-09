// Tern's omp benchmark: a dozen real omp sessions resumed in tabs of a few panes each (four
// tabs of three by default), then a seeded walk that moves between tabs and panes, scrolls them
// and types a prompt into each while the turns it started earlier still stream in, timed frame
// by frame.
//
//   bun tools/tern/omp-bench.ts record [--bin PATH] [--omp CMD] [--keep] SESSION...
//   bun tools/tern/omp-bench.ts scenario [--seed N] [--steps N] [--panes-per-tab N] [--mission-control] [--out FILE]
//   bun tools/tern/omp-bench.ts run [--live] [--profile] [--bin PATH] [--scenario FILE]
//
// record captures each omp session file (in order: pane NN) as two TSP recordings under
// crates/tern/bench/omp/, replacing what is there: NN-resume.jsonl, omp resuming the session
// cut about 70% of the way in, and NN-turn.jsonl, the next turn: "Continue from where you left
// off." typed into the composer, then the session's own next replies (up to ten) and its last
// answer streamed back by the fake model (tools/tern/omp-rig.ts; thinking and text as recorded,
// trimmed). Their tool calls run for real in the repository, made harmless: read, grep and glob
// as recorded, shell commands as `git log`, any other call as a read of the file it names.
// The recordings hold everything they show, images included, so the benchmark needs neither
// omp nor the sessions. They hold the sessions' content too: review before committing.
//
// scenario writes crates/tern/bench/omp/bench.txt (--out FILE: elsewhere): each resume played
// into its own pane (--panes-per-tab, 2 to 8, default 3, per tab: each new pane halves the
// largest one, as Tern picks a split's target), then, timed from `perf on`, a walk of --steps
// steps (default 80) seeded by --seed (default 1): switching tabs, moving focus, jumping to a
// transcript's top or bottom, wheel scrolling, and every pane's turn played at its recorded pace
// (`surface-play … paced`), overlapping the steps after it. --mission-control also opens Mission
// Control a few times while the turns stream (`peek mission`) and closes it again. It ends once
// the last turn has streamed. crates/tern/bench/omp/grid.txt is `--panes-per-tab 6`,
// mission.txt `--mission-control`.
//
// run plays bench.txt (--scenario FILE: another) in a Tern (--bin, default
// target/release/tern) on a private daemon with default settings and prints the frame timing
// (`perf`; the whole summary goes to target/bench/), fragment and side render counts included:
// headless by default (`tern serve`: CPU phases of offscreen frames on a
// virtual 120 Hz clock, so runs draw nearly the same frames) or, with --live, in a window (GPU
// time, presents and dropped frames on the real display). The work per frame (elements
// restyled, boxes laid out and written, style and layout passes) does not depend on what else
// the machine runs: compare it when the times are noisy. --profile samples Tern's stacks with
// macOS `sample` from `perf on` to the end (the report goes next to the summary) and lists the
// functions of Tern's own code found running most often.
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, relative, resolve } from 'node:path';
import type { Subprocess } from 'bun';
import { copyBlobs, cutAt, field, type Recipe, type Reply, record, recorded, ROOT, SCRATCH, TERN_DIR, trim } from './omp-rig';

const BENCH = join(TERN_DIR, 'bench', 'omp');
const SCENARIO = join(BENCH, 'bench.txt');
/** What every turn types. */
const PROMPT = 'Continue from where you left off.';
/**
 * Tool-calling replies a turn streams before its answer, the characters of thinking and text
 * each keeps, and the characters of the answer.
 */
const REPLIES = 10;
const THINKING = 900;
const TEXT = 1500;
const ANSWER = 4000;
/** The tools a streamed reply keeps: they only read. */
const READERS: Record<string, true> = { read: true, grep: true, glob: true };
/** What a streamed reply's shell commands run instead: it only reads, and prints a screenful. */
const SHELL = 'git log --oneline -n 40';
/** Where a tab's panes are in the 1440×900 window: all of it below the tab bar. */
const STAGE: Rect = { x: 0, y: 40, w: 1440, h: 860 };
/** How many times --mission-control opens Mission Control, and how long it stays open (ms). */
const MISSIONS = 4;
const MISSION_MS = 1500;

const [command = '', ...args] = process.argv.slice(2);
const option = (flag: string, fallback: string) => {
   const at = args.indexOf(flag);
   return (at >= 0 ? args[at + 1] : undefined) ?? fallback;
};

/** A part of a session message's content, as far as the cut reads it. */
interface Part {
   type: unknown;
   text: string;
   thinking: string;
   name: string;
   arguments: Record<string, unknown> | undefined;
}

/** The parts of session entry `entry` (parsed JSON) when it is a message from `role`. */
function partsOf(entry: unknown, role: string): Part[] | undefined {
   const message = field(entry, 'type') === 'message' ? field(entry, 'message') : undefined;
   if (field(message, 'role') !== role) return undefined;
   const content = field(message, 'content');
   if (!Array.isArray(content)) return [];
   return content.map((part: unknown) => {
      const text = (key: string) => {
         const value = field(part, key);
         return typeof value === 'string' ? value : '';
      };
      const args = field(part, 'arguments');
      return {
         type: field(part, 'type'),
         text: text('text'),
         thinking: text('thinking'),
         name: text('name'),
         arguments: typeof args === 'object' && args !== null ? Object.fromEntries(Object.entries(args)) : undefined,
      };
   });
}

/**
 * Tool call `part` as calls that only read: itself when it does, a shell command as SHELL
 * (under its own label), else a read of the file it names (`path`), if any; none when it names
 * a URL.
 */
function reading(part: Part): { name: string; args: Record<string, unknown> }[] {
   if (!part.arguments || JSON.stringify(part.arguments).includes('://')) return [];
   if (READERS[part.name]) return [{ name: part.name, args: part.arguments }];
   const { i, path } = part.arguments;
   const label = typeof i === 'string' ? { i } : {};
   if (part.name === 'bash') return [{ name: 'bash', args: { ...label, command: SHELL } }];
   return typeof path === 'string' ? [{ name: 'read', args: { ...label, path } }] : [];
}

/**
 * Session file `text` cut before the assistant message about 70% in (`history`), and the turn
 * after it, up to the next user message: at most REPLIES replies, trimmed, each calling tools
 * that only read (`reading`, else a read of Cargo.toml: a reply without a call would end the
 * turn), then the session's last answer.
 */
function split(text: string): { history: string; replies: Reply[] } {
   const lines = text.split('\n').filter(line => line.trim() !== '');
   const entries: unknown[] = lines.map(line => JSON.parse(line));
   const answers = entries.flatMap((entry, i) => (partsOf(entry, 'assistant') ? [i] : []));
   const cut = answers[Math.floor(answers.length * 0.7)];
   if (answers.length < 4 || cut === undefined) throw new Error(`only ${answers.length} assistant messages`);
   const replies: Reply[] = [];
   for (let i = cut; i < entries.length && replies.length < REPLIES; i++) {
      if (partsOf(entries[i], 'user')) break;
      const parts = partsOf(entries[i], 'assistant');
      if (!parts) continue;
      const reply: Reply = {};
      const thinking = trim(parts.map(p => (p.type === 'thinking' ? p.thinking : '')).join('\n\n'), THINKING);
      const said = trim(parts.map(p => (p.type === 'text' ? p.text : '')).join('\n\n'), TEXT);
      const tools = parts.flatMap(p => (p.type === 'toolCall' ? reading(p) : []));
      if (thinking) reply.thinking = thinking;
      if (said) reply.text = said;
      reply.tools = tools.length > 0 ? tools : [{ name: 'read', args: { path: 'Cargo.toml' } }];
      replies.push(reply);
   }
   const last = entries.findLast(entry => partsOf(entry, 'assistant')?.some(p => p.type === 'text' && p.text.trim()));
   const answer = partsOf(last, 'assistant')?.find(p => p.type === 'text' && p.text.trim())?.text;
   replies.push({ text: answer ? trim(answer, ANSWER) : 'Done.' });
   return { history: `${lines.slice(0, cut).join('\n')}\n`, replies };
}

async function recordSessions() {
   const bin = option('--bin', join(ROOT, 'target', 'debug', 'tern'));
   const omp = option('--omp', 'omp');
   const keep = args.includes('--keep');
   const valued = ['--bin', '--omp'];
   const sessions = args.filter((arg, i) => !arg.startsWith('--') && !valued.includes(args[i - 1] ?? ''));
   if (sessions.length === 0) throw new Error('record takes omp session files');
   if (!existsSync(bin)) throw new Error(`no ${bin}: build it first (cargo build -p stencil-tern) or pass --bin`);
   rmSync(BENCH, { recursive: true, force: true });
   mkdirSync(BENCH, { recursive: true });
   for (const [i, session] of sessions.entries()) {
      const nn = String(i + 1).padStart(2, '0');
      const { history, replies } = split(readFileSync(session, 'utf8'));
      const recipe: Recipe = {
         cwd: ROOT,
         size: [720, 880],
         // Room for the whole resumed context: no compaction before the turn.
         contextWindow: 10_000_000,
         setup(_cwd, scratch, home) {
            writeFileSync(join(scratch, 'session.jsonl'), history);
            copyBlobs(history, home);
         },
         script: () => ({ [PROMPT]: replies }),
         command: scratch => `--resume ${join(scratch, 'session.jsonl')} --model demo/demo`,
         async drive({ rig, send, finish, mark }) {
            await rig.settle(2500);
            mark('resumed');
            await send(PROMPT);
            await finish(PROMPT);
            mark('done');
         },
      };
      const { text, marks } = await record(`bench-${nn}`, recipe, { bin, omp, keep });
      const frame = (label: string) => marks.find(([l]) => l === label)?.[1] ?? 'none';
      const [resume, rest] = cutAt(text, frame('resumed'));
      const [turn] = cutAt(rest.join('\n'), frame('done'));
      writeFileSync(join(BENCH, `${nn}-resume.jsonl`), `${resume.join('\n')}\n`);
      writeFileSync(join(BENCH, `${nn}-turn.jsonl`), `${turn.join('\n')}\n`);
      const kb = (lines: string[]) => Math.round(lines.join('\n').length / 1024);
      console.log(`${nn} ${basename(session)}: resume ${kb(resume)} KB, turn ${turn.length} messages (${replies.length} replies)`);
   }
   if (!keep) rmSync(SCRATCH, { recursive: true, force: true });
}

/** A seeded PRNG (mulberry32): floats in [0, 1). */
function random(seed: number) {
   let state = seed >>> 0;
   return () => {
      state = (state + 0x6d2b79f5) >>> 0;
      let t = state;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4_294_967_296;
   };
}

/** A rectangle in window px. */
interface Rect {
   x: number;
   y: number;
   w: number;
   h: number;
}

/** A tab of panes as `tiling` builds it. */
interface Tiling {
   /** Per pane in creation order, the commands before its `surface-play` (focus, split). */
   steps: string[][];
   /** The panes (creation indices) in reading order: what `focus next|prev` walks. */
   order: number[];
   /** Per pane in creation order, where it is in the window. */
   rects: Rect[];
}

/**
 * A tab of `n` panes split the way Tern picks a split's target: each new pane halves the
 * largest pane (the focused one on ties, else the first in reading order) along its longer
 * side (`split right` when square), reached with `focus next|prev`; the new pane comes right
 * after it in reading order and takes the focus.
 */
function tiling(n: number): Tiling {
   const rects: Rect[] = [STAGE];
   const order = [0];
   const steps: string[][] = [[]];
   let focus = 0;
   const area = (pane: number) => (rects[pane]?.w ?? 0) * (rects[pane]?.h ?? 0);
   for (let pane = 1; pane < n; pane++) {
      const largest = Math.max(...order.map(area));
      const target = area(focus) === largest ? focus : (order.find(p => area(p) === largest) ?? focus);
      const from = order.indexOf(focus);
      const at = order.indexOf(target);
      const ahead = (at - from + order.length) % order.length;
      const commands: string[] = [];
      if (ahead * 2 <= order.length) for (let i = 0; i < ahead; i++) commands.push('focus next');
      else for (let i = ahead; i < order.length; i++) commands.push('focus prev');
      const r = rects[target] ?? STAGE;
      const right = r.w >= r.h;
      commands.push(right ? 'split right' : 'split down');
      rects[target] = right ? { ...r, w: r.w / 2 } : { ...r, h: r.h / 2 };
      rects[pane] = right ? { ...r, x: r.x + r.w / 2, w: r.w / 2 } : { ...r, y: r.y + r.h / 2, h: r.h / 2 };
      order.splice(at + 1, 0, pane);
      steps.push(commands);
      focus = pane;
   }
   return { steps, order, rects };
}

function writeScenario() {
   const seed = Number(option('--seed', '1'));
   const steps = Number(option('--steps', '80'));
   const perTab = Number(option('--panes-per-tab', '3'));
   const missions = args.includes('--mission-control');
   const file = resolve(option('--out', SCENARIO));
   if (!Number.isInteger(seed) || !(steps > 0)) throw new Error('--seed and --steps take whole numbers');
   if (!Number.isInteger(perTab) || perTab < 2 || perTab > 8) throw new Error('--panes-per-tab takes 2 to 8');
   const panes = readdirSync(BENCH)
      .filter(file => /^\d+-resume\.jsonl$/.test(file))
      .sort()
      .map(file => {
         const turn = file.replace('-resume', '-turn');
         const times = readFileSync(join(BENCH, turn), 'utf8')
            .split('\n')
            .filter(line => line.trim() !== '')
            .map(line => recorded(line).t ?? 0);
         return { resume: `bench/omp/${file}`, turn: `bench/omp/${turn}`, ms: (times.at(-1) ?? 0) - (times[0] ?? 0) };
      });
   if (panes.length === 0) throw new Error(`no recordings in ${BENCH}: run record first`);
   if (steps * 0.75 < panes.length) throw new Error(`--steps: at least ${Math.ceil(panes.length / 0.75)} for ${panes.length} turns`);
   const tabs = Math.ceil(panes.length / perTab);
   const panesIn = (tab: number) => Math.min(perTab, panes.length - tab * perTab);
   const tilings = Array.from({ length: tabs }, (_, tab) => tiling(panesIn(tab)));
   const roll = random(seed);
   const pick = (n: number) => Math.floor(roll() * n);

   const flags = [`--seed ${seed}`, `--steps ${steps}`];
   if (perTab !== 3) flags.push(`--panes-per-tab ${perTab}`);
   if (missions) flags.push('--mission-control');
   const shown = relative(ROOT, file);
   if (file !== SCENARIO) flags.push(`--out ${shown}`);
   const run = file === SCENARIO ? '' : ` --scenario ${shown}`;
   const out = [
      `# Generated by \`bun tools/tern/omp-bench.ts scenario ${flags.join(' ')}\`: ${panes.length} omp`,
      `# sessions in ${tabs} tabs; frames are timed from \`perf on\`. Run it with \`bun tools/tern/omp-bench.ts run${run}\`.`,
      'ready',
      'size 1440 900',
   ];
   for (const [tab, { steps: before }] of tilings.entries()) {
      if (tab > 0) out.push('tab new');
      for (const [i, commands] of before.entries()) {
         out.push(...commands);
         out.push(`surface-play "${panes[tab * perTab + i]?.resume}"`);
      }
   }
   // Each tab's focus (a position in reading order): the pane it split last.
   const focus = tilings.map(({ order }) => order.indexOf(order.length - 1));
   let tab = tabs - 1;
   let clock = 0;
   const wait = (ms: number) => {
      out.push(`wait ${ms}`);
      clock += ms;
   };
   const goTab = (to: number) => {
      if (to !== tab) out.push(`tab ${to + 1}`);
      tab = to;
   };
   goTab(0);
   wait(1000);
   out.push('perf on');

   // The turns start over the first three quarters of the walk, in a seeded order.
   const order = panes
      .map((_, pane) => ({ pane, key: roll() }))
      .sort((a, b) => a.key - b.key)
      .map(({ pane }) => pane);
   const starts = new Map(order.map((pane, i) => [Math.floor(((i + 0.5) * steps * 0.75) / panes.length), pane]));
   // Mission Control opens on steps spread over the walk, none of them starting a turn.
   const opens = new Set<number>();
   for (let k = 0; missions && k < MISSIONS; k++) {
      let step = Math.floor(steps * (0.2 + (0.7 * k) / MISSIONS));
      while (starts.has(step) || opens.has(step)) step++;
      opens.add(step);
   }
   let end = 0;
   for (let step = 0; step < steps; step++) {
      const turn = starts.get(step);
      if (turn !== undefined) {
         goTab(Math.floor(turn / perTab));
         const target = tilings[tab]?.order.indexOf(turn % perTab) ?? 0;
         for (; (focus[tab] ?? 0) !== target; focus[tab] = ((focus[tab] ?? 0) + 1) % panesIn(tab)) out.push('focus next');
         out.push(`surface-play "${panes[turn]?.turn}" paced`);
         end = Math.max(end, clock + (panes[turn]?.ms ?? 0));
      } else if (opens.has(step)) {
         out.push('peek mission');
         wait(MISSION_MS);
         out.push('peek close');
      } else {
         const action = roll();
         if (action < 0.25 && tabs > 1) {
            goTab((tab + 1 + pick(tabs - 1)) % tabs);
         } else if (action < 0.45) {
            const by = roll() < 0.5 ? 1 : -1;
            out.push(by > 0 ? 'focus next' : 'focus prev');
            focus[tab] = ((focus[tab] ?? 0) + by + panesIn(tab)) % panesIn(tab);
         } else if (action < 0.6) {
            out.push(`scroll ${roll() < 0.5 ? -1_000_000 : 1_000_000}`);
         } else {
            const { x, y, w, h } = tilings[tab]?.rects[pick(panesIn(tab))] ?? STAGE;
            out.push(`move ${Math.round(x + w / 2)} ${Math.round(y + h / 2)}`);
            const dy = roll() < 0.5 ? -40 : 40;
            for (let n = 6 + pick(13); n > 0; n--) {
               out.push(`wheel 0 ${dy}`);
               wait(16);
            }
         }
      }
      wait(150 + pick(750));
   }
   wait(Math.max(0, Math.ceil(end - clock)) + 1500);
   writeFileSync(file, `${out.join('\n')}\n`);
   console.log(`${file}: ${out.length} lines, ${panes.length} panes, walk ${Math.round(clock / 1000)} s`);
}

/** The p50/p95/max of perf summary stat `stat`, as a table row's cells. */
function cells(stat: unknown) {
   return ['p50', 'p95', 'max']
      .map(key => {
         const value = field(stat, key);
         return (typeof value === 'number' ? value.toFixed(2) : '-').padStart(7);
      })
      .join(' ');
}

async function runScenario() {
   const live = args.includes('--live');
   const profile = args.includes('--profile');
   // Absolute: Tern runs in the crate's directory.
   const bin = resolve(option('--bin', join(ROOT, 'target', 'release', 'tern')));
   if (!existsSync(bin)) throw new Error(`no ${bin}: build it first (cargo build --release -p stencil-tern) or pass --bin`);
   const scenario = resolve(option('--scenario', SCENARIO));
   if (!existsSync(scenario)) throw new Error(`no ${scenario}: run scenario first`);
   const dir = mkdtempSync(join(tmpdir(), 'tern-omp-bench-'));
   const control = join(dir, 'control.sock');
   const daemon = join(dir, 'daemon.sock');
   // Default settings, no remote hosts, plugins or release notes of the user's (they open tabs of
   // their own); STENCIL_PERF would print reports to stderr mid-run.
   const { STENCIL_PERF: _printed, ...inherited } = process.env;
   const env = { ...inherited, TERN_DAEMON_SOCKET: daemon, TERN_CONFIG_DIR: join(dir, 'config') };
   const launch = live ? [bin, '--control', control] : [bin, 'serve', '--control', control, '--out', join(dir, 'shots')];
   // Its stderr echoes every command; kept for a failure's report.
   const log = join(dir, 'tern.log');
   const tern = Bun.spawn(launch, { cwd: TERN_DIR, env, stdout: 'ignore', stderr: Bun.file(log) });
   const ctl = (...command: string[]) => Bun.spawnSync([bin, 'ctl', '--control', control, ...command], { env, stderr: 'inherit' });
   try {
      for (let i = 0; i < 300 && !existsSync(control); i++) await Bun.sleep(100);
      if (!existsSync(control)) throw new Error('Tern never opened its control endpoint');
      const mode = live ? 'live' : 'headless';
      const results = join(ROOT, 'target', 'bench');
      mkdirSync(results, { recursive: true });
      const stem = join(results, `omp-${mode}-${new Date().toISOString().replace(/[:.]/g, '-')}`);
      const started = performance.now();
      // The scenario, each line after the previous reply; `sample` (--profile) starts once its
      // `perf on` is answered and stops when it ends.
      const played = Bun.spawn([bin, 'ctl', '--control', control, '--file', scenario], { env, stdout: 'pipe', stderr: 'inherit' });
      let output = '';
      let sampler: Subprocess | undefined;
      for await (const chunk of played.stdout.pipeThrough(new TextDecoderStream())) {
         output += chunk;
         if (profile && !sampler && output.includes('> perf on\n')) {
            const sample = ['sample', String(tern.pid), '3600', '1', '-mayDie', '-file', `${stem}.sample.txt`];
            sampler = Bun.spawn(sample, { stdout: 'ignore', stderr: 'ignore' });
         }
      }
      const failed = (await played.exited) !== 0;
      sampler?.kill('SIGINT');
      await sampler?.exited;
      if (failed) {
         const tail = (text: string) => text.trimEnd().split('\n').slice(-6).join('\n');
         throw new Error(`the scenario failed:\n${tail(output)}\n${tail(readFileSync(log, 'utf8'))}`);
      }
      const seconds = (performance.now() - started) / 1000;
      const summary: unknown = JSON.parse(ctl('perf').stdout.toString());
      if (field(summary, 'ok') !== true) throw new Error(`perf: ${JSON.stringify(summary)}`);
      const file = `${stem}.json`;
      writeFileSync(file, `${JSON.stringify(summary, null, 2)}\n`);
      const count = (key: string) => {
         const value = field(summary, key);
         return value === undefined ? '-' : String(value);
      };
      console.log(`${basename(scenario)} ${mode}: ${count('frames')} frames in ${count('seconds')} s (scenario ${seconds.toFixed(1)} s)`);
      console.log(`dropped ${count('dropped')}, cpu > 8 ms ${count('over8ms')}, gpu > 8 ms ${count('gpuOver8ms')}`);
      console.log(`full redraws ${count('fullRedraws')}, side renders ${count('sideRenders')} (targets created ${count('sideTargetsCreated')})`);
      const tables: [string, string[]][] = [
         ['ms', ['cpu', 'app', 'input', 'tick', 'update', 'style', 'layout', 'paint', 'plan', 'fragments', 'encode', 'present', 'gpu', 'gap']],
         ['per frame', ['restyled', 'laidOut', 'emitted', 'flushes', 'canvases', 'fragmentsRecorded', 'fragmentsReused']],
      ];
      for (const [unit, stats] of tables) {
         console.log(`${''.padEnd(18)}${'p50'.padStart(7)} ${'p95'.padStart(7)} ${'max'.padStart(7)}  (${unit})`);
         for (const stat of stats) console.log(`${stat.padEnd(18)}${cells(field(summary, stat))}`);
      }
      console.log(file);
      if (sampler) {
         // `(in <binary>)` marks Tern's own functions; waits and system code are left out.
         const report = readFileSync(`${stem}.sample.txt`, 'utf8');
         const hottest = (report.split('Sort by top of stack')[1] ?? '')
            .split('\n')
            .filter(line => line.includes(`(in ${basename(bin)})`))
            .slice(0, 15);
         console.log('hottest Tern functions (samples on top of the stack):');
         for (const line of hottest) console.log(`   ${line.trim()}`);
         console.log(`${stem}.sample.txt`);
      }
   } finally {
      ctl('quit');
      await Promise.race([tern.exited, Bun.sleep(10_000)]);
      tern.kill();
      Bun.spawnSync(['pkill', '-f', `daemon --socket ${daemon}`]);
      rmSync(dir, { recursive: true, force: true });
   }
}

if (command === 'record') await recordSessions();
else if (command === 'scenario') writeScenario();
else if (command === 'run') await runScenario();
else throw new Error('omp-bench takes record SESSION..., scenario or run (see the header)');
