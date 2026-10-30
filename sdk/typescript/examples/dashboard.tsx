/**
 * A `screen` dashboard in the UI face (`font: 'sans'`): a head card with
 * segmented tabs and a Refresh button, a stats well, a selectable services
 * table with rich cells, a detail card for the selected row, an action bar
 * and confirm strips before an approval or a rollback. Live numbers tick
 * every second.
 * Keys: ↑/↓ or j/k move, Enter activates (or confirms), a approves,
 * r refreshes, s restarts, x rolls back, Esc backs out of a confirm,
 * Esc/q quit. Outside Tern it prints the view as plain text.
 */
import { connect, plain, span, type Key, type TableRow } from '@stencil-hq/tern';

type Health = 'healthy' | 'degraded' | 'awaiting' | 'failed';

interface Service {
   readonly id: string;
   readonly name: string;
   readonly region: string;
   readonly owner: string;
   version: string;
   health: Health;
   rps: number;
   p95: number;
   cpu: number;
   readonly history: number[];
   deployed: number;
}

const HEALTH: Readonly<Record<Health, { label: string; tone: string }>> = {
   healthy: { label: 'Healthy', tone: 'success' },
   degraded: { label: 'Degraded', tone: 'warning' },
   awaiting: { label: 'Awaiting approval', tone: 'pending' },
   failed: { label: 'Failed', tone: 'error' },
};

const TABS = [
   { id: 'all', label: 'All' },
   { id: 'attention', label: 'Needs attention' },
   { id: 'failed', label: 'Failed' },
] as const;
type TabId = (typeof TABS)[number]['id'];

const now = Date.now();
const minutes = (n: number): number => now - n * 60_000;

/** A short history of a value wandering around `base`. */
function history(base: number): number[] {
   return Array.from({ length: 16 }, (_, i) =>
      Math.round(base * (0.8 + 0.4 * Math.abs(Math.sin(i * 0.7 + base))))
   );
}

const services: Service[] = [
   {
      id: 'api',
      name: 'api-gateway',
      region: 'us-east-1',
      owner: 'Platform',
      version: 'v2.14.3',
      health: 'healthy',
      rps: 1840,
      p95: 112,
      cpu: 0.46,
      history: history(1800),
      deployed: minutes(42),
   },
   {
      id: 'auth',
      name: 'auth',
      region: 'us-east-1',
      owner: 'Identity',
      version: 'v1.9.0',
      health: 'awaiting',
      rps: 620,
      p95: 88,
      cpu: 0.31,
      history: history(600),
      deployed: minutes(5),
   },
   {
      id: 'billing',
      name: 'billing-worker',
      region: 'eu-west-1',
      owner: 'Payments',
      version: 'v3.2.1',
      health: 'degraded',
      rps: 210,
      p95: 940,
      cpu: 0.88,
      history: history(220),
      deployed: minutes(180),
   },
   {
      id: 'search',
      name: 'search-indexer',
      region: 'eu-west-1',
      owner: 'Discovery',
      version: 'v0.31.7',
      health: 'healthy',
      rps: 95,
      p95: 240,
      cpu: 0.22,
      history: history(90),
      deployed: minutes(1440),
   },
   {
      id: 'notify',
      name: 'notifications',
      region: 'ap-south-1',
      owner: 'Growth',
      version: 'v5.0.0',
      health: 'awaiting',
      rps: 340,
      p95: 76,
      cpu: 0.18,
      history: history(330),
      deployed: minutes(2),
   },
];

/** What the view shows besides the data. */
const state: {
   tab: TabId;
   selected: string;
   refreshing: boolean;
   /** The action waiting for confirmation, on the selected service. */
   confirm: 'approve' | 'rollback' | null;
   note: string;
   updated: number;
} = { tab: 'all', selected: 'api', refreshing: false, confirm: null, note: '', updated: now };

/** The services the active tab shows. */
function visible(): Service[] {
   if (state.tab === 'attention') return services.filter(s => s.health !== 'healthy');
   if (state.tab === 'failed') return services.filter(s => s.health === 'failed');
   return services;
}

/** `42m ago`, `3h ago`. */
function ago(at: number): string {
   const m = Math.max(0, Math.round((Date.now() - at) / 60_000));
   if (m < 1) return 'just now';
   if (m < 60) return `${m}m ago`;
   return `${Math.round(m / 60)}h ago`;
}

