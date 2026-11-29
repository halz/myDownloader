import { describe, expect, it } from 'vitest';
import { applyExisting, defaultChecked, existingQuery, duplicateOfName, hostOf, mergeRows, pageUrlsIn, shouldReadPages, suggestPackageName, type Row } from './linkRows';
import type { CheckedLink, PageInfo } from './types';

const link = (id: string, over: Partial<CheckedLink> = {}): CheckedLink => ({
  url: `https://rapidgator.net/file/${id}`,
  fileId: id,
  name: `Work ${id}.zip`,
  size: 100,
  status: 'online',
  relativeDir: '',
  error: null,
  sourceUrl: null,
  titleKey: { title: 'Work', volume: id, part: '' },
  existsLocally: false,
  duplicateOf: null,
  ...over,
});
const page = (url: string, over: Partial<PageInfo> = {}): PageInfo => ({ url, title: 'Work 全3巻 [zip]', cleanTitle: 'Work', linkCount: 3, error: null, ...over });

describe('defaultChecked', () => {
  it('selects online links', () => {
    expect(defaultChecked(link('1'), true)).toBe(true);
    expect(defaultChecked(link('1', { status: 'unknown' }), true)).toBe(true);
  });
  it('never selects offline links', () => {
    expect(defaultChecked(link('1', { status: 'offline' }), false)).toBe(false);
  });
  it('leaves existing links unchecked only with skipExisting', () => {
    expect(defaultChecked(link('1', { existsLocally: true }), true)).toBe(false);
    expect(defaultChecked(link('1', { existsLocally: true }), false)).toBe(true);
  });
});

describe('mergeRows', () => {
  it('applies the defaults and dedupes by file id', () => {
    const rows = mergeRows([], [link('1'), link('2', { existsLocally: true }), link('3', { status: 'offline' })], true);
    expect(rows.map((r) => r.checked)).toEqual([true, false, false]);
    const again = mergeRows(rows, [link('1'), link('4')], true);
    expect(again).toHaveLength(4);
    expect(mergeRows(again, [link('4')], true)).toBe(again);
  });
});

describe('applyExisting (destination changed)', () => {
  const rows = (): Row[] => mergeRows([], [link('1'), link('2', { existsLocally: true }), link('3', { titleKey: null })], true);
  it('rows without a title key are left out of the query', () => {
    expect(existingQuery(rows()).map((q) => q.index)).toEqual([0, 1]);
  });
  it('marks and unticks newly existing rows, re-ticks ones that no longer exist', () => {
    const r = rows();
    const q = existingQuery(r);
    const next = applyExisting(r, q, [true, false], true);
    expect(next[0]!.link.existsLocally).toBe(true);
    expect(next[0]!.checked).toBe(false);
    expect(next[1]!.link.existsLocally).toBe(false);
    expect(next[1]!.checked).toBe(true);
    expect(next[2]).toBe(r[2]);
  });
  it('keeps what the user chose by hand', () => {
    const r = rows();
    r[1] = { ...r[1]!, checked: false, touched: true };
    r[0] = { ...r[0]!, checked: false, touched: true };
    const next = applyExisting(r, existingQuery(r), [false, false], true);
    expect(next[0]!.checked).toBe(false);
    expect(next[1]!.checked).toBe(false);
  });
  it('without skipExisting the selection is not touched by the marks', () => {
    const r = mergeRows([], [link('1')], false);
    expect(applyExisting(r, existingQuery(r), [true], false)[0]!.checked).toBe(true);
  });
});

