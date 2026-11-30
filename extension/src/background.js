// Background: context menus and sending. Chrome runs it as a service worker, Firefox as an event page.
import { getTargets, sendLinks } from './lib/api.js';
import {
  EndpointError,
  buildMenuModel,
  describeError,
  describeResult,
  errorCode,
  linkRequest,
  pageRequest,
  parseMenuId,
  resolveTarget,
  summarizeResult,
  targetName,
} from './lib/core.js';
import { load, onChanged, save, t } from './lib/store.js';

let lastMenuModel = [];

function notify(message) {
  try {
    chrome.notifications.create({
      type: 'basic',
      iconUrl: 'icons/icon128.png',
      title: 'myDownloader',
      message,
    });
  } catch {
    // no notification surface: nothing else to do
  }
}

// ------------------------------------------------------------------ targets and menus

/** Fetches the targets and stores them when they changed. Returns the (possibly cached) list. */
async function refreshTargets() {
  const s = await load();
  if (!s.token) {
    if (s.targets.length) await save({ targets: [] });
    return [];
  }
  try {
    const targets = await getTargets(fetch, s.port, s.token);
    if (JSON.stringify(targets) !== JSON.stringify(s.targets)) await save({ targets });
    return targets;
  } catch {
    return s.targets; // keep what we had; the click reports a real failure
  }
}

let menuChain = Promise.resolve();
/** Rebuilds the menus from the stored targets. Serialized, so ids are never created twice. */
function rebuildMenus() {
  menuChain = menuChain
    .then(async () => {
      const s = await load();
      const model = buildMenuModel(s.targets, t);
      await chrome.contextMenus.removeAll();
      for (const m of model) {
        await new Promise((resolve) => {
          chrome.contextMenus.create(m, () => {
            void chrome.runtime.lastError; // a duplicate or a refused entry must not stop the rest
            resolve();
          });
        });
      }
      lastMenuModel = model;
    })
    .catch(() => {});
  return menuChain;
}

async function refreshAll() {
  await refreshTargets();
  await rebuildMenus();
}

// ------------------------------------------------------------------ sending

async function send(request, explicitTarget) {
  const s = await load();
  if (!s.token) {
    notify(describeError('notPaired', '', t));
    try {
      await chrome.runtime.openOptionsPage();
    } catch {
      // popup-only browsers: the toolbar button opens it
    }
    return { ok: false, code: 'notPaired' };
  }
  const target = explicitTarget ?? resolveTarget(s.targets, s.defaultTarget);
  const label = targetName(s.targets, target, t('optThisPc'));
  try {
    const result = await sendLinks(fetch, s.port, s.token, { target, ...request });
    const summary = summarizeResult(result);
    notify(describeResult(summary, label, t));
    return { ok: true, summary, target };
  } catch (e) {
    const code = errorCode(e);
    notify(describeError(code, e instanceof EndpointError ? e.detail : '', t));
    if (code === 'unknownTarget') void refreshAll();
    return { ok: false, code };
  }
}

async function onMenuClick(info, tab) {
  const action = parseMenuId(info.menuItemId);
  if (!action) return { ok: false, code: 'ignored' };
  const request = action.kind === 'link' ? linkRequest(info) : pageRequest(info, tab);
  if (!request) {
    const code = action.kind === 'link' ? 'noLink' : 'noPage';
    notify(describeError(code, '', t));
    return { ok: false, code };
  }
  return send(request, action.target);
}

chrome.contextMenus.onClicked.addListener((info, tab) => {
  void onMenuClick(info, tab);
});

// ------------------------------------------------------------------ events

chrome.runtime.onInstalled.addListener(() => void refreshAll());
chrome.runtime.onStartup.addListener(() => void refreshAll());

// The pairing, the targets or the default changed (options page): the menus follow.
onChanged((keys) => {
  if (keys.some((k) => k === 'targets' || k === 'token')) void rebuildMenus();
});

// Firefox tells us when the menu is about to open: refresh the targets then. Chrome has no such event,
// so there the list is refreshed on start-up, on install and whenever the options page is used.
const menusApi = chrome.menus ?? null;
if (menusApi?.onShown) {
  menusApi.onShown.addListener(async () => {
    const before = JSON.stringify((await load()).targets);
    const after = JSON.stringify(await refreshTargets());
    if (before !== after) {
      await rebuildMenus();
      menusApi.refresh?.();
    }
  });
}

// For tests only: the service worker is not reachable from web pages, so this does not widen anything.
globalThis.mydlBackground = {
  onMenuClick,
  refreshAll,
  menuModel: () => lastMenuModel,
};
