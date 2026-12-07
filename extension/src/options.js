// Options page and toolbar popup.
import { getTargets, pair } from './lib/api.js';
import {
  DEFAULT_PORT,
  EndpointError,
  LOCAL_TARGET,
  browserName,
  describeError,
  errorCode,
  normalizeCode,
  parsePort,
  resolveTarget,
} from './lib/core.js';
import { forget, load, onChanged, save, t } from './lib/store.js';

const $ = (id) => document.getElementById(id);
let busy = false;

function say(text, kind = '') {
  const el = $('message');
  el.textContent = text;
  el.className = 'message ' + kind;
}

function fail(e) {
  say(describeError(errorCode(e), e instanceof EndpointError ? e.detail : '', t), 'error');
}

async function guarded(fn) {
  if (busy) return;
  busy = true;
  for (const b of document.querySelectorAll('button')) b.disabled = true;
  say(t('optWorking'));
  try {
    await fn();
  } catch (e) {
    fail(e);
  } finally {
    busy = false;
    for (const b of document.querySelectorAll('button')) b.disabled = false;
  }
}

async function render() {
  const s = await load();
  if (document.activeElement !== $('port')) $('port').value = String(s.port);
  const paired = !!s.token;
  const state = $('state');
  state.textContent = paired ? t('optPairedState') : t('optUnpairedState');
  state.className = 'state ' + (paired ? 'ok' : '');
  $('paired').hidden = !paired;
  $('unpaired').hidden = paired;
  $('targets-section').hidden = !paired;

  const sel = $('default-target');
  sel.replaceChildren();
  const list = s.targets.length ? s.targets : [{ id: LOCAL_TARGET, name: t('optThisPc'), online: true }];
  for (const target of list) {
    const o = document.createElement('option');
    o.value = target.id;
    o.textContent = target.online ? target.name : `${target.name} (${t('offline')})`;
    sel.append(o);
  }
  sel.value = resolveTarget(list, s.defaultTarget);
}

/** Fetches the targets with the stored token and keeps them. */
async function refreshTargets() {
  const s = await load();
  if (!s.token) return [];
  const targets = await getTargets(fetch, s.port, s.token);
  await save({ targets });
  return targets;
}

for (const el of document.querySelectorAll('[data-i18n]')) el.textContent = t(el.dataset.i18n);
document.documentElement.lang = chrome.i18n.getUILanguage().startsWith('ja') ? 'ja' : 'en';
document.title = t('extName');

$('save-port').addEventListener('click', () =>
  guarded(async () => {
    const port = parsePort($('port').value);
    if (port === null) {
      say(t('err_badPort'), 'error');
      return;
    }
    await save({ port });
    if ((await load()).token) await refreshTargets();
    say(t('optSaved'), 'ok');
  }),
);

$('pair').addEventListener('click', () =>
  guarded(async () => {
    const code = normalizeCode($('code').value);
    if (!code) {
      say(t('err_badCodeFormat'), 'error');
      return;
    }
    const port = parsePort($('port').value) ?? DEFAULT_PORT;
    const r = await pair(fetch, port, code, browserName(navigator.userAgent));
    await save({ port, token: r.token, clientId: r.id });
    $('code').value = '';
    await refreshTargets().catch(() => {});
    say(t('optPaired'), 'ok');
  }),
);

$('check').addEventListener('click', () =>
  guarded(async () => {
    const targets = await refreshTargets();
    say(t('optConnectedTo', [targets.map((x) => x.name).join(', ')]), 'ok');
  }),
);

$('refresh').addEventListener('click', () =>
  guarded(async () => {
    await refreshTargets();
    say('');
  }),
);

$('disconnect').addEventListener('click', () =>
  guarded(async () => {
    await forget();
    say(t('optDisconnected'), 'ok');
  }),
);

$('default-target').addEventListener('change', async () => {
  await save({ defaultTarget: $('default-target').value });
});

onChanged(() => void render());
void render().then(async () => {
  // Opening the page refreshes the list (the menus follow through the storage change).
  if ((await load()).token) await refreshTargets().catch(() => {});
});
