// Playwright side of the end-to-end run (driven by run.py). CommonJS so NODE_PATH finds playwright.
const { chromium } = require('playwright');
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');

const { EXT_DIR, PROFILE, PHASE, EXT_PORT, CODE, LINK, LINK2, PAGE_URL, OUT } = process.env;
const PORT = Number(EXT_PORT);
let failed = 0;
const check = (cond, msg) => {
  console.log((cond ? 'ok   ' : 'FAIL ') + msg);
  if (!cond) failed++;
};


/** A raw request with chosen headers (a browser would not let us set Host or Origin). */
function raw(method, urlPath, headers, body) {
  return new Promise((resolve, reject) => {
    const req = http.request({ host: '127.0.0.1', port: PORT, method, path: urlPath, headers: body ? { ...headers, 'Content-Length': Buffer.byteLength(body) } : headers }, (res) => {
      let b = '';
      res.on('data', (d) => (b += d));
      res.on('end', () => resolve({ status: res.statusCode, headers: res.headers, body: b }));
    });
    req.on('error', reject);
    if (body) req.write(body);
    req.end();
  });
}

async function launch() {
  return chromium.launchPersistentContext(PROFILE, {
    channel: 'chromium', // the full Chromium: its new headless mode runs extensions
    headless: true,
    locale: 'ja-JP',
    env: { ...process.env, LANGUAGE: 'ja', LC_ALL: 'ja_JP.UTF-8' },
    args: [`--disable-extensions-except=${EXT_DIR}`, `--load-extension=${EXT_DIR}`, '--lang=ja'],
  });
}

async function worker(ctx) {
  let [sw] = ctx.serviceWorkers();
  if (!sw) sw = await ctx.waitForEvent('serviceworker', { timeout: 15000 });
  await sw.evaluate(() => 0); // wait until it runs
  return sw;
}

const CLICK = (info) => `globalThis.mydlBackground.onMenuClick(${JSON.stringify(info)}, {})`;

/** Runs a menu click in the service worker and returns { result, notes }. */
async function click(sw, info) {
  await sw.evaluate(() => {
    globalThis.__notes = [];
    if (!globalThis.__wrapped) {
      globalThis.__wrapped = true;
      const o = chrome.notifications.create.bind(chrome.notifications);
      chrome.notifications.create = (opts, cb) => {
        globalThis.__notes.push(opts.message);
        return o(opts, cb);
      };
    }
  });
  const result = await sw.evaluate(CLICK(info));
  const notes = await sw.evaluate(() => globalThis.__notes);
  return { result, notes };
}