/** One table row of a service. */
function row(s: Service): TableRow {
   const health = HEALTH[s.health];
   return {
      id: s.id,
      menu: ['restart', 'rollback'],
      cells: {
         name: { text: s.name, dot: health.tone },
         health: { badge: { text: health.label, tone: health.tone } },
         version: s.version,
         rps: s.rps.toLocaleString('en-US'),
         p95: [{ t: `${s.p95} ms`, s: s.p95 > 500 ? 'warning' : '' }],
         trend: { spark: { values: s.history, tone: health.tone } },
         cpu: { meter: { value: s.cpu, thresholds: { warn: 0.7, bad: 0.9 } } },
         act:
            s.health !== 'awaiting'
               ? ''
               : s.id === state.selected
                 ? { button: { text: 'Approve', act: 'approve', variant: 'primary', keys: ['a'] } }
                 : { button: { text: 'Approve', act: 'approve' } },
      },
   };
}

/** The view, rebuilt from the data on every change. */
function view() {
   const rows = visible();
   const current = services.find(s => s.id === state.selected);
   const awaiting = services.filter(s => s.health === 'awaiting').length;
   const unhealthy = services.filter(s => s.health === 'degraded' || s.health === 'failed').length;
   const rps = services.reduce((sum, s) => sum + s.rps, 0);
   const p95 = Math.max(...services.map(s => s.p95));
   return (
      <col gap="md">
         <card
            key="head"
            icon="server"
            head="Production services"
            meta={`${services.length} services · updated ${ago(state.updated)}`}
            end={
               <row gap="sm" align="center">
                  <tabs
                     key="tabs"
                     variant="segmented"
                     items={TABS.map(t => ({ id: t.id, label: t.label }))}
                     active={state.tab}
                     onSelect={ev => pickTab(ev.item)}
                  />
                  <button
                     key="refresh"
                     icon="redo"
                     keys={['r']}
                     busy={state.refreshing}
                     onClick={() => refresh()}
                  >
                     Refresh
                  </button>
               </row>
            }
         >
            <stats
               key="stats"
               items={[
                  { label: 'Requests / s', value: rps.toLocaleString('en-US'), sub: 'all regions' },
                  {
                     label: 'Worst p95',
                     value: `${p95} ms`,
                     tone: p95 > 500 ? 'warning' : 'neutral',
                  },
                  {
                     label: 'Unhealthy',
                     value: String(unhealthy),
                     tone: unhealthy > 0 ? 'error' : 'success',
                  },
                  { label: 'Awaiting approval', value: String(awaiting), sub: 'deploys' },
               ]}
            />
            <table
               key="services"
               selectable
               selected={state.selected}
               empty="Nothing failed. All services are serving traffic."
               cols={[
                  { id: 'name', head: 'Service', grow: 2 },
                  { id: 'health', head: 'Health' },
                  { id: 'version', head: 'Version', mono: true },
                  { id: 'rps', head: 'Req/s', align: 'end', mono: true },
                  { id: 'p95', head: 'p95', align: 'end', mono: true },
                  { id: 'trend', head: 'Trend', grow: 1 },
                  { id: 'cpu', head: 'CPU' },
                  { id: 'act', head: '' },
               ]}
               rows={rows.map(row)}
               onSelect={ev => select(ev.item)}
               onActivate={ev => activate(ev.item)}
               onAction={{
                  approve: ev => askApprove(ev.item ?? ''),
                  restart: ev => restart(ev.item ?? ''),
                  rollback: ev => askRollback(ev.item ?? ''),
               }}
            />
         </card>
         {current && (
            <card key="detail" icon="activity" head={current.name} meta={current.region}>
               <kv
                  key="kv"
                  items={[
                     {
                        k: 'Health',
                        v: [{ t: HEALTH[current.health].label, s: HEALTH[current.health].tone }],
                     },
                     { k: 'Version', v: [{ t: current.version, s: 'code' }] },
                     { k: 'Deployed', v: ago(current.deployed) },
                     { k: 'Owner', v: current.owner },
                     { k: 'Throughput', v: [{ t: `${current.rps} req/s`, s: 'num' }] },
                     { k: 'CPU', v: [{ t: `${Math.round(current.cpu * 100)}%`, s: 'num' }] },
                  ]}
               />
               {state.confirm !== null ? (
                  <card
                     key="confirm"
                     tone={state.confirm === 'rollback' ? 'error' : 'accent'}
                     end={
                        <row gap="sm">
                           <button key="cancel" variant="quiet" keys={['esc']} onClick={cancel}>
                              Cancel
                           </button>
                           <button
                              key="go"
                              variant={state.confirm === 'rollback' ? 'danger' : 'primary'}
                              keys={['enter']}
                              onClick={confirm}
                           >
                              {state.confirm === 'rollback' ? 'Roll back' : 'Approve'}
                           </button>
                        </row>
                     }
                     head={
                        state.confirm === 'rollback'
                           ? `Roll ${current.name} back to the previous release?`
                           : `Ship ${current.name} ${current.version} to production?`
                     }
                  >
                     <text key="q">
                        {span(
                           state.confirm === 'rollback'
                              ? 'Live traffic moves at once.'
                              : 'The rollout starts at once and cannot be paused.',
                           'muted'
                        )}
                     </text>
                  </card>
               ) : (
                  <row key="actions" gap="sm" align="center">
                     <button
                        key="restart"
                        icon="repeat"
                        keys={['s']}
                        onClick={() => restart(current.id)}
                     >
                        Restart
                     </button>
                     <button
                        key="rollback"
                        icon="undo"
                        variant="danger"
                        keys={['x']}
                        onClick={() => askRollback(current.id)}
                     >
                        Roll back
                     </button>
                     {state.note !== '' && <text key="note">{span(state.note, 'muted')}</text>}
                  </row>
               )}
            </card>
         )}
      </col>
   );
}

