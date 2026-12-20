import { proxy } from 'valtio';
import { frontendReady, invoke, listen } from '../ipc';
import { setLanguage, t } from '../lib/i18n.js';
import { pollVisible } from '../lib/poll-visible';

type Traffic = { up: number; down: number };
type ConnectionTotals = { uploadTotal: number; downloadTotal: number; activeCount: number };
type TrafficOverview = ConnectionTotals & { history: Traffic[]; memory: number; requestCount: number };

export type PageId = 'home' | 'proxies' | 'profiles' | 'connections' | 'rules' | 'logs' | 'whitelist' | 'settings';

const PAGES: PageId[] = ['home', 'proxies', 'profiles', 'connections', 'rules', 'logs', 'whitelist', 'settings'];
// The macOS shell still names pages as its launch arguments always have.
const LEGACY_PAGES: Record<string, PageId> = { dashboard: 'home', activity: 'connections', tools: 'settings' };

export const app = proxy({
  version: '',
  language: 'en',
  page: 'home' as PageId,
  status: null as any,
  connectedAt: null as number | null,
  profiles: [] as any[],
  groups: [] as any[],
  whitelist: { enabled: false, entries: [] as any[] },
  traffic: { up: 0, down: 0 },
  history: [] as Traffic[],
  memory: 0,
  totals: null as ConnectionTotals | null,
  requestCount: 0,
  lan: null as any,
  exitIp: null as any,
  exitIpLoading: false,
  busy: {} as Record<string, boolean>,
  notices: [] as { id: number; kind: 'error' | 'info' | 'success'; title: string; detail: string }[],
});

/** `t()` reads a module-level table, so a language change re-keys the tree (see main.tsx) to redraw every string. */
export function applyLanguage(code: string) {
  setLanguage(code);
  app.language = code;
}

let noticeId = 0;

export function notify(title: unknown, detail = '', kind: 'error' | 'info' | 'success' = 'error') {
  app.notices.push({ id: ++noticeId, kind, title: String(title), detail });
}

export const dismissNotice = (id: number) => {
  app.notices = app.notices.filter((notice) => notice.id !== id);
};

export async function act<T = any>(key: string, command: string, args?: Record<string, unknown>): Promise<T | undefined> {
  app.busy[key] = true;
  try {
    return await invoke<T>(command, args);
  } catch (e) {
    notify(e);
    return undefined;
  } finally {
    delete app.busy[key];
  }
}

// The groups the core reports after a test come back without delays, so the last results are kept here.
const delays = new Map<string, number>();

const withDelays = (group: any) => ({
  ...group,
  nodes: group.nodes.map((node: any) => ({ ...node, delay: delays.get(node.name) ?? node.delay ?? null })),
});

/** A group listed as a node has no delay of its own, so it shows the delay of the node it currently routes to. */
export function resolvedDelay(node: { name: string; delay?: number | null }, groups: readonly any[] = app.groups) {
  let { name, delay } = node;
  const seen = new Set<string>();
  while (delay == null && !seen.has(name)) {
    seen.add(name);
    const group = groups.find((g) => g.name === name);
    if (!group?.now) break;
    name = group.now;
    delay = group.nodes.find((n: any) => n.name === name)?.delay;
  }
  return delay ?? null;
}

export const rankDelay = (delay: number | null) => (delay ? delay : delay === 0 ? 1e9 : 1e8);

export const isTestingNode = (name: string, busy: Record<string, boolean> = app.busy) => !!busy[`node:${name}`];

const DELAY_CONCURRENCY = 6;

export async function testDelay(name: string) {
  const group = app.groups.find((g) => g.name === name);
  const targets = (group?.nodes ?? [])
    .map((node: any) => node.name as string)
    .filter((nodeName: string) => !app.busy[`node:${nodeName}`]);
  if (app.busy[`delay:${name}`] || targets.length === 0) return;
  const profileId = app.status?.profileId;
  app.busy[`delay:${name}`] = true;
  for (const nodeName of targets) app.busy[`node:${nodeName}`] = true;
  const queue = [...targets];
  const worker = async () => {
    for (let nodeName = queue.shift(); nodeName; nodeName = queue.shift()) {
      try {
        const delay = await invoke<number>('test_node_delay', { node: nodeName });
        if (app.status?.profileId !== profileId) return;
        delays.set(nodeName, delay);
        app.groups = app.groups.map(withDelays);
      } catch {
        if (app.status?.profileId === profileId) {
          delays.set(nodeName, 0);
          app.groups = app.groups.map(withDelays);
        }
      } finally {
        delete app.busy[`node:${nodeName}`];
      }
    }
  };
  try {
    await Promise.all(Array.from({ length: Math.min(DELAY_CONCURRENCY, queue.length) }, worker));
  } finally {
    for (const nodeName of targets) delete app.busy[`node:${nodeName}`];
    delete app.busy[`delay:${name}`];
  }
}

export async function testNode(name: string) {
  if (isTestingNode(name)) return;
  const delay = await act<number>(`node:${name}`, 'test_node_delay', { node: name });
  if (delay === undefined) return;
  delays.set(name, delay);
  app.groups = app.groups.map(withDelays);
}

