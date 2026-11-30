import { invoke, invokeOn, listen, errorMessage, isStale, setTarget, getTarget, targetEpoch, type Target } from './ipc';
import { notify, shareReady } from './platform';
import { useApp } from './store';
import { useUi } from './ui';
import { translate } from './i18n';
import { watchAddedMessage } from './watchFormat';
import { currentHost, isAndroid, loadLastHost, saveLastHost, useRemote } from './remote';
import { cleanPairingCode, initialTarget, looksLikePairingCode, validTarget } from './remoteLogic';
import type { Language, Settings } from './types';

/** Shows a failure as a toast; an answer of a PC that is no longer the target is not an error. */
const toastError = (e: unknown) => {
  if (!isStale(e)) useUi.getState().toast('error', errorMessage(e));
};

export const currentLang = () => useApp.getState().language;
const tr = (key: Parameters<typeof translate>[1], p?: Record<string, string | number>) => translate(currentLang(), key, p);

/**
 * Runs `load` so that bursts of requests are coalesced into at most one extra
 * run. A run belongs to the target it started on: after a switch the old run
 * ends quietly and a new request starts a fresh one.
 */
function coalesced(load: () => Promise<void>): () => Promise<void> {
  let current: { epoch: number; dirty: boolean } | null = null;
  return async () => {
    if (current && current.epoch === targetEpoch()) {
      current.dirty = true;
      return;
    }
    const mine = { epoch: targetEpoch(), dirty: false };
    current = mine;
    try {
      do {
        mine.dirty = false;
        await load();
      } while (mine.dirty && mine.epoch === targetEpoch());
    } catch (e) {
      toastError(e);
    } finally {
      if (current === mine) current = null;
    }
  };
}

/** The lists exist on this PC, or on a PC that is reachable and lets this device see them (not 'addOnly'). */
/**
 * No PC is being operated and this device has nothing of its own to show:
 * the Android app before it is paired (or after the last PC was forgotten).
 * Nothing may be asked then: the phone does not serve the PC commands.
 */
function nothingToShow(): boolean {
  return getTarget() === null && useRemote.getState().info?.canDownload === false;
}

function listsAvailable(): boolean {
  if (nothingToShow()) return false;
  const host = currentHost();
  return host === null || (host.online && host.role === 'full');
}

/** Refetches `list_packages`; bursts of `downloads:changed` are coalesced. */
export const refreshPackages = coalesced(async () => {
  if (!listsAvailable()) return;
  useApp.getState().setPackages(await invoke('list_packages'));
});

/** Refetches `list_watches` (coalescing bursts of `watches:changed`). */
export const refreshWatches = coalesced(async () => {
  if (!listsAvailable()) return;
  useApp.getState().setWatches(await invoke('list_watches'));
});

export async function refreshSettings(): Promise<void> {
  if (nothingToShow()) return;
  try {
    useApp.getState().setSettings(await invoke('get_settings'));
  } catch (e) {
    toastError(e);
  }
}

/** Runs a command and reports failures as a toast; returns whether it succeeded. */
export async function run(fn: () => Promise<unknown>): Promise<boolean> {
  try {
    await fn();
    return true;
  } catch (e) {
    toastError(e);
    return false;
  }
}

export async function saveSettings(patch: Partial<Settings>): Promise<boolean> {
  const cur = useApp.getState().settings;
  if (!cur) return false;
  try {
    const saved = await invoke('set_settings', { settings: { ...cur, ...patch } });
    useApp.getState().setSettings(saved);
    return true;
  } catch (e) {
    toastError(e);
    return false;
  }
}

/** Saves a full settings object; returns null on success or the backend's error text (nothing is saved then). */
export async function trySaveSettings(settings: Settings): Promise<string | null> {
  try {
    useApp.getState().setSettings(await invoke('set_settings', { settings }));
    return null;
  } catch (e) {
    return errorMessage(e);
  }
}

/** Logs out and shows the login dialog (whether or not the backend emits `account:changed`). */
export async function logout(): Promise<void> {
  if (getTarget() !== null) return; // login and logout are only possible on the PC itself
  if (!(await run(() => invoke('logout')))) return;
  const a = await invoke('get_account').catch(() => null);
  if (a) useApp.getState().setAccount(a);
  if (!a || !a.loggedIn) useUi.getState().openLogin();
}

// ------------------------------------------------------------------ language

const LANG_KEY = 'mydl.lang';
function storedLanguage(): Language | null {
  try {
    const v = localStorage.getItem(LANG_KEY);
    return v === 'ja' || v === 'en' ? v : null;
  } catch {
    return null;
  }
}
function guessLanguage(): Language {
  const q = typeof location !== 'undefined' ? new URLSearchParams(location.search).get('lang') : null;
  if (q === 'en' || q === 'ja') return q;
  return storedLanguage() ?? (typeof navigator !== 'undefined' && /^en/i.test(navigator.language) ? 'en' : 'ja');
}

