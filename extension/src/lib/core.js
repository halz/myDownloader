// Pure logic of the extension: no browser APIs, so it runs under vitest.

export const DEFAULT_PORT = 47821;
export const MIN_PORT = 1024;
export const MAX_PORT = 65535;
export const MAX_TEXT = 16 * 1024; // the endpoint accepts 64 KiB bodies; one URL is far below this
export const LOCAL_TARGET = 'local';

/** The pairing code alphabet of the app (no 0, 1, I, O). */
const CODE_RE = /^[A-HJ-NP-Z2-9]{8}$/;

// ------------------------------------------------------------------ ports

/** Parses a port typed by the owner. Returns the number, or null when it is not 1024-65535. */
export function parsePort(value) {
  const s = String(value ?? '').trim();
  if (!/^\d{1,5}$/.test(s)) return null;
  const n = Number(s);
  return n >= MIN_PORT && n <= MAX_PORT ? n : null;
}

/** Base URL of the endpoint. Always the loopback address, never anything else. */
export function baseUrl(port) {
  const p = parsePort(port);
  if (p === null) throw new RangeError('invalid port');
  return `http://127.0.0.1:${p}`;
}

// ------------------------------------------------------------------ pairing

/** Normalizes the code the owner typed (spaces, hyphens, lower case). Returns null if it cannot be a code. */
export function normalizeCode(input) {
  const s = String(input ?? '').replace(/[\s-]+/g, '').toUpperCase();
  return CODE_RE.test(s) ? s : null;
}

