import { describe, expect, it } from 'vitest';
import {
  EndpointError,
  MENU,
  baseUrl,
  browserName,
  buildMenuModel,
  cleanHttpUrl,
  describeError,
  describeResult,
  errorCode,
  linkRequest,
  mapFailure,
  menuText,
  normalizeCode,
  normalizeTargets,
  pageRequest,
  parseMenuId,
  parsePort,
  resolveTarget,
  summarizeResult,
  targetName,
} from '../src/lib/core.js';

// a localizer that shows its key and substitutions
const t = (key, subs) => (subs ? `${key}(${subs.join('|')})` : key);

describe('port and base URL', () => {
  it('accepts 1024-65535 only', () => {
    expect(parsePort('47821')).toBe(47821);
    expect(parsePort(' 1024 ')).toBe(1024);
    expect(parsePort(65535)).toBe(65535);
    for (const bad of ['', '80', '1023', '65536', '4782x', '-1', '1e4', '0x1000', null, undefined, '47 821'])
      expect(parsePort(bad), String(bad)).toBeNull();
  });
  it('is always the loopback address', () => {
    expect(baseUrl(47821)).toBe('http://127.0.0.1:47821');
    expect(() => baseUrl('evil.example')).toThrow();
  });
});

describe('pairing code and browser name', () => {
  it('normalizes what the owner typed', () => {
    expect(normalizeCode('abcd2345')).toBe('ABCD2345');
    expect(normalizeCode(' ABCD-2345 ')).toBe('ABCD2345');
    expect(normalizeCode('ab cd 23 45')).toBe('ABCD2345');
  });
  it('rejects wrong shapes and the letters the app never uses', () => {
    for (const bad of ['', 'ABCD234', 'ABCD23456', 'ABCD234O', 'ABCD2341', 'ABCD234I', 'ABCD234!', null])
      expect(normalizeCode(bad), String(bad)).toBeNull();
  });
  it('names the browser', () => {
    expect(browserName('Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0')).toBe('Firefox');
    expect(browserName('Mozilla/5.0 AppleWebKit/537.36 Chrome/131.0 Safari/537.36')).toBe('Chrome');
    expect(browserName('Mozilla/5.0 AppleWebKit/537.36 Chrome/131.0 Safari/537.36 Edg/131.0')).toBe('Edge');
    expect(browserName('curl/8')).toBe('Browser');
  });
});

describe('URL and link extraction', () => {
  const rg = 'https://rapidgator.net/file/0123456789abcdef0123456789abcdef/a.rar.html';
  it('keeps http(s) URLs only', () => {
    expect(cleanHttpUrl(rg)).toBe(rg);
    expect(cleanHttpUrl('  http://example.com/x ')).toBe('http://example.com/x');
    for (const bad of ['javascript:alert(1)', 'file:///etc/passwd', 'chrome://settings', 'data:text/html,x', 'ftp://x/y', 'not a url', '', null, 5])
      expect(cleanHttpUrl(bad), String(bad)).toBeNull();
  });
  it('refuses credentials in URLs and very long ones', () => {
    expect(cleanHttpUrl('https://user:pw@example.com/')).toBeNull();
    expect(cleanHttpUrl('https://example.com/' + 'a'.repeat(5000))).toBeNull();
  });
  it('a link sends the link as the text and its page as the source', () => {
    expect(linkRequest({ linkUrl: rg, pageUrl: 'https://forum.example/thread/1' })).toEqual({
      text: rg,
      sourceUrl: 'https://forum.example/thread/1',
    });
    expect(linkRequest({ linkUrl: rg, pageUrl: 'chrome://x' })).toEqual({ text: rg, sourceUrl: null });
  });
  it('a link that is not http(s) sends nothing', () => {
    expect(linkRequest({ linkUrl: 'mailto:a@b.c' })).toBeNull();
    expect(linkRequest({})).toBeNull();
    expect(linkRequest(undefined)).toBeNull();
  });
  it('a page sends its URL as the text', () => {
    expect(pageRequest({ pageUrl: 'https://forum.example/thread/1' }, undefined)).toEqual({
      text: 'https://forum.example/thread/1',
      sourceUrl: null,
    });
    expect(pageRequest({}, { url: 'https://forum.example/x' })?.text).toBe('https://forum.example/x');
  });
  it('browser pages are not sent', () => {
    expect(pageRequest({ pageUrl: 'chrome://extensions' }, undefined)).toBeNull();
    expect(pageRequest({ pageUrl: 'about:blank' }, undefined)).toBeNull();
    expect(pageRequest({}, {})).toBeNull();
  });
});

describe('target list', () => {
  it('keeps valid targets, this PC first, drops junk and duplicates', () => {
    const raw = [
      { id: 'h1', name: 'Desktop', online: false, role: 'full' },
      { id: 'local', name: 'This', online: true },
      { id: 'h1', name: 'dup', online: true },
      null,
      'x',
      { name: 'no id' },
      { id: 'h2', online: 'yes' },
    ];
    expect(normalizeTargets(raw)).toEqual([
      { id: 'local', name: 'This', online: true },
      { id: 'h1', name: 'Desktop', online: false, role: 'full' },
      { id: 'h2', name: 'h2', online: false },
    ]);
  });
  it('anything but an array is empty', () => {
    expect(normalizeTargets(null)).toEqual([]);
    expect(normalizeTargets({ id: 'local' })).toEqual([]);
  });
  it('resolves the default target, falling back to this PC', () => {
    const list = normalizeTargets([{ id: 'local', name: 'A', online: true }, { id: 'h1', name: 'B', online: true }]);
    expect(resolveTarget(list, 'h1')).toBe('h1');
    expect(resolveTarget(list, 'gone')).toBe('local');
    expect(resolveTarget(list, null)).toBe('local');
    expect(resolveTarget([], 'h1')).toBe('local');
  });
});