/** Changes the language of this device's screen (and this PC's own settings when it has them). */
export async function setUiLanguage(language: Language): Promise<void> {
  try {
    localStorage.setItem(LANG_KEY, language);
  } catch {
    /* storage may be blocked */
  }
  useApp.getState().setLanguage(language);
  if (getTarget() === null && useApp.getState().settings) await saveSettings({ language });
}

// ------------------------------------------------------------ remote targets

export async function refreshHosts(): Promise<void> {
  try {
    const hosts = await invoke('list_hosts');
    const prev = useRemote.getState().hosts;
    useRemote.setState({ hosts });
    const info = useRemote.getState().info;
    const canDownload = info?.canDownload !== false;
    const target = getTarget();
    const fixed = validTarget(target, canDownload, hosts, loadLastHost());
    if (fixed !== target) {
      await switchTarget(fixed);
      return;
    }
    if (target !== null) {
      const was = prev?.find((h) => h.id === target);
      const now = hosts.find((h) => h.id === target);
      // the PC came back (or its role changed): load what the screens need
      if (now && (!was || (!was.online && now.online) || was.role !== now.role)) void loadTargetData();
    }
  } catch (e) {
    toastError(e);
  }
}

async function loadHostInfo(): Promise<void> {
  const id = getTarget();
  if (id === null) return;
  const info = await invoke('get_host_info');
  useRemote.setState((s) => ({ hostInfo: { ...s.hostInfo, [id]: info } }));
}

/** Loads what the screens of the current target show. An 'addOnly' or offline PC has nothing to load. */
export async function loadTargetData(): Promise<void> {
  if (nothingToShow()) return;
  const host = currentHost();
  if (host && host.role === 'addOnly') {
    await loadHostInfo().catch(toastError);
    return;
  }
  if (host && !host.online) return;
  const app = useApp.getState();
  const remote = host !== null;
  await Promise.all([
    refreshSettings(),
    invoke('get_account')
      .then((a) => {
        app.setAccount(a);
        // only this PC's own login can be done here
        if (!a.loggedIn && !remote && !isAndroid()) useUi.getState().openLogin();
      })
      .catch(toastError),
    refreshPackages(),
    refreshWatches(),
    invoke('get_api_status')
      .then((st) => {
        // an `api:status` event that arrived meanwhile is newer than this answer
        if (!useApp.getState().apiStatus) useApp.getState().setApiStatus(st);
      })
      .catch(() => {}),
    remote ? loadHostInfo().catch(() => {}) : Promise.resolve(),
  ]);
}

/** Tells the backend which PC the screens operate, so only its events are forwarded (null: this PC). */
async function attach(hostId: Target): Promise<void> {
  try {
    await invoke('remote_attach', { hostId });
  } catch (e) {
    toastError(e);
  }
}

/**
 * Makes `id` (a host id, or null for this PC) the PC every screen shows and
 * operates. Pending answers of the previous target are dropped by the
 * transport; what was loaded from it is cleared before the new data arrives.
 */
export async function switchTarget(id: Target): Promise<void> {
  if (id === getTarget()) return;
  await setTarget(id);
  await attach(id);
  useApp.getState().resetTarget();
  useUi.getState().closeAll();
  useRemote.setState({ target: id, epoch: targetEpoch() });
  const host = currentHost();
  const ui = useUi.getState();
  if (id !== null) saveLastHost(id);
  if (host?.role === 'addOnly' || isAndroid()) {
    if (ui.route === 'files') ui.setRoute('downloads');
  }
  await loadTargetData();
}

/** Sends links to a PC without switching to it (the add dialog's "send to"). Toasts the outcome. */
export async function sendLinks(dest: Target, args: { text: string; destDir: string | null; packageName: string | null; sourceUrl: string | null }): Promise<boolean> {
  const hosts = useRemote.getState().hosts;
  const name = dest === null ? '' : (hosts?.find((h) => h.id === dest)?.name ?? '');
  try {
    const r = await invokeOn(dest, 'add_links_text', args);
    const toast = useUi.getState().toast;
    if (r.deferred) toast('info', tr('remote.toast.deferred', { name }));
    else toast('success', tr('remote.toast.sent', { name: name || tr('remote.thisPc'), n: r.queued, skipped: r.skipped }));
    void refreshHosts();
    // a PC this device may only add links to has no list to refresh
    const h = hosts?.find((x) => x.id === dest);
    if (dest === getTarget() && (!h || (h.online && h.role === 'full'))) void refreshPackages();
    return true;
  } catch (e) {
    useUi.getState().toast('error', errorMessage(e));
    return false;
  }
}

/** Clears the "links could not be delivered" notice of a PC. */
export async function dismissPendingError(hostId: string): Promise<void> {
  await run(() => invoke('dismiss_pending_error', { hostId }));
  await refreshHosts();
}

export interface CodeInfo {
  hostName: string;
  role: 'full' | 'addOnly';
  expiresAt: number;
}

