// Settings in chrome.storage.local (never sync). The token lives only here: it is not logged,
// not put in a URL, and not copied anywhere else.
import { DEFAULT_PORT, normalizeTargets, parsePort } from './core.js';

const KEYS = ['port', 'token', 'clientId', 'defaultTarget', 'targets'];

/** @returns {Promise<{port:number, token:string|null, clientId:string|null, defaultTarget:string|null, targets:Array}>} */
export async function load() {
  const v = await chrome.storage.local.get(KEYS);
  return {
    port: parsePort(v.port) ?? DEFAULT_PORT,
    token: typeof v.token === 'string' && v.token ? v.token : null,
    clientId: typeof v.clientId === 'string' ? v.clientId : null,
    defaultTarget: typeof v.defaultTarget === 'string' ? v.defaultTarget : null,
    targets: normalizeTargets(v.targets),
  };
}

export function save(patch) {
  return chrome.storage.local.set(patch);
}

/** Forgets the pairing on this side (the app keeps listing the extension until the owner removes it there). */
export function forget() {
  return chrome.storage.local.remove(['token', 'clientId', 'targets', 'defaultTarget']);
}

export function onChanged(fn) {
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area === 'local') fn(Object.keys(changes));
  });
}

export function t(key, subs) {
  return chrome.i18n.getMessage(key, subs) || key;
}