/** The name sent at pairing: "Chrome", "Edge", "Firefox", ... */
export function browserName(userAgent) {
  const ua = String(userAgent ?? '');
  if (/Firefox\//.test(ua)) return 'Firefox';
  if (/Edg\//.test(ua)) return 'Edge';
  if (/OPR\//.test(ua)) return 'Opera';
  if (/Vivaldi\//.test(ua)) return 'Vivaldi';
  if (/Brave\//.test(ua)) return 'Brave';
  if (/Chrome\//.test(ua)) return 'Chrome';
  return 'Browser';
}

// ------------------------------------------------------------------ URLs and links

/** An http(s) URL of sensible size without credentials, normalized; null otherwise. */
export function cleanHttpUrl(value) {
  if (typeof value !== 'string') return null;
  const s = value.trim();
  if (!s || s.length > 4096) return null;
  let u;
  try {
    u = new URL(s);
  } catch {
    return null;
  }
  if (u.protocol !== 'http:' && u.protocol !== 'https:') return null;
  if (u.username || u.password) return null;
  return u.href;
}

/**
 * What the "send this link" entry sends: the link as the text, the page it was on as the source.
 * Returns null when there is no usable link.
 */
export function linkRequest(info) {
  const url = cleanHttpUrl(info?.linkUrl);
  if (!url) return null;
  return { text: url, sourceUrl: cleanHttpUrl(info?.pageUrl) };
}

/**
 * What the "send this page's links" entry sends: the page URL as the text, so the app reads the page as
 * it does a pasted page URL. Returns null for pages that are not web pages.
 */
export function pageRequest(info, tab) {
  const url = cleanHttpUrl(info?.pageUrl) ?? cleanHttpUrl(tab?.url);
  if (!url) return null;
  return { text: url, sourceUrl: null };
}

// ------------------------------------------------------------------ targets

/**
 * The target list from the endpoint, validated. Unknown shapes are dropped; "local" always comes first;
 * a missing "local" is not invented (the endpoint always sends it).
 */
export function normalizeTargets(raw) {
  if (!Array.isArray(raw)) return [];
  const out = [];
  const seen = new Set();
  for (const t of raw) {
    if (!t || typeof t !== 'object') continue;
    const id = typeof t.id === 'string' ? t.id : '';
    if (!id || id.length > 128 || seen.has(id)) continue;
    seen.add(id);
    const name = typeof t.name === 'string' && t.name.trim() ? t.name.trim().slice(0, 80) : id;
    const target = { id, name, online: t.online === true };
    if (typeof t.role === 'string') target.role = t.role;
    out.push(target);
  }
  out.sort((a, b) => (a.id === LOCAL_TARGET ? -1 : 0) - (b.id === LOCAL_TARGET ? -1 : 0));
  return out;
}

/** The target to send to: the owner's default if it still exists, else this PC. */
export function resolveTarget(targets, defaultId) {
  if (defaultId && targets.some((t) => t.id === defaultId)) return defaultId;
  return LOCAL_TARGET;
}

/** The name to show for a target id. */
export function targetName(targets, id, thisPc = id) {
  return targets.find((t) => t.id === id)?.name ?? (id === LOCAL_TARGET ? thisPc : id);
}

// ------------------------------------------------------------------ menus

/** Escapes what a menu title would otherwise interpret ("%s" in Chrome, "&" mnemonics in Firefox/Linux). */
export function menuText(s) {
  return String(s).replace(/%/g, '%%').replace(/&/g, '&&');
}

export const MENU = {
  link: 'send-link',
  linkTo: 'send-link-to',
  page: 'send-page',
  pageTo: 'send-page-to',
};

/**
 * The context menu as data. `t(key)` returns the localized text; `offline` is appended to offline targets.
 * Entries with a `parentId` form the submenus. The submenus appear only when there is more than one target.
 */
export function buildMenuModel(targets, t) {
  const items = [
    { id: MENU.link, contexts: ['link'], title: menuText(t('menuSendLink')) },
    { id: MENU.page, contexts: ['page'], title: menuText(t('menuSendPage')) },
  ];
  if (targets.length > 1) {
    for (const [parent, ctx, titleKey] of [
      [MENU.linkTo, 'link', 'menuSendLinkTo'],
      [MENU.pageTo, 'page', 'menuSendPageTo'],
    ]) {
      items.push({ id: parent, contexts: [ctx], title: menuText(t(titleKey)) });
      for (const target of targets) {
        const label = target.online ? target.name : `${target.name} (${t('offline')})`;
        items.push({
          id: `${parent}:${target.id}`,
          parentId: parent,
          contexts: [ctx],
          title: menuText(label),
        });
      }
    }
  }
  return items;
}

/** Which action a clicked menu id means. `target` is null for "the default target". */
export function parseMenuId(id) {
  const s = String(id ?? '');
  for (const [parent, kind] of [
    [MENU.link, 'link'],
    [MENU.page, 'page'],
  ]) {
    if (s === parent) return { kind, target: null };
  }
  for (const [parent, kind] of [
    [MENU.linkTo, 'link'],
    [MENU.pageTo, 'page'],
  ]) {
    if (s.startsWith(parent + ':')) return { kind, target: s.slice(parent.length + 1) };
  }
  return null;
}

// ------------------------------------------------------------------ results and errors

/** AddLinksResult -> what to tell the owner: { kind, queued, skipped, deferred }. */
export function summarizeResult(r) {
  const queued = Number.isFinite(r?.queued) ? r.queued : 0;
  const skipped = Number.isFinite(r?.skipped) ? r.skipped : 0;
  const deferred = r?.deferred === true;
  let kind;
  if (deferred) kind = 'deferred';
  else if (queued > 0) kind = 'queued';
  else if (skipped > 0) kind = 'skipped';
  else kind = 'none';
  return { kind, queued, skipped, deferred };
}

/**
 * An endpoint failure as a stable code the UI localizes.
 * `where` is "pair" or "api" (403 means different things).
 *   unreachable   nothing answers on the port (the app is closed, or the extension endpoint is off)
 *   badCode       the pairing code was refused (wrong, used, expired, or the endpoint refused the request)
 *   unauthorized  the token or the origin was refused (the owner removed the extension in the app, or re-installed it)
 *   unknownTarget the PC is no longer a target
 *   rejected      the app refused the request and said why (`detail`)
 *   server        any other answer
 */
export function mapFailure(where, status, body) {
  if (status === 0) return { code: 'unreachable' };
  if (status === 403) return { code: where === 'pair' ? 'badCode' : 'unauthorized' };
  if (status === 404) return { code: 'unknownTarget' };
  if (status === 400) {
    const detail = typeof body?.error === 'string' ? body.error.slice(0, 300) : '';
    return { code: 'rejected', detail };
  }
  return { code: 'server', detail: String(status) };
}

/** Error thrown by the endpoint client. */
export class EndpointError extends Error {
  constructor(failure) {
    super(failure.code);
    this.name = 'EndpointError';
    this.code = failure.code;
    this.detail = failure.detail ?? '';
  }
}

/** The error code of anything thrown (non-EndpointErrors are "server"). */
export function errorCode(e) {
  return e instanceof EndpointError ? e.code : 'server';
}

// ------------------------------------------------------------------ texts

/** The notification text for a result. `t(key, substitutions)` is the localizer. */
export function describeResult(summary, targetLabel, t) {
  const { kind, queued, skipped } = summary;
  if (kind === 'deferred') return t('notifyDeferred', [targetLabel]);
  if (kind === 'queued') {
    const base = t('notifyQueued', [String(queued), targetLabel]);
    return skipped > 0 ? `${base} ${t('notifyAlsoSkipped', [String(skipped)])}` : base;
  }
  if (kind === 'skipped') return t('notifySkipped', [String(skipped), targetLabel]);
  return t('notifyNone', [targetLabel]);
}

/** The text for an error code (see mapFailure) or a local problem ("notPaired", "noLink", "noPage"). */
export function describeError(code, detail, t) {
  const known = ['unreachable', 'badCode', 'unauthorized', 'unknownTarget', 'notPaired', 'noLink', 'noPage', 'badPort', 'badCodeFormat'];
  if (code === 'rejected') return detail ? t('errRejectedWith', [detail]) : t('errRejected');
  if (code === 'server') return t('errServer', [detail || '?']);
  return t(known.includes(code) ? 'err_' + code : 'errServer', known.includes(code) ? undefined : [code]);
}