/** Reads a pasted code without using it: what it pairs with, or the text to show (malformed, expired). */
export async function inspectCode(code: string): Promise<{ info: CodeInfo } | { error: string }> {
  const clean = cleanPairingCode(code);
  if (!looksLikePairingCode(clean)) return { error: tr('remote.pair.badCode') };
  try {
    const r = await invoke('inspect_pairing_code', { code: clean });
    return { info: { hostName: r.hostName, role: r.role, expiresAt: r.expiresAt } };
  } catch (e) {
    return { error: errorMessage(e) };
  }
}

/**
 * Pairs with the PC that showed `code`. Resolves to null on success, else the
 * text to show. The code is a secret: it is never logged or put into texts.
 */
export async function pairWithHost(code: string, name: string): Promise<string | null> {
  const clean = cleanPairingCode(code);
  if (!looksLikePairingCode(clean)) return tr('remote.pair.badCode');
  try {
    const host = await invoke('pair_with_host', { code: clean, name: name.trim() });
    await refreshHosts();
    useUi.getState().toast('success', tr('remote.pair.done', { name: host.name }));
    if (isAndroid() || getTarget() === null) {
      if (isAndroid()) await switchTarget(host.id);
    }
    return null;
  } catch (e) {
    return errorMessage(e);
  }
}

// ---------------------------------------------------------------------- init

/** Loads initial state and subscribes to backend events. Returns the cleanup function. */
export async function initApp(): Promise<() => void> {
  const offs: (() => void)[] = [];

  // what this build is, and which PCs it can operate
  const info = await invoke('get_app_info').catch(() => ({ version: '', platform: 'desktop' as const, canDownload: true }));
  // this PC's own settings decide the language on desktop (Japanese until they load); the phone has none
  if (!info.canDownload) useApp.getState().setLanguage(guessLanguage());
  const hosts = await invoke('list_hosts').catch(() => []);
  useRemote.setState({ info, hosts });
  invoke('get_remote_status')
    .then((status) => useRemote.setState((s) => (s.status ? s : { status })))
    .catch(() => {});

  const first = initialTarget(info.canDownload, hosts, loadLastHost());

  offs.push(
    await listen('downloads:progress', (ev) => useApp.getState().applyProgress(ev)),
    await listen('downloads:changed', () => void refreshPackages()),
    await listen('extract:progress', (ev) => useApp.getState().applyExtract(ev)),
    await listen('downloads:package-completed', (ev) => {
      const host = currentHost();
      useUi.getState().toast('success', (host ? `${host.name}: ` : '') + tr('notify.completed.body', { name: ev.name }));
      if (!host && useApp.getState().settings?.notifyOnComplete) void notify(tr('notify.completed.title'), ev.name);
    }),
    await listen('clipboard:links', (ev) => useUi.getState().openAddLinks(ev.text, true)),
    await listen('account:changed', (a) => {
      useApp.getState().setAccount(a);
      if (getTarget() !== null) return;
      if (a.loggedIn) useUi.getState().closeLogin();
      else if (!useUi.getState().login.open) useUi.getState().openLogin();
    }),
    await listen('watches:changed', () => void refreshWatches()),
    await listen('watches:added', (ev) => {
      useUi.getState().toast('info', watchAddedMessage(ev, (k, p) => tr(k, p)));
      void refreshPackages();
    }),
    await listen('api:status', (st) => useApp.getState().setApiStatus(st)),
    await listen('auth:required', (ev) => {
      if (getTarget() !== null) useUi.getState().toast('error', tr('remote.needsLogin', { name: currentHost()?.name ?? '' }));
      else useUi.getState().openLogin(ev.message, useApp.getState().account?.email ?? null);
    }),
    // about this device itself: never taken from the PC being operated
    await listen('remote:status', (status) => useRemote.setState({ status })),
    await listen('remote:hosts', () => void refreshHosts()),
    await listen('remote:links-added', (ev) => {
      useUi.getState().toast('success', tr('remote.toast.received', { from: ev.from, n: ev.queued, skipped: ev.skipped }));
      if (getTarget() === null) void refreshPackages();
    }),
    await listen('share:received', (ev) => {
      useUi.getState().setRoute('downloads');
      useUi.getState().openAddLinks(ev.text, false, loadLastHost());
    }),
  );
  // Text that started the app (a share while it was closed) waits for the listener above.
  if (info.platform === 'android') void shareReady();

  if (first !== null) {
    await setTarget(first);
    await attach(first);
    useRemote.setState({ target: first, epoch: targetEpoch() });
  }
  await loadTargetData();

  const timer = setInterval(() => {
    if (useApp.getState().account?.loggedIn) void invoke('refresh_account').then((a) => useApp.getState().setAccount(a)).catch(() => {});
  }, 10 * 60_000);
  offs.push(() => clearInterval(timer));
  return () => offs.forEach((f) => f());
}