let render = (): void => {};

function pickTab(id: string): void {
   const tab = TABS.find(t => t.id === id);
   if (!tab) return;
   state.tab = tab.id;
   const shown = visible();
   if (!shown.some(s => s.id === state.selected) && shown[0]) state.selected = shown[0].id;
   render();
}

function select(id: string): void {
   state.selected = id;
   state.confirm = null;
   render();
}

function move(by: number): void {
   const shown = visible();
   const at = shown.findIndex(s => s.id === state.selected);
   const next = shown[Math.min(shown.length - 1, Math.max(0, at + by))];
   if (next) select(next.id);
}

function activate(id: string): void {
   const s = services.find(x => x.id === id);
   if (s?.health === 'awaiting') askApprove(id);
   else select(id);
}

function approve(id: string): void {
   const s = services.find(x => x.id === id);
   if (!s || s.health !== 'awaiting') return;
   s.health = 'healthy';
   s.deployed = Date.now();
   state.note = `${s.name} ${s.version} approved and rolling out.`;
   render();
}

function restart(id: string): void {
   const s = services.find(x => x.id === id);
   if (!s) return;
   s.deployed = Date.now();
   state.note = `Restarting ${s.name}…`;
   render();
}

function askRollback(id: string): void {
   state.selected = id;
   state.confirm = 'rollback';
   render();
}

function askApprove(id: string): void {
   if (services.find(x => x.id === id)?.health !== 'awaiting') return;
   state.selected = id;
   state.confirm = 'approve';
   render();
}

function confirm(): void {
   if (state.confirm === 'rollback') rollback(state.selected);
   else if (state.confirm === 'approve') {
      state.confirm = null;
      approve(state.selected);
   }
}

function cancel(): void {
   state.confirm = null;
   render();
}

function rollback(id: string): void {
   const s = services.find(x => x.id === id);
   state.confirm = null;
   if (s) {
      const [major, minor, patch] = s.version.slice(1).split('.').map(Number);
      s.version = `v${major}.${minor}.${Math.max(0, (patch ?? 1) - 1)}`;
      s.health = 'healthy';
      s.deployed = Date.now();
      state.note = `${s.name} rolled back to ${s.version}.`;
   }
   render();
}

/** One tick of live numbers: traffic and latency wander, the trend scrolls. */
function tick(): void {
   for (const s of services) {
      s.rps = Math.max(1, Math.round(s.rps * (0.94 + Math.random() * 0.12)));
      s.p95 = Math.max(20, Math.round(s.p95 * (0.95 + Math.random() * 0.1)));
      s.cpu = Math.min(0.99, Math.max(0.05, s.cpu + (Math.random() - 0.5) * 0.06));
      s.history.push(s.rps);
      s.history.shift();
   }
   state.updated = Date.now();
}

function refresh(): void {
   if (state.refreshing) return;
   state.refreshing = true;
   render();
   setTimeout(() => {
      tick();
      state.refreshing = false;
      render();
   }, 600);
}

/** Applies one key; false when it quits. */
function key(k: Key): boolean {
   if (k.ctrl && k.name === 'c') return false;
   if (k.name === 'escape') {
      if (state.confirm === null) return false;
      cancel();
   } else if (k.name === 'q') return false;
   else if (k.name === 'up' || k.name === 'k') move(-1);
   else if (k.name === 'down' || k.name === 'j') move(1);
   else if (k.name === 'enter') {
      if (state.confirm === null) activate(state.selected);
      else confirm();
   } else if (k.name === 'a') askApprove(state.selected);
   else if (k.name === 'r') refresh();
   else if (k.name === 's') restart(state.selected);
   else if (k.name === 'x') askRollback(state.selected);
   return true;
}

const session = await connect({ app: 'dashboard' });
if (!session) {
   console.log(plain(view(), process.stdout.columns ?? 100));
} else {
   const surface = session.open({ mode: 'screen', title: 'Services', font: 'sans' });
   render = () => surface.render(view());
   render();
   const timer = setInterval(() => {
      tick();
      render();
   }, 1000);
   for await (const input of session) {
      if (input.type === 'key' && !key(input.key)) break;
   }
   clearInterval(timer);
   await session.close();
}