let groupsRequest = 0;
async function loadGroups() {
  const request = ++groupsRequest;
  if (app.status?.engine.state !== 'running') {
    delays.clear();
  }
  const groups = await invoke<any[]>('groups');
  if (request === groupsRequest) app.groups = groups.map(withDelays);
}

const loaders = {
  status: async () => (app.status = await invoke('status')),
  profiles: async () => (app.profiles = await invoke('profiles')),
  groups: loadGroups,
  whitelist: async () => (app.whitelist = await invoke('whitelist')),
};

export async function refresh(kind: keyof typeof loaders) {
  try {
    await loaders[kind]();
  } catch (e) {
    notify(e);
  }
}

let exitIpRequest = 0;

// Right after a start the engine may still be loading its nodes, so a failed lookup is retried a few times.
export async function refreshExitIp(attempt = 0) {
  const request = ++exitIpRequest;
  app.exitIpLoading = true;
  app.exitIp = null;
  let result = null;
  try {
    result = await invoke('exit_ip');
  } catch {
    result = null;
  }
  if (request !== exitIpRequest) return;
  app.exitIp = result;
  app.exitIpLoading = false;
  if (!result && attempt < 3 && app.status?.engine.state === 'running') {
    setTimeout(() => request === exitIpRequest && refreshExitIp(attempt + 1), 3000);
  }
}

let routeKey = '';
let routeRevision = 0;

async function refreshStatus() {
  await refresh('status');
  const s = app.status;
  if (!s) return;
  const engine = s.engine.state;
  if (engine !== 'running') {
    app.connectedAt = null;
    if (app.history.length || app.totals) Object.assign(app, idle);
  } else {
    app.connectedAt ??= Date.now();
  }
  const key = [engine, s.currentNode, s.mode, s.profileId, s.routeMode].join('|');
  if (key === routeKey) return;
  if (routeKey.split('|')[3] !== s.profileId) delays.clear();
  routeKey = key;
  routeRevision++;
  refresh('groups');
  if (engine === 'running' || engine === 'stopped') refreshExitIp();
}

const idle = { traffic: { up: 0, down: 0 }, history: [], memory: 0, totals: null, requestCount: 0 };
async function pollTraffic() {
  if (!isRunning(app.status)) return;
  const revision = routeRevision;
  const { history, memory, requestCount, ...totals } = await invoke<TrafficOverview>('traffic_overview');
  if (document.hidden || revision !== routeRevision || !isRunning(app.status)) return;
  const last = app.history;
  if (history.length !== last.length || history.some(({ up, down }, i) => up !== last[i].up || down !== last[i].down)) {
    app.history = history;
    app.traffic = history.at(-1) ?? idle.traffic;
  }
  app.memory = memory;
  app.requestCount = requestCount;
  if (totals.uploadTotal !== app.totals?.uploadTotal || totals.downloadTotal !== app.totals?.downloadTotal ||
      totals.activeCount !== app.totals?.activeCount) {
    app.totals = totals;
  }
}

async function pollLan() {
  const lan = await invoke('intranet_ip').catch(() => null);
  if (!document.hidden) app.lan = lan;
}

function explainLaunch(notice: any) {
  if (!notice) return;
  if (notice.cleared && notice.profileName) {
    const profile = app.profiles.find((p) => p.name === notice.profileName);
    const name = profile?.kind === 'links' ? t('profiles.links') : notice.profileName;
    notify(t('launch.crashed'), t('launch.cleared', { name }), 'info');
  } else {
    notify(t('launch.unfinished'), t('launch.skipped'), 'info');
  }
}

export const isRunning = (status: any) => status?.engine.state === 'running';

export async function toggleEngine() {
  const state = app.status?.engine.state;
  if (state === 'starting') return;
  await act('engine', state === 'running' ? 'stop' : 'start');
}

export const setMode = (mode: string) => act('mode', 'set_mode', { mode });
export const setRouteMode = (routeMode: string) => act('route', 'set_route_mode', { routeMode });

export async function toggleRoute(routeMode: string, enabled: boolean) {
  if (app.busy.route || app.busy.engine) return;
  app.busy.route = true;
  try {
    if (!enabled) {
      if (isRunning(app.status) && app.status.routeMode === routeMode) await toggleEngine();
      return;
    }
    await invoke('set_route_mode', { routeMode });
    await refreshStatus();
    if (app.status?.routeMode === routeMode && !isRunning(app.status)) await toggleEngine();
  } catch (error) {
    notify(error);
  } finally {
    delete app.busy.route;
  }
}

export async function init() {
  await listen('core-change', ({ payload }) => {
    if (payload === 'status') return refreshStatus();
    refresh(payload);
    if (payload === 'groups') refreshStatus();
    if (payload === 'profiles') refresh('groups');
  });
  await listen('shell-error', ({ payload }) => notify(payload));
  await listen('navigate', ({ payload }) => {
    const page = LEGACY_PAGES[payload] ?? payload;
    if (PAGES.includes(page)) app.page = page;
  });
  await frontendReady();
  await Promise.all([refreshStatus(), refresh('profiles'), refresh('whitelist')]);
  explainLaunch(await invoke('launch_notice'));
  pollVisible(pollTraffic);
  pollVisible(pollLan, 10_000);
}
