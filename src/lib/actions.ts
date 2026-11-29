import { invoke, listen, errorMessage } from './ipc';
import { notify } from './platform';
import { useApp } from './store';
import { useUi } from './ui';
import { translate } from './i18n';
import { watchAddedMessage } from './watchFormat';

const toastError = (e: unknown) => useUi.getState().toast('error', errorMessage(e));

export const currentLang = () => useApp.getState().settings?.language ?? 'ja';

let inflight = false;
let dirty = false;
/** Refetches `list_packages`; bursts of `downloads:changed` are coalesced. */
export async function refreshPackages(): Promise<void> {
  if (inflight) {
    dirty = true;
    return;
  }
  inflight = true;
  try {
    do {
      dirty = false;
      useApp.getState().setPackages(await invoke('list_packages'));
    } while (dirty);
  } catch (e) {
    toastError(e);
  } finally {
    inflight = false;
  }
}

let wInflight = false;
let wDirty = false;
/** Refetches `list_watches` (coalescing bursts of `watches:changed`). */
export async function refreshWatches(): Promise<void> {
  if (wInflight) {
    wDirty = true;
    return;
  }
  wInflight = true;
  try {
    do {
      wDirty = false;
      useApp.getState().setWatches(await invoke('list_watches'));
    } while (wDirty);
  } catch (e) {
    toastError(e);
  } finally {
    wInflight = false;
  }
}

export async function refreshSettings(): Promise<void> {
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

export async function saveSettings(patch: Partial<import('./types').Settings>): Promise<boolean> {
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
export async function trySaveSettings(settings: import('./types').Settings): Promise<string | null> {
  try {
    useApp.getState().setSettings(await invoke('set_settings', { settings }));
    return null;
  } catch (e) {
    return errorMessage(e);
  }
}

/** Logs out and shows the login dialog (whether or not the backend emits `account:changed`). */
export async function logout(): Promise<void> {
  if (!(await run(() => invoke('logout')))) return;
  const a = await invoke('get_account').catch(() => null);
  if (a) useApp.getState().setAccount(a);
  if (!a || !a.loggedIn) useUi.getState().openLogin();
}

/** Loads initial state and subscribes to backend events. Returns the cleanup function. */
export async function initApp(): Promise<() => void> {
  const app = useApp.getState();
  const ui = useUi.getState();
  const offs: (() => void)[] = [];
  const tr = (key: Parameters<typeof translate>[1], p?: Record<string, string | number>) => translate(currentLang(), key, p);

  offs.push(
    await listen('downloads:progress', (ev) => useApp.getState().applyProgress(ev)),
    await listen('downloads:changed', () => void refreshPackages()),
    await listen('extract:progress', (ev) => useApp.getState().applyExtract(ev)),
    await listen('downloads:package-completed', (ev) => {
      useUi.getState().toast('success', tr('notify.completed.body', { name: ev.name }));
      if (useApp.getState().settings?.notifyOnComplete) void notify(tr('notify.completed.title'), ev.name);
    }),
    await listen('clipboard:links', (ev) => useUi.getState().openAddLinks(ev.text, true)),
    await listen('account:changed', (a) => {
      useApp.getState().setAccount(a);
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
      useUi.getState().openLogin(ev.message, useApp.getState().account?.email ?? null);
    }),
  );

  await Promise.all([
    refreshSettings(),
    invoke('get_account')
      .then((a) => {
        app.setAccount(a);
        if (!a.loggedIn) ui.openLogin();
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
  ]);

  const timer = setInterval(() => {
    if (useApp.getState().account?.loggedIn) void invoke('refresh_account').then((a) => useApp.getState().setAccount(a)).catch(() => {});
  }, 10 * 60_000);
  offs.push(() => clearInterval(timer));
  return () => offs.forEach((f) => f());
}