async function phase1() {
  const ctx = await launch();
  try {
    const sw = await worker(ctx);
    const id = new URL(sw.url()).host;
    check(/^[a-p]{32}$/.test(id), `extension loaded, service worker at chrome-extension://${id}/`);
    const origin = `chrome-extension://${id}`;

    // ---- options page: port, code, pairing
    const page = await ctx.newPage();
    await page.goto(`${origin}/options.html`);
    check((await page.locator('#state').innerText()).includes('未ペアリング'), 'options page (Japanese) shows "未ペアリング"');
    await page.fill('#port', '80');
    await page.click('#save-port');
    check((await page.locator('#message.error').count()) === 1, 'a port below 1024 is refused by the page');
    await page.fill('#port', String(PORT));
    await page.click('#save-port');
    await page.fill('#code', 'ZZZZZZZZ'); // right shape, wrong code
    await page.click('#pair');
    await page.waitForSelector('#message.error');
    check((await page.locator('#message').innerText()).includes('ペアリングコード'), 'a wrong code is refused: ' + (await page.locator('#message').innerText()).slice(0, 40));
    // The app accepts at most one attempt a second at a pairing code.
    await page.waitForTimeout(1500);
    await page.fill('#code', CODE.toLowerCase());
    await page.click('#pair');
    await page.waitForSelector('#paired:not([hidden])');
    check((await page.locator('#state').innerText()).includes('ペアリング済み'), 'paired through the options page with the code the app showed');
    await page.screenshot({ path: path.join(OUT, 'options-paired.png') });
    await page.waitForFunction(() => document.querySelector('#default-target')?.options.length >= 1);
    await page.waitForTimeout(1500);
    const store = await sw.evaluate(async () => ({
      local: await chrome.storage.local.get(null),
      sync: await chrome.storage.sync.get(null),
    }));
    check(typeof store.local.token === 'string' && store.local.token.length >= 32, 'the token is in chrome.storage.local');
    check(Object.keys(store.sync).length === 0, 'nothing in chrome.storage.sync');
    const tg = store.local.targets;
    check(Array.isArray(tg) && tg[0]?.id === 'local' && tg.length >= 2, 'POST /v1/targets from the extension returned this PC and the host: ' + JSON.stringify(tg ?? null));
    const hostTarget = (tg || []).find((x) => x.id !== 'local');
    const token = store.local.token;
    const html = await page.content();
    check(!html.includes(token) && !page.url().includes(token), 'the token appears neither in the page nor in its URL');

    // ---- menus follow the pairing
    await sw.evaluate(() => globalThis.mydlBackground.refreshAll());
    const ids = (await sw.evaluate(() => globalThis.mydlBackground.menuModel())).map((m) => m.id);
    check(ids.includes('send-link') && ids.includes('send-page'), 'context menu entries exist: ' + ids.join(','));
    check(hostTarget && ids.includes('send-link-to:' + hostTarget.id) && ids.includes('send-page-to:' + hostTarget.id), 'the submenus list the host: ' + ids.join(','));
    const titles = (await sw.evaluate(() => globalThis.mydlBackground.menuModel())).map((m) => m.title);
    check(titles.includes('myDownloader に送る') && titles.includes('このページのリンクを送る'), 'menu titles are Japanese: ' + titles.join(' / '));

    // ---- the extension's own code path: a link, then a page
    let r = await click(sw, { menuItemId: 'send-link', linkUrl: LINK, pageUrl: 'https://forum.example/thread/1' });
    check(r.result.ok && ['queued', 'skipped'].includes(r.result.summary.kind), 'link sent: ' + JSON.stringify(r.result) + ' notification: ' + r.notes.join(' | '));
    check(r.notes.length === 1 && /追加|見送|追加しませんでした/.test(r.notes[0]), 'a notification reported the result');
    r = await click(sw, { menuItemId: 'send-link', linkUrl: LINK, pageUrl: 'https://forum.example/thread/1' });
    check(r.result.ok && r.notes.length === 1, 'the same link again is answered by the app: ' + r.notes.join(' | '));
    r = await click(sw, { menuItemId: 'send-page', pageUrl: PAGE_URL });
    check(r.result.ok && r.result.summary.queued === 2, 'the page sent as its URL: the app read it and queued 2 links: ' + r.notes.join(' | '));
    r = await click(sw, { menuItemId: 'send-link-to:' + hostTarget.id, linkUrl: LINK2, pageUrl: 'https://forum.example/thread/2' });
    check(r.result.ok && r.result.target === hostTarget.id && r.result.summary.kind === 'queued', 'a link sent to the other PC through the submenu: ' + JSON.stringify(r.result) + ' ' + r.notes.join(' | '));
    r = await click(sw, { menuItemId: 'send-link-to:nonexistent', linkUrl: LINK });
    check(r.result.ok === false && r.result.code === 'unknownTarget', 'an unknown target is reported: ' + r.notes.join(' | '));
    r = await click(sw, { menuItemId: 'send-link', linkUrl: 'javascript:alert(1)' });
    check(r.result.code === 'noLink', 'a non-http link is not sent');

    // ---- a wrong token is refused
    const J = { Host: `127.0.0.1:${PORT}`, Origin: origin, 'Content-Type': 'application/json' };
    let x = await raw('POST', '/v1/targets', { ...J, Authorization: 'Bearer wrong-token' }, '{}');
    check(x.status === 403 && x.body === '', 'a wrong token is refused with a bare 403');
    x = await raw('POST', '/v1/targets', { ...J, Authorization: 'Bearer ' + token }, '{}');
    check(x.status === 200, 'the real token works from the extension origin (control)');
    x = await raw('GET', '/v1/targets', { ...J, Authorization: 'Bearer ' + token });
    check(x.status === 404, 'GET /v1/targets is gone (404)');
    x = await raw('POST', '/v1/targets', { ...J, Authorization: 'Bearer ' + token, Origin: 'chrome-extension://' + 'a'.repeat(32) }, '{}');
    check(x.status === 403, 'the real token from another extension origin is refused');
    x = await raw('POST', '/v1/targets', { ...J, Authorization: 'Bearer ' + token, Host: 'evil.example' }, '{}');
    check(x.status === 403, 'a wrong Host (DNS rebinding) is refused');
    check(!('access-control-allow-origin' in x.headers), 'the endpoint sends no CORS headers');
    // the same through the extension: store a wrong token, send, restore
    await sw.evaluate(() => chrome.storage.local.set({ token: 'wrong-token-wrong-token' }));
    r = await click(sw, { menuItemId: 'send-link', linkUrl: LINK });
    check(r.result.ok === false && r.result.code === 'unauthorized' && /拒否/.test(r.notes[0] || ''), 'the extension reports a refused token: ' + r.notes.join(' | '));
    await sw.evaluate((t) => chrome.storage.local.set({ token: t }), token);

    // ---- a web page on another loopback port cannot use the endpoint
    const other = http.createServer((req, res) => {
      res.setHeader('content-type', 'text/html');
      res.end('<!doctype html><title>web</title><body>web page');
    });
    await new Promise((resolve) => other.listen(0, '127.0.0.1', resolve));
    const otherPort = other.address().port;
    const web = await ctx.newPage();
    await web.goto(`http://127.0.0.1:${otherPort}/`);
    const seen = [];
    web.on('response', (resp) => seen.push([resp.request().method(), resp.url(), resp.status()]));
    const outcome = await web.evaluate(async ({ port, token }) => {
      const base = `http://127.0.0.1:${port}`;
      const out = {};
      const attempt = async (name, fn) => {
        try { const r = await fn(); out[name] = 'status ' + r.status; } catch (e) { out[name] = 'blocked: ' + e.name; }
      };
      // even with the stolen token and a JSON body: a preflight is needed, and the endpoint sends no CORS headers
      await attempt('cors-get-with-token', () => fetch(base + '/v1/targets', { method: 'POST', headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + token }, body: '{}' }));
      await attempt('cors-post-links', () => fetch(base + '/v1/links', { method: 'POST', headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + token }, body: JSON.stringify({ target: 'local', text: 'https://rapidgator.net/file/55555555555555555555555555555555/web.txt.html' }) }));
      await attempt('cors-pair', () => fetch(base + '/v1/pair', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ code: 'ZZZZZZZZ', name: 'web' }) }));
      // a simple request needs no preflight: it reaches the endpoint, which must answer 403 (opaque to the page)
      await attempt('no-cors-get', () => fetch(base + '/v1/targets', { mode: 'no-cors' }));
      await attempt('no-cors-post-targets', () => fetch(base + '/v1/targets', { method: 'POST', mode: 'no-cors', headers: { 'Content-Type': 'text/plain' }, body: '{}' }));
      await attempt('no-cors-post-text', () => fetch(base + '/v1/links', { method: 'POST', mode: 'no-cors', headers: { 'Content-Type': 'text/plain' }, body: '{"target":"local","text":"x"}' }));
      return out;
    }, { port: PORT, token });
    console.log('     page results: ' + JSON.stringify(outcome));
    check(['cors-get-with-token', 'cors-post-links', 'cors-pair'].every((k) => outcome[k].startsWith('blocked')), 'a page on http://127.0.0.1:' + otherPort + ' cannot read answers (CORS-mode requests are blocked)');
    await web.waitForTimeout(500);
    const toEndpoint = seen.filter(([, u]) => u.startsWith(`http://127.0.0.1:${PORT}/`));
    console.log('     requests the page made that reached the endpoint: ' + JSON.stringify(toEndpoint));
    check(toEndpoint.length > 0 && toEndpoint.every(([, , s]) => s === 403 || s === 404), 'every request the page managed to send got 403');
    x = await raw('POST', '/v1/links', { ...J, Origin: `http://127.0.0.1:${otherPort}`, Authorization: 'Bearer ' + token }, JSON.stringify({ target: 'local', text: LINK }));
    check(x.status === 403, 'an http://127.0.0.1:<other port> Origin is refused even with the token');
    x = await raw('POST', '/v1/pair', { ...J, Origin: 'null' }, JSON.stringify({ code: 'ZZZZZZZZ', name: 'x' }));
    check(x.status === 403, 'Origin "null" is refused');
    other.close();

    // ---- disconnect button
    await page.bringToFront();
    // (kept paired for phase 2; the button is exercised at the end of phase 2)
    await page.close();
  } finally {
    await ctx.close();
  }
}