describe('target names', () => {
  it('names a target, and this PC even before the list is known', () => {
    const list = normalizeTargets([{ id: 'local', name: 'My PC', online: true }]);
    expect(targetName(list, 'local', 'この PC')).toBe('My PC');
    expect(targetName([], 'local', 'この PC')).toBe('この PC');
    expect(targetName([], 'h9', 'この PC')).toBe('h9');
  });
});

describe('menu model', () => {
  const one = normalizeTargets([{ id: 'local', name: 'PC', online: true }]);
  const two = normalizeTargets([
    { id: 'local', name: 'PC', online: true },
    { id: 'h1', name: 'NAS & 100%', online: false },
  ]);
  it('has the link and page entries only when there is one target', () => {
    const m = buildMenuModel(one, t);
    expect(m.map((x) => x.id)).toEqual([MENU.link, MENU.page]);
    expect(m[0].contexts).toEqual(['link']);
    expect(m[1].contexts).toEqual(['page']);
  });
  it('adds a submenu per context with one entry per target', () => {
    const m = buildMenuModel(two, t);
    expect(m.map((x) => x.id)).toEqual([
      MENU.link, MENU.page,
      MENU.linkTo, `${MENU.linkTo}:local`, `${MENU.linkTo}:h1`,
      MENU.pageTo, `${MENU.pageTo}:local`, `${MENU.pageTo}:h1`,
    ]);
    const child = m.find((x) => x.id === `${MENU.linkTo}:h1`);
    expect(child.parentId).toBe(MENU.linkTo);
    expect(child.title).toBe('NAS && 100%% (offline)');
  });
  it('escapes % and &', () => {
    expect(menuText('a%s&b')).toBe('a%%s&&b');
  });
  it('maps clicked ids to actions', () => {
    expect(parseMenuId(MENU.link)).toEqual({ kind: 'link', target: null });
    expect(parseMenuId(MENU.page)).toEqual({ kind: 'page', target: null });
    expect(parseMenuId(`${MENU.linkTo}:h1`)).toEqual({ kind: 'link', target: 'h1' });
    expect(parseMenuId(`${MENU.pageTo}:a:b`)).toEqual({ kind: 'page', target: 'a:b' });
    expect(parseMenuId(MENU.linkTo)).toBeNull(); // the submenu parent itself
    expect(parseMenuId('other')).toBeNull();
    expect(parseMenuId(undefined)).toBeNull();
  });
});

describe('result and error mapping', () => {
  it('summarizes AddLinksResult', () => {
    expect(summarizeResult({ queued: 2, skipped: 1, deferred: false }).kind).toBe('queued');
    expect(summarizeResult({ queued: 0, skipped: 3, deferred: false }).kind).toBe('skipped');
    expect(summarizeResult({ queued: 0, skipped: 0, deferred: false }).kind).toBe('none');
    expect(summarizeResult({ queued: 0, skipped: 0, deferred: true }).kind).toBe('deferred');
    expect(summarizeResult({ queued: 1, skipped: 0, deferred: true }).kind).toBe('deferred');
    expect(summarizeResult(null)).toEqual({ kind: 'none', queued: 0, skipped: 0, deferred: false });
  });
  it('describes results', () => {
    expect(describeResult(summarizeResult({ queued: 2, skipped: 0 }), 'PC', t)).toBe('notifyQueued(2|PC)');
    expect(describeResult(summarizeResult({ queued: 2, skipped: 1 }), 'PC', t)).toBe('notifyQueued(2|PC) notifyAlsoSkipped(1)');
    expect(describeResult(summarizeResult({ queued: 0, skipped: 2 }), 'PC', t)).toBe('notifySkipped(2|PC)');
    expect(describeResult(summarizeResult({ deferred: true }), 'NAS', t)).toBe('notifyDeferred(NAS)');
    expect(describeResult(summarizeResult({}), 'PC', t)).toBe('notifyNone(PC)');
  });
  it('maps HTTP failures', () => {
    expect(mapFailure('api', 0)).toEqual({ code: 'unreachable' });
    expect(mapFailure('pair', 403)).toEqual({ code: 'badCode' });
    expect(mapFailure('api', 403)).toEqual({ code: 'unauthorized' });
    expect(mapFailure('api', 404, { error: 'Unknown target' })).toEqual({ code: 'unknownTarget' });
    expect(mapFailure('api', 400, { error: 'No links' })).toEqual({ code: 'rejected', detail: 'No links' });
    expect(mapFailure('api', 400, null)).toEqual({ code: 'rejected', detail: '' });
    expect(mapFailure('api', 500)).toEqual({ code: 'server', detail: '500' });
    expect(mapFailure('api', 400, { error: 'x'.repeat(1000) }).detail).toHaveLength(300);
  });
  it('describes errors through the localizer', () => {
    expect(describeError('unreachable', '', t)).toBe('err_unreachable');
    expect(describeError('unauthorized', '', t)).toBe('err_unauthorized');
    expect(describeError('rejected', 'bad', t)).toBe('errRejectedWith(bad)');
    expect(describeError('rejected', '', t)).toBe('errRejected');
    expect(describeError('server', '502', t)).toBe('errServer(502)');
    expect(describeError('weird', '', t)).toBe('errServer(weird)');
  });
  it('reads the code of anything thrown', () => {
    expect(errorCode(new EndpointError({ code: 'badCode' }))).toBe('badCode');
    expect(errorCode(new Error('x'))).toBe('server');
  });
});