describe('suggestPackageName', () => {
  const u = 'https://example.test/list';
  const sel = [link('1', { sourceUrl: u }), link('2', { sourceUrl: u })];
  it('uses the page clean title for links from a single page', () => {
    expect(suggestPackageName(sel, [page(u)], true)).toBe('Work');
  });
  it('is off with the setting off', () => {
    expect(suggestPackageName(sel, [page(u)], false)).toBe('Work 1');
  });
  it('falls back for several sources, pasted links or a failed page', () => {
    const mixed = [link('1', { sourceUrl: u }), link('2', { sourceUrl: 'https://example.test/other' })];
    expect(suggestPackageName(mixed, [page(u), page('https://example.test/other')], true)).toBe('Work 1');
    expect(suggestPackageName([link('1', { sourceUrl: u }), link('2')], [page(u)], true)).toBe('Work 1');
    expect(suggestPackageName(sel, [page(u, { error: 'HTTP 503', cleanTitle: '' })], true)).toBe('Work 1');
    expect(suggestPackageName(sel, [page(u, { cleanTitle: '  ' })], true)).toBe('Work 1');
  });
  it('only considers the selected links', () => {
    expect(suggestPackageName([sel[0]!], [page(u)], true)).toBe('Work');
    expect(suggestPackageName([], [page(u)], true)).toBe('');
  });
});

describe('hostOf', () => {
  it('returns the host or the input', () => {
    expect(hostOf('https://scans.example.test/list/1')).toBe('scans.example.test');
    expect(hostOf('not a url')).toBe('not a url');
  });
});

describe('shouldReadPages', () => {
  it('reads pages only for a check the user ran', () => {
    expect(shouldReadPages('user')).toBe(true);
    expect(shouldReadPages('clipboard')).toBe(false);
  });
});

describe('pageUrlsIn', () => {
  it('lists non-Rapidgator http(s) URLs once, in order, without trailing punctuation', () => {
    const text = [
      'Mail from a friend: https://rapidgator.net/file/abc/x.zip.html',
      'see https://example.test/list/a, and https://example.test/list/b.',
      'again https://example.test/list/a! (https://www.rg.to/file/q) https://rapidgator.asia/folder/zz',
    ].join('\n');
    expect(pageUrlsIn(text)).toEqual(['https://example.test/list/a', 'https://example.test/list/b']);
  });
  it('is empty for text with only Rapidgator links', () => {
    expect(pageUrlsIn('https://rapidgator.net/file/abc/x.zip.html')).toEqual([]);
    expect(pageUrlsIn('')).toEqual([]);
  });
});

describe('duplicates', () => {
  const dup = link('b', { name: 'Work 1 (other).zip', duplicateOf: 'https://rapidgator.net/file/a' });
  it('starts unchecked only with skipDuplicates on; offline stays unchecked', () => {
    expect(defaultChecked(dup, true, true)).toBe(false);
    expect(defaultChecked(dup, true, false)).toBe(true);
    expect(defaultChecked(link('c', { status: 'offline', duplicateOf: null }), true, true)).toBe(false);
  });
  it('an existing duplicate follows either setting', () => {
    const both = link('d', { existsLocally: true, duplicateOf: 'x' });
    expect(defaultChecked(both, false, true)).toBe(false);
    expect(defaultChecked(both, true, false)).toBe(false);
    expect(defaultChecked(both, false, false)).toBe(true);
  });
  it('mergeRows applies the default; ticking one row never changes another', () => {
    const kept = link('a');
    const rows = mergeRows([], [kept, dup], true, true);
    expect(rows.map((r) => r.checked)).toEqual([true, false]);
    const swapped = rows.map((r, i) => (i === 0 ? { ...r, checked: false, touched: true } : { ...r, checked: true, touched: true }));
    expect(swapped.map((r) => r.checked)).toEqual([false, true]);
  });
  it('a hand-made choice survives applyExisting', () => {
    const r: Row[] = [{ link: dup, checked: true, touched: true }];
    const out = applyExisting(r, [{ index: 0 }], [true], true, true);
    expect(out[0]!.checked).toBe(true);
  });
  it('names the row a link duplicates', () => {
    const rows = mergeRows([], [link('a', { name: 'Work 1.zip', url: 'https://rapidgator.net/file/a' }), dup], true, true);
    expect(duplicateOfName(rows, dup)).toBe('Work 1.zip');
    expect(duplicateOfName(rows, rows[0]!.link)).toBeNull();
  });
});