async function phase2() {
  // a new browser process with the same profile: the pairing survives, the revoked token does not
  const ctx = await launch();
  try {
    const sw = await worker(ctx);
    const id = new URL(sw.url()).host;
    const stored = await sw.evaluate(() => chrome.storage.local.get(['token', 'port']));
    check(typeof stored.token === 'string' && stored.port === PORT, 'the pairing survived a browser restart');
    const r = await click(sw, { menuItemId: 'send-link', linkUrl: LINK });
    check(r.result.ok === false && r.result.code === 'unauthorized' && /拒否|再度|ペアリングし直/.test(r.notes[0] || ''), 'after the app revoked the extension the send fails with a clear message: ' + r.notes.join(' | '));
    // the owner pairs again later: here we only check that disconnecting clears the token
    const page = await ctx.newPage();
    await page.goto(`chrome-extension://${id}/options.html`);
    await page.click('#disconnect');
    await page.waitForSelector('#unpaired:not([hidden])');
    const after = await sw.evaluate(() => chrome.storage.local.get(null));
    check(!after.token && !after.clientId, 'disconnect removes the token from storage');
    const r2 = await click(sw, { menuItemId: 'send-link', linkUrl: LINK });
    check(r2.result.code === 'notPaired', 'unpaired: sending says so: ' + r2.notes.join(' | '));
    await page.screenshot({ path: path.join(OUT, 'options-unpaired.png') });
  } finally {
    await ctx.close();
  }
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  await (PHASE === '1' ? phase1() : phase2());
  if (failed) {
    console.log(`${failed} check(s) failed`);
    process.exit(1);
  }
})().catch((e) => {
  console.error('ERROR', e);
  process.exit(1);
});
