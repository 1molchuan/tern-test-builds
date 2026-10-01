// Re-records Tern's omp golden fixtures (crates/tern/goldens/fixtures/<name>.jsonl, the TSP
// recordings the goldens replay with `surface-play`) from the current omp.
//
//   bun tools/tern/record-omp.ts [--bin PATH] [--omp CMD] [--session FILE] [--keep] [NAME...]
//
// NAMEs (default: all): omp-tools, omp-picker-tree, omp-app-git, omp-chat (see `recipes`).
//
// omp speaks TSP only when its terminal does, so every recipe runs it in a headless Tern
// (`tern serve`, --bin, default target/debug/tern) with `PI_TUI_TSP_RECORD`, typing into the
// pane over the control socket the way a user would. Nothing of the user's leaks in: the pane's
// shell gets a fresh HOME (so omp's agent dir, settings, themes, sessions and auth are empty,
// and git and zsh read no user config), Tern a fresh config dir, and the environment only
// PATH and locale. Scripted turns talk to a local fake model, provider `demo`, model
// `demo` "Demo Model" (OpenAI-compatible streaming chat completions served here; each recipe
// scripts its replies per prompt: thinking, text, tool calls). Workspaces are rebuilt at fixed
// paths under /tmp (the paths show in the transcript) and, like the scratch state in
// /tmp/omp-rec/<name> (Tern's control socket, the raw recording, the model's request log),
// removed afterwards unless --keep.
//
// omp-chat resumes a real session instead: --session (or OMP_CHAT_SESSION) names its file;
// its first turn (up to the first answer without tool calls) is resumed in the repo root with
// no model call (a placeholder Anthropic key only lets omp restore the session's model).
//
// Each recipe ends idle and quits omp, so the fixture's last frames are omp closing; the
// goldens' `until` frames pick the states they show.
//
// --omp is the omp command line run in the pane (default `omp`, which must be the pi checkout).
import { appendFileSync, cpSync, existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import type { Server, Subprocess } from 'bun';
import { join } from 'node:path';

const ROOT = join(import.meta.dir, '..', '..');
const TERN_DIR = join(ROOT, 'crates', 'tern');
const FIXTURES = join(TERN_DIR, 'goldens', 'fixtures');
const SCRATCH = '/tmp/omp-rec';

const args = process.argv.slice(2);
const option = (flag: string, fallback: string) => {
   const at = args.indexOf(flag);
   return (at >= 0 ? args[at + 1] : undefined) ?? fallback;
};
const bin = option('--bin', join(ROOT, 'target', 'debug', 'tern'));
const omp = option('--omp', 'omp');
const session = option('--session', process.env.OMP_CHAT_SESSION ?? '');
const keep = args.includes('--keep');
const valued = ['--bin', '--omp', '--session'];
const names = args.filter((arg, i) => !arg.startsWith('--') && !valued.includes(args[i - 1] ?? ''));
if (!existsSync(bin)) throw new Error(`no ${bin}: build it first (cargo build -p stencil-tern) or pass --bin`);

// ---------------------------------------------------------------------------------------------
// The fake model

/** One scripted model reply: optional thinking, then text, then tool calls. */
interface Reply {
   thinking?: string;
   text?: string;
   tools?: { name: string; args: Record<string, unknown> }[];
}

/** Replies per prompt: the nth reply answers the nth request after that user message. */
type Script = Record<string, Reply[]>;

/** One chat-completions message as omp sends it. */
interface Message {
   role: string;
   content?: unknown;
}

const TITLE_PROMPT = 'word title';

/** A message's text (string content or its text parts). */
function textOf(message: Message) {
   if (typeof message.content === 'string') return message.content;
   if (!Array.isArray(message.content)) return '';
   return message.content.map(part => (typeof part?.text === 'string' ? part.text : '')).join('');
}

/** Splits `text` into the pieces a model streams: a few words each, whitespace kept. */
function pieces(text: string) {
   const words = text.match(/\S+\s*|\s+/g) ?? [];
   const out: string[] = [];
   for (let i = 0; i < words.length; i += 3) out.push(words.slice(i, i + 3).join(''));
   return out;
}

/**
 * An OpenAI-compatible `POST /v1/chat/completions` server answering from a script. A
 * session-title request gets `title`; any other request is matched to the last user message
 * holding one of the script's prompts and answered with the reply for the number of assistant
 * turns since it. Streams a piece every `pace` ms. Every request is appended to `log`.
 */
class Model {
   readonly #script: Script;
   readonly #title: string;
   readonly #log: string;
   readonly #pace: number;
   readonly #server: Server<undefined>;
   /** Replies streamed to the end, per prompt. */
   readonly #served = new Map<string, number>();
   #calls = 0;

   constructor(script: Script, title: string, log: string, pace = 35) {
      this.#script = script;
      this.#title = title;
      this.#log = log;
      this.#pace = pace;
      this.#server = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch: request => this.#fetch(request) });
   }

   get url() {
      return `http://127.0.0.1:${this.#server.port}/v1`;
   }

   stop() {
      this.#server.stop(true);
   }

   /** Waits until every reply scripted for `prompt` has been streamed. */
   async finished(prompt: string, ms = 60_000) {
      const want = this.#script[prompt]?.length ?? 0;
      for (const end = Date.now() + ms; Date.now() < end; await Bun.sleep(50)) {
         if ((this.#served.get(prompt) ?? 0) >= want) return;
      }
      throw new Error(`model: "${prompt}" got ${this.#served.get(prompt) ?? 0} of ${want} replies`);
   }

   async #fetch(request: Request) {
      const url = new URL(request.url);
      if (request.method === 'GET' && url.pathname.endsWith('/models')) {
         return Response.json({ object: 'list', data: [{ id: 'demo', object: 'model', owned_by: 'demo' }] });
      }
      if (request.method !== 'POST' || !url.pathname.endsWith('/chat/completions')) {
         return new Response('not found', { status: 404 });
      }
      const body = (await request.json()) as { messages: Message[] };
      appendFileSync(this.#log, `${JSON.stringify(body)}\n`);
      const messages = body.messages ?? [];
      const system = messages.filter(m => m.role === 'system' || m.role === 'developer').map(textOf).join('\n');
      if (system.includes(TITLE_PROMPT)) return this.#stream({ text: `<title>${this.#title}</title>` }, messages);

      let prompt: string | undefined;
      let at = -1;
      for (let i = messages.length - 1; i >= 0 && prompt === undefined; i--) {
         const message = messages[i];
         if (message?.role !== 'user') continue;
         const text = textOf(message);
         prompt = Object.keys(this.#script)
            .filter(key => text.includes(key))
            .sort((a, b) => b.length - a.length)[0];
         at = i;
      }
      if (prompt === undefined) {
         const last = textOf(messages.at(-1) ?? { role: '' }).slice(0, 80);
         console.error(`model: unscripted request (last message: ${JSON.stringify(last)})`);
         return this.#stream({ text: 'Done.' }, messages);
      }
      const turn = messages.slice(at + 1).filter(m => m.role === 'assistant').length;
      const reply = this.#script[prompt]?.[turn];
      if (!reply) {
         console.error(`model: "${prompt}" has no reply ${turn + 1}`);
         return this.#stream({ text: 'Done.' }, messages);
      }
      return this.#stream(reply, messages, () => this.#served.set(prompt, turn + 1));
   }

   #stream(reply: Reply, messages: Message[], done?: () => void) {
      const id = `chatcmpl-demo-${++this.#calls}`;
      const pace = this.#pace;
      const chunk = (delta: Record<string, unknown>, finish: string | null = null, usage?: Record<string, number>) =>
         `data: ${JSON.stringify({
            id,
            object: 'chat.completion.chunk',
            created: 1_790_000_000,
            model: 'demo',
            choices: [{ index: 0, delta, finish_reason: finish }],
            ...(usage ? { usage } : {}),
         })}\n\n`;
      const tools = reply.tools ?? [];
      const output = (reply.thinking ?? '') + (reply.text ?? '') + JSON.stringify(tools);
      const usage = {
         prompt_tokens: 1200 + 150 * messages.filter(m => m.role !== 'system' && m.role !== 'developer').length,
         completion_tokens: Math.ceil(output.length / 4),
      };
      const stream = new ReadableStream<string>({
         async start(controller) {
            controller.enqueue(chunk({ role: 'assistant', content: '' }));
            for (const piece of pieces(reply.thinking ?? '')) {
               await Bun.sleep(pace);
               controller.enqueue(chunk({ reasoning_content: piece }));
            }
            for (const piece of pieces(reply.text ?? '')) {
               await Bun.sleep(pace);
               controller.enqueue(chunk({ content: piece }));
            }
            for (const [index, tool] of tools.entries()) {
               await Bun.sleep(pace);
               const call = {
                  index,
                  id: `call_${id.slice(-4)}_${index}`,
                  type: 'function',
                  function: { name: tool.name, arguments: JSON.stringify(tool.args) },
               };
               controller.enqueue(chunk({ tool_calls: [call] }));
            }
            controller.enqueue(chunk({}, tools.length > 0 ? 'tool_calls' : 'stop'));
            const total = usage.prompt_tokens + usage.completion_tokens;
            controller.enqueue(chunk({}, null, { ...usage, total_tokens: total }));
            controller.enqueue('data: [DONE]\n\n');
            controller.close();
            done?.();
         },
      });
      return new Response(stream, { headers: { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' } });
   }
}

// ---------------------------------------------------------------------------------------------
// The headless Tern and the recording

/** `text` as a quoted scenario argument. */
function quote(text: string) {
   return `"${text.replace(/[\\"]/g, m => `\\${m}`).replace(/\n/g, '\\n')}"`;
}

/** A headless Tern (`tern serve`) whose pane runs omp, and omp's TSP recording. */
class Rig {
   readonly #control: string;
   readonly #record: string;
   readonly #serve: Subprocess;

   constructor(dir: string, home: string, env: Record<string, string>) {
      this.#control = join(dir, 'control.sock');
      this.#record = join(dir, 'tsp.jsonl');
      this.#serve = Bun.spawn([bin, 'serve', '--control', this.#control, '--out', join(dir, 'shots'), '--dir', home], {
         cwd: TERN_DIR,
         env: { ...env, PI_TUI_TSP_RECORD: this.#record },
         stdout: 'ignore',
         stderr: 'ignore',
      });
   }

   get recording() {
      return this.#record;
   }

   async start() {
      for (let i = 0; i < 300 && !existsSync(this.#control); i++) await Bun.sleep(100);
      await this.ctl('ready');
   }

   /** Sends one control command; its reply. */
   async ctl(...command: string[]) {
      const run = Bun.spawn([bin, 'ctl', '--control', this.#control, ...command], { stdout: 'pipe', stderr: 'pipe' });
      const reply = await new Response(run.stdout).text();
      if ((await run.exited) !== 0 || reply.includes('"ok":false')) {
         throw new Error(`ctl ${command.join(' ')}: ${reply.trim()} ${(await new Response(run.stderr).text()).trim()}`);
      }
      return reply;
   }

   /** Presses `combo` (`Enter`, `Control+d`, `Shift+l`, …), then waits `ms`. */
   async key(combo: string, ms = 150) {
      await this.ctl('key', combo);
      await Bun.sleep(ms);
   }

   /** Types `text` a character at a time, `gap` ms apart. */
   async type(text: string, gap = 45) {
      for (const ch of text) {
         await this.ctl('type', quote(ch));
         await Bun.sleep(gap);
      }
   }

   /** The recording's last frame so far as a `surface-play` frame (`<sf>#<seq>`). */
   lastFrame() {
      const lines = this.text().trimEnd().split('\n');
      for (let i = lines.length - 1; i >= 0; i--) {
         const entry = JSON.parse(lines[i] ?? '{}') as { dir?: string; verb?: string; body?: { sf?: string; s?: number } };
         if (entry.dir === 'out' && entry.verb === 'f') return `${entry.body?.sf}#${entry.body?.s}`;
      }
      return 'none';
   }

   /** The recording so far. */
   text() {
      return existsSync(this.#record) ? readFileSync(this.#record, 'utf8') : '';
   }

   /** Waits until the recording holds `needle` at or after index `from`; throws after `ms`. */
   async waitFor(needle: string, ms = 30_000, from = 0) {
      for (const end = Date.now() + ms; Date.now() < end; await Bun.sleep(50)) {
         if (this.text().indexOf(needle, from) >= 0) return;
      }
      throw new Error(`recording never showed ${JSON.stringify(needle)}`);
   }

   /** Waits until omp has sent nothing for `quiet` ms. */
   async settle(quiet = 1500, ms = 60_000) {
      let size = -1;
      let since = Date.now();
      for (const end = Date.now() + ms; Date.now() < end; await Bun.sleep(50)) {
         const now = existsSync(this.#record) ? statSync(this.#record).size : 0;
         if (now !== size) {
            size = now;
            since = Date.now();
         } else if (Date.now() - since >= quiet) {
            return;
         }
      }
      throw new Error('omp never went quiet');
   }

   async stop() {
      try {
         await this.ctl('quit');
      } catch {
         this.#serve.kill();
      }
      await this.#serve.exited;
   }
}

/** What a recipe's `drive` gets. */
interface Run {
   rig: Rig;
   /** Types `text` into omp's composer and sends it. */
   send(text: string): Promise<void>;
   /** Waits for the scripted turn for `text` to finish and omp to settle. */
   finish(text: string): Promise<void>;
   /** `send`, then `finish`. */
   prompt(text: string): Promise<void>;
   /** Types a slash command, lets its completion list catch up, runs it and waits for omp to settle. */
   slash(command: string): Promise<void>;
   /** Notes the last frame as the state `label`, a golden's `until` (printed at the end). */
   mark(label: string): void;
}

interface Recipe {
   /** Where omp runs. */
   cwd: string;
   /** The scratch directory `setup` builds `cwd` in, removed afterwards (unless --keep). */
   workspace?: string;
   /** Pane viewport in points (default: the `tern serve` default, as the goldens). */
   size?: [number, number];
   /**
    * The model's replies per prompt, built after `setup`. `tag(path)` is the snapshot tag
    * omp's read gives a workspace file now, which a hashline edit must name.
    */
   script?(tag: (path: string) => string): Script;
   /** Session title the model gives. */
   title?: string;
   /** Extra environment for omp. */
   env?: Record<string, string>;
   /** Rebuilds the workspace (`cwd`); `scratch` is this run's private directory. */
   setup(cwd: string, scratch: string): void;
   /** The omp command line (arguments after the omp command). */
   command(scratch: string): string;
   /** Drives omp once its first frame is drawn; omp is quit afterwards. */
   drive(run: Run): Promise<void>;
   /** Quits omp (default: Ctrl+D in the empty composer). */
   quit?(rig: Rig): Promise<void>;
}

/** `files` (relative path → content) written under `dir`. */
function writeTree(dir: string, files: Record<string, string>) {
   for (const path in files) {
      mkdirSync(join(dir, path, '..'), { recursive: true });
      writeFileSync(join(dir, path), files[path] ?? '');
   }
}

/** Runs git in `cwd` as a fixed identity at a fixed time. */
function git(cwd: string, ...command: string[]) {
   const config = ['user.name=Demo', 'user.email=demo@example.invalid', 'commit.gpgsign=false', 'init.defaultBranch=main'];
   const date = '2026-09-28T12:00:00Z';
   const run = Bun.spawnSync(['git', ...config.flatMap(c => ['-c', c]), ...command], {
      cwd,
      env: { PATH: process.env.PATH ?? '', HOME: cwd, GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date },
   });
   if (run.exitCode !== 0) throw new Error(`git ${command.join(' ')}: ${run.stderr.toString()}`);
}

/** Recreates `dir` empty. */
function fresh(dir: string) {
   rmSync(dir, { recursive: true, force: true });
   mkdirSync(dir, { recursive: true });
}

// ---------------------------------------------------------------------------------------------
// Recipes

const HELLO = 'def main():\n    print("hi")\n\n\nif __name__ == "__main__":\n    main()\n';

/** Old and new `crates/surface/src/kinds/diff.rs` for omp-app-git. */
const DIFF_RS: { old: string; edits: [string, string][] } = {
   old: `//! Unified and split diffs.

use std::ops::Range;

/// Cells past which \`auto\` shows old and new side by side.
pub const SPLIT_CELLS: usize = 120;

/// One side of a diff line.
pub struct Line {
    pub number: usize,
    pub text: String,
}

/// Draws a unified diff.
pub fn render(lines: &[Line], split: bool) -> Vec<String> {
    let mut out = Vec::new();
    for line in lines {
        out.push(format!("{:>4} {}", line.number, line.text));
    }
    if split {
        out.push(String::from("split"));
    }
    out
}

/// Word ranges that changed between two lines.
pub fn emphasis(old: &str, new: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    // Word by word; offsets are the new side's.
    let mut start = 0;
    for (a, b) in old.split(' ').zip(new.split(' ')) {
        if a != b {
            ranges.push(start..start + b.len());
        }
        start += b.len() + 1;
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_lines_have_no_emphasis() {
        assert!(emphasis("a b", "a b").is_empty());
    }
}
`,
   edits: [
      ['= 120;', '= 132;'],
      [
         'pub fn render(lines: &[Line], split: bool) -> Vec<String> {\n    let mut out = Vec::new();',
         'pub fn render(lines: &[Line], layout: Layout) -> Vec<String> {\n    let width = lines.iter().map(|l| l.number.to_string().len()).max().unwrap_or(1);\n    let mut out = Vec::with_capacity(lines.len());',
      ],
      ['"{:>4} {}"', '"{:>width$} {}"'],
      ['    if split {', '    if layout == Layout::Split {'],
      [
         '/// Word ranges',
         '/// How a diff is laid out.\n#[derive(Clone, Copy, PartialEq, Eq)]\npub enum Layout {\n    Unified,\n    Split,\n}\n\n/// Word ranges',
      ],
      [
         '        assert!(emphasis("a b", "a b").is_empty());\n    }\n',
         '        assert!(emphasis("a b", "a b").is_empty());\n    }\n\n    #[test]\n    fn changed_words_are_emphasised() {\n        assert_eq!(emphasis("a b", "a c"), vec![2..3]);\n    }\n',
      ],
   ],
};

/** `text` with each `[from, to]` replaced once. */
function edit(text: string, edits: [string, string][]) {
   return edits.reduce((out, [from, to]) => {
      if (!out.includes(from)) throw new Error(`edit: no ${JSON.stringify(from)}`);
      return out.replace(from, to);
   }, text);
}

/** 214 lines of stylesheet for the untracked file in omp-app-git. */
function appsCss() {
   const lines = ['/* Native omp apps: git, ps, cleanse. */', ''];
   const parts = ['bar', 'where', 'path', 'stat', 'tools', 'side', 'head', 'title', 'branch', 'changes', 'sechead', 'files', 'summary'];
   for (const part of parts) {
      for (const state of ['', ':hover']) {
         lines.push(`.omp-app-git-${part}${state} {`, '   display: flex;', '   gap: var(--gap-sm);', '   align-items: center;');
         lines.push(`   color: var(--fg-${state ? 'strong' : 'muted'});`, '   padding: 0 var(--pad-sm);', '}', '');
      }
   }
   while (lines.length < 214) lines.push('');
   return `${lines.join('\n')}\n`;
}

const recipes: Record<string, Recipe> = {
   // Bash streaming its output (12 lines: past omp's 10-line preview), then an edit's diff and a
   // read; Ctrl+O expands the bash output.
   'omp-tools': {
      cwd: '/tmp/omp-demo',
      workspace: '/tmp/omp-demo',
      title: 'Demo',
      script: tag => ({
         'Run the demo': [
            { tools: [{ name: 'bash', args: { i: 'Printing lines', command: 'for i in $(seq 12); do echo "line $i"; sleep 0.5; done' } }] },
            {
               tools: [{ name: 'edit', args: { i: 'Greeting tern', input: `${tag('hello.py')}\nPUT 2.=2:\n+    print("hello, tern")\n+    print("bye")\n` } }],
            },
            { tools: [{ name: 'read', args: { i: 'Reading hello.py', path: 'hello.py' } }] },
            { text: 'Done: ran bash, edited `hello.py`, and read it back.' },
         ],
      }),
      setup(cwd) {
         fresh(cwd);
         writeTree(cwd, { 'hello.py': HELLO });
      },
      command: () => '--model demo/demo',
      async drive({ rig, send, finish, mark }) {
         await send('Run the demo');
         // The output streams as appends of "\nline N" (JSON-escaped in the recording).
         await rig.waitFor('\\nline 5"');
         mark('running');
         await finish('Run the demo');
         mark('finished');
         await rig.key('Control+o');
         await rig.settle();
         mark('expanded');
      },
   },

   // A branched session: three turns, /rewind past "Run it", a different follow-up, then /tree
   // with the leaf labelled "explained" and the fork's answer selected.
   'omp-picker-tree': {
      cwd: '/tmp/omp-pickers-tree/omp-demo',
      workspace: '/tmp/omp-pickers-tree',
      title: 'Demo',
      script: () => ({
         'Find where acks are handled': [
            { tools: [{ name: 'grep', args: { i: 'Finding acks', pattern: 'hi', path: '.' } }] },
            { tools: [{ name: 'read', args: { i: 'Reading hello.py', path: 'hello.py' } }] },
            {
               text: 'Acks are handled in `hello.py`:\n\n```python\ndef main():\n    print("hi")\n```\n\n> Frames flow out, acks flow back.\n\nThe protocol is described at https://example.com/tsp.',
            },
         ],
         'Run it': [
            { tools: [{ name: 'bash', args: { i: 'Running hello.py', command: 'python3 hello.py' } }] },
            { text: 'It prints `hi` and exits.' },
         ],
         Thanks: [{ text: 'Anytime.' }],
         'Explain it instead': [
            { text: '`main()` prints a greeting; the `if __name__` guard runs it only when the file is executed directly.' },
         ],
      }),
      setup(cwd) {
         fresh(cwd);
         writeTree(cwd, { 'hello.py': HELLO });
      },
      command: () => '--model demo/demo',
      async drive({ rig, prompt, slash, mark }) {
         await prompt('Find where acks are handled');
         await prompt('Run it');
         await prompt('Thanks');
         // Rewind to before "Run it" (its draft comes back into the composer; clear it).
         await slash('/rewind');
         // Steps, newest last: Anytime., Thanks, It prints…, the bash call, Run it.
         for (let i = 0; i < 4; i++) await rig.key('Up', 300);
         await rig.key('Enter', 600);
         await rig.settle(800);
         await rig.key('Control+u', 300);
         await prompt('Explain it instead');
         // The tree: label the leaf, then select the fork's answer.
         await slash('/tree');
         await rig.key('Shift+l', 600);
         await rig.type('explained');
         await rig.key('Enter', 600);
         await rig.key('Up', 600);
         await rig.key('Up', 600);
         await rig.settle(800);
         mark('tree');
         await rig.key('Escape', 600);
         await rig.settle(800);
      },
   },

   // `omp git` on a scratch repo: staged and unstaged changes (diff.rs's diff shows split), the
   // shortcuts sheet, then the commit composer with a summary typed.
   'omp-app-git': {
      cwd: '/tmp/omp-git-demo',
      workspace: '/tmp/omp-git-demo',
      setup(cwd) {
         fresh(cwd);
         const diff = 'crates/surface/src/kinds/diff.rs';
         const lib = 'crates/surface/src/lib.rs';
         const surface = 'crates/tern/src/view/surface.rs';
         writeTree(cwd, {
            [diff]: DIFF_RS.old,
            [lib]: '//! Native surface kinds and their styles.\n\npub mod kinds;\npub mod style;\n\npub use kinds::Kind;\n',
            [surface]:
               '//! Program surfaces in panes.\n\nuse stencil_surface::View;\n\n/// Columns a split diff needs.\npub const SPLIT_AT: usize = 120;\n\npub fn mount(view: &mut View) {\n    view.sync();\n}\n',
            'README.md': '# stencil\n\nNative surfaces for omp.\n\nRun `just tern` to open Tern.\n',
         });
         git(cwd, 'init', '-q');
         git(cwd, 'checkout', '-q', '-b', 'native-apps');
         git(cwd, 'add', '-A');
         git(cwd, 'commit', '-q', '-m', 'Initial import');
         writeTree(cwd, {
            [diff]: edit(DIFF_RS.old, DIFF_RS.edits),
            [lib]: '//! Native surface kinds and their styles.\n\npub mod kinds;\npub mod style;\n\npub use kinds::Kind;\npub use kinds::diff::Layout;\n',
            'crates/surface/styles/omp-apps.css': appsCss(),
            'README.md': '# stencil\n\nNative surfaces for omp: transcript, pickers and screen apps.\n\nRun `just tern` to open Tern.\nRun `omp git` inside it for the native git app.\n',
            [surface]:
               '//! Program surfaces in panes.\n\nuse stencil_surface::View;\n\n/// Columns a split diff needs.\npub const SPLIT_AT: usize = 132;\n\npub fn mount(view: &mut View) {\n    view.sync();\n    view.settle();\n    view.reveal();\n}\n',
            'crates/tern/goldens/omp-app-git.txt':
               '# omp git as a native screen app.\nready\n\nsurface-play "goldens/fixtures/omp-app-git.jsonl" until s:2#2\nshot omp-app-git\n\n# The shortcuts sheet.\nsurface-play "goldens/fixtures/omp-app-git.jsonl" from s:2#2 until s:2#3\nshot omp-app-git-help\n',
         });
         git(cwd, 'add', surface, 'crates/tern/goldens/omp-app-git.txt');
      },
      command: () => 'git',
      async drive({ rig, mark }) {
         mark('diff');
         await rig.key('?', 600);
         await rig.settle(800);
         mark('help');
         await rig.key('Escape', 600);
         await rig.settle(800);
         await rig.key('c', 600);
         await rig.type('feat(surface): split diffs past 132 cells', 60);
         await rig.settle(800);
         mark('commit');
      },
      async quit(rig) {
         await rig.key('Escape', 600);
         await rig.key('q', 300);
      },
   },

   // A real research turn resumed (--session / OMP_CHAT_SESSION): searches, reads, thoughts and
   // a long answer, idle, at the size the omp-chat goldens use.
   'omp-chat': {
      cwd: ROOT,
      size: [1315, 912],
      // So omp restores the session's model (Opus 5.5) instead of falling back; nothing is sent.
      env: { ANTHROPIC_API_KEY: 'placeholder-no-requests' },
      setup(_cwd, scratch) {
         if (!session) throw new Error('omp-chat resumes a session: pass --session FILE or set OMP_CHAT_SESSION');
         writeFileSync(join(scratch, 'session.jsonl'), firstTurn(readFileSync(session, 'utf8')));
      },
      command: scratch => `--resume ${join(scratch, 'session.jsonl')}`,
      async drive({ rig, mark }) {
         await rig.settle(2000);
         mark('idle');
      },
   },
};

/**
 * A session file (JSONL entries) cut after its first turn: through the first assistant
 * message after the first user message that answers in text without calling a tool.
 */
function firstTurn(text: string) {
   const lines = text.split('\n').filter(line => line.trim() !== '');
   let asked = false;
   for (const [i, line] of lines.entries()) {
      const entry = JSON.parse(line) as { type?: string; message?: { role?: string; content?: unknown } };
      if (entry.type !== 'message' || !entry.message) continue;
      if (entry.message.role === 'user') asked = true;
      if (!asked || entry.message.role !== 'assistant' || !Array.isArray(entry.message.content)) continue;
      const parts = entry.message.content as { type?: string }[];
      if (parts.some(part => part.type === 'text') && !parts.some(part => part.type === 'toolCall')) {
         return `${lines.slice(0, i + 1).join('\n')}\n`;
      }
   }
   throw new Error(`${session}: no finished first turn`);
}

// ---------------------------------------------------------------------------------------------

/** The environment the pane's shell (and so omp) gets: no user config, no credentials. */
function paneEnv(home: string): Record<string, string> {
   const env: Record<string, string> = { HOME: home, TERN_CONFIG_DIR: join(home, '..', 'tern'), SHELL: '/bin/zsh', LANG: 'en_US.UTF-8' };
   for (const name of ['PATH', 'USER', 'LOGNAME', 'TMPDIR']) {
      const value = process.env[name];
      if (value) env[name] = value;
   }
   return env;
}

async function record(name: string, recipe: Recipe) {
   const dir = join(SCRATCH, name);
   fresh(dir);
   const home = join(dir, 'home');
   mkdirSync(join(home, '.omp', 'agent'), { recursive: true });
   writeFileSync(join(home, '.zshrc'), '');
   mkdirSync(join(dir, 'tern'), { recursive: true });
   // No onboarding wizard or update banner: the transcript starts like a configured omp's. No
   // ghost-text word completion or typo marks either: they arrive at timing-dependent frames.
   writeFileSync(
      join(home, '.omp', 'agent', 'config.yml'),
      'startup:\n  setupWizard: false\n  checkUpdate: false\nspelling:\n  typoDetection: false\n  autocomplete: "off"\n',
   );
   recipe.setup(recipe.cwd, dir);

   const env = { ...paneEnv(home), ...recipe.env };
   const tag = (path: string) => {
      const read = Bun.spawnSync([...omp.split(' '), 'read', path], { cwd: recipe.cwd, env });
      const head = /^\[[^\]\n]+#[0-9A-F]{4}\]/m.exec(read.stdout.toString());
      if (!head) throw new Error(`omp read ${path}: no snapshot tag in ${read.stdout.toString().slice(0, 200)}`);
      return head[0];
   };
   const model = new Model(recipe.script?.(tag) ?? {}, recipe.title ?? 'Demo', join(dir, 'requests.jsonl'));
   writeFileSync(
      join(home, '.omp', 'agent', 'models.yml'),
      [
         'providers:',
         '  demo:',
         `    baseUrl: ${model.url}`,
         '    api: openai-completions',
         '    auth: none',
         '    models:',
         '      - id: demo',
         '        name: Demo Model',
         '        reasoning: false',
         '        input: [text]',
         '        contextWindow: 200000',
         '        maxTokens: 16384',
         '        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }',
         '',
      ].join('\n'),
   );

   const rig = new Rig(dir, home, env);
   try {
      await rig.start();
      if (recipe.size) await rig.ctl('size', String(recipe.size[0]), String(recipe.size[1]));
      await rig.ctl('run', quote(`cd ${recipe.cwd} && clear && ${omp} ${recipe.command(dir)}`));
      await rig.waitFor('"verb":"f"', 60_000);
      await rig.settle();
      const send = async (text: string) => {
         await rig.type(text);
         await rig.key('Enter');
      };
      const finish = async (text: string) => {
         await model.finished(text);
         await rig.settle();
      };
      const prompt = async (text: string) => {
         await send(text);
         await finish(text);
      };
      const slash = async (command: string) => {
         await rig.type(command);
         await rig.settle(400);
         await rig.key('Enter');
         await rig.settle(800);
      };
      const marks: string[] = [];
      const mark = (label: string) => marks.push(`${label} ${rig.lastFrame()}`);
      await recipe.drive({ rig, send, finish, prompt, slash, mark });
      const before = rig.text().length;
      await (recipe.quit ? recipe.quit(rig) : rig.key('Control+d', 300));
      await rig.waitFor('"verb":"x"', 15_000, before);
      await rig.settle(800);
      const out = join(FIXTURES, `${name}.jsonl`);
      cpSync(rig.recording, out);
      const frames = rig.text().split('\n').filter(line => line.includes('"verb":"f"')).length;
      console.log(`${name}: ${frames} frames → ${out}${marks.length > 0 ? `\n   ${marks.join(', ')}` : ''}`);
   } finally {
      await rig.stop();
      model.stop();
      if (!keep) {
         rmSync(dir, { recursive: true, force: true });
         if (recipe.workspace) rmSync(recipe.workspace, { recursive: true, force: true });
      }
   }
}

const version = Bun.spawnSync([...omp.split(' '), '--version']).stdout.toString().trim();
console.log(`${omp}: ${version || 'not found'}`);
for (const name of names.length > 0 ? names : Object.keys(recipes)) {
   if (name === 'omp-chat' && names.length === 0 && !session) {
      console.log('omp-chat: skipped (no --session / OMP_CHAT_SESSION)');
      continue;
   }
   const recipe = recipes[name];
   if (!recipe) throw new Error(`no recipe ${name} (have ${Object.keys(recipes).join(', ')})`);
   await record(name, recipe);
}
if (!keep) rmSync(SCRATCH, { recursive: true, force: true });
