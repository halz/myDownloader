import { describe, expect, it } from 'vitest';
import { useApp, replaceWatches, applyExtractEvent, applyProgressDelta, computeAgg, initialDownloads, replacePackages } from './store';
import type { DownloadItem, DownloadPackage, WatchPage } from './types';

const item = (id: number, packageId: number, over: Partial<DownloadItem> = {}): DownloadItem => ({
  id,
  packageId,
  fileId: `f${id}`,
  url: `https://rapidgator.net/file/f${id}`,
  name: `file${id}.rar`,
  relativeDir: '',
  size: 1000,
  downloaded: 0,
  state: 'queued',
  error: null,
  speed: 0,
  verified: false,
  aiState: 'none',
  aiError: null,
  ...over,
});
const pkg = (id: number, items: DownloadItem[]): DownloadPackage => ({
  id,
  name: `pkg${id}`,
  destDir: '/dl',
  createdAt: 1,
  hasPassword: false,
  extractState: 'none',
  extractProgress: 0,
  extractError: null,
  items,
});

const base = () =>
  replacePackages(initialDownloads, [
    pkg(1, [item(1, 1, { state: 'downloading', downloaded: 100, speed: 10 }), item(2, 1)]),
    pkg(2, [item(3, 2, { state: 'completed', downloaded: 1000 })]),
  ]);

describe('replacePackages', () => {
  it('normalises items and computes aggregates', () => {
    const s = base();
    expect(s.loaded).toBe(true);
    expect(s.packages.map((p) => p.itemIds)).toEqual([[1, 2], [3]]);
    expect(s.aggs[1]).toMatchObject({ size: 2000, downloaded: 100, speed: 10, status: 'downloading', total: 2 });
    expect(s.aggs[2]!.status).toBe('completed');
    expect(s.totalSpeed).toBe(10);
  });
  it('reuses identities when nothing changed', () => {
    const s = base();
    const again = replacePackages(s, [
      pkg(1, [item(1, 1, { state: 'downloading', downloaded: 100, speed: 10 }), item(2, 1)]),
      pkg(2, [item(3, 2, { state: 'completed', downloaded: 1000 })]),
    ]);
    expect(again.packages).toBe(s.packages);
    expect(again.itemsById[1]).toBe(s.itemsById[1]);
    expect(again.aggs[1]).toBe(s.aggs[1]);
  });
});

describe('applyProgressDelta', () => {
  it('updates only the touched items and their package aggregate', () => {
    const s = base();
    const n = applyProgressDelta(s, {
      totalSpeed: 50,
      items: [{ id: 1, downloaded: 400, speed: 50, state: 'downloading' }],
    });
    expect(n.itemsById[1]).toMatchObject({ downloaded: 400, speed: 50 });
    expect(n.itemsById[2]).toBe(s.itemsById[2]);
    expect(n.itemsById[3]).toBe(s.itemsById[3]);
    expect(n.aggs[1]!.downloaded).toBe(400);
    expect(n.aggs[2]).toBe(s.aggs[2]);
    expect(n.packages).toBe(s.packages);
    expect(n.totalSpeed).toBe(50);
    // the input state is not mutated
    expect(s.itemsById[1]!.downloaded).toBe(100);
  });
  it('applies state changes and ignores unknown ids', () => {
    const s = base();
    const n = applyProgressDelta(s, {
      totalSpeed: 0,
      items: [
        { id: 1, downloaded: 1000, speed: 0, state: 'completed' },
        { id: 999, downloaded: 1, speed: 1, state: 'downloading' },
      ],
    });
    expect(n.itemsById[1]!.state).toBe('completed');
    expect(n.itemsById[999]).toBeUndefined();
    expect(n.aggs[1]!.counts.completed).toBe(1);
    expect(n.aggs[1]!.status).toBe('queued');
  });
  it('returns the same state for an identical tick', () => {
    const s = base();
    const n = applyProgressDelta(s, { totalSpeed: s.totalSpeed, items: [{ id: 1, downloaded: 100, speed: 10, state: 'downloading' }] });
    expect(n).toBe(s);
  });
});

describe('applyExtractEvent', () => {
  it('updates the package extraction fields and current file', () => {
    const s = base();
    const n = applyExtractEvent(s, { packageId: 2, state: 'extracting', progress: 0.5, currentFile: 'a.bin', error: null });
    expect(n.packages[1]).toMatchObject({ extractState: 'extracting', extractProgress: 0.5 });
    expect(n.packages[0]).toBe(s.packages[0]);
    expect(n.extractFile[2]).toBe('a.bin');
    expect(applyExtractEvent(s, { packageId: 77, state: 'done', progress: 1, currentFile: null, error: null })).toBe(s);
  });
});

describe('computeAgg', () => {
  it('derives the package status', () => {
    const mk = (states: DownloadItem['state'][]) => {
      const items = states.map((st, i) => item(i + 1, 1, { state: st }));
      return computeAgg(items.map((i) => i.id), Object.fromEntries(items.map((i) => [i.id, i])));
    };
    expect(mk(['completed', 'completed']).status).toBe('completed');
    expect(mk(['completed', 'failed']).status).toBe('failed');
    expect(mk(['paused', 'paused']).status).toBe('paused');
    expect(mk(['queued', 'paused']).status).toBe('queued');
    expect(mk(['failed', 'downloading']).status).toBe('downloading');
  });
});

describe('verified', () => {
  it('is carried through and a change gives the item a new identity', () => {
    const s = replacePackages(initialDownloads, [pkg(1, [item(1, 1, { state: 'completed', downloaded: 1000, verified: false })])]);
    expect(s.itemsById[1]!.verified).toBe(false);
    const again = replacePackages(s, [pkg(1, [item(1, 1, { state: 'completed', downloaded: 1000, verified: false })])]);
    expect(again.itemsById[1]).toBe(s.itemsById[1]);
    const n = replacePackages(s, [pkg(1, [item(1, 1, { state: 'completed', downloaded: 1000, verified: true })])]);
    expect(n.itemsById[1]).not.toBe(s.itemsById[1]);
    expect(n.itemsById[1]!.verified).toBe(true);
  });
  it('survives a progress delta', () => {
    const s = replacePackages(initialDownloads, [pkg(1, [item(1, 1, { state: 'verifying', downloaded: 1000, verified: true })])]);
    const n = applyProgressDelta(s, { totalSpeed: 0, items: [{ id: 1, downloaded: 1000, speed: 0, state: 'completed' }] });
    expect(n.itemsById[1]).toMatchObject({ state: 'completed', verified: true });
  });
});

describe('verifying progress', () => {
  it('does not pull the package total back while an item verifies', () => {
    const items = { 1: item(1, 1, { state: 'verifying', size: 1000, downloaded: 200 }), 2: item(2, 1, { state: 'completed', size: 1000, downloaded: 1000 }) };
    expect(computeAgg([1, 2], items).downloaded).toBe(2000);
  });
});

describe('api status', () => {
  it('starts unknown, follows api:status and clears when available', () => {
    expect(useApp.getState().apiStatus).toBeNull();
    const hold = { available: false, message: 'timeout', retryAt: 1000 };
    useApp.getState().setApiStatus(hold);
    expect(useApp.getState().apiStatus).toEqual(hold);
    useApp.getState().setApiStatus({ ...hold });
    expect(useApp.getState().apiStatus).toBe(useApp.getState().apiStatus);
    const before = useApp.getState();
    useApp.getState().setApiStatus({ ...hold });
    expect(useApp.getState()).toBe(before);
    useApp.getState().setApiStatus({ available: true, message: null, retryAt: null });
    expect(useApp.getState().apiStatus!.available).toBe(true);
  });
});

describe('AI state in the list', () => {
  it('a change of aiState or aiError produces a new item identity', () => {
    const s = replacePackages(initialDownloads, [pkg(1, [item(1, 1, { state: 'completed', aiState: 'processing' })])]);
    const same = replacePackages(s, [pkg(1, [item(1, 1, { state: 'completed', aiState: 'processing' })])]);
    expect(same.itemsById[1]).toBe(s.itemsById[1]);
    const done = replacePackages(s, [pkg(1, [item(1, 1, { state: 'completed', aiState: 'done' })])]);
    expect(done.itemsById[1]).not.toBe(s.itemsById[1]);
    expect(done.itemsById[1]!.aiState).toBe('done');
    const failed = replacePackages(done, [pkg(1, [item(1, 1, { state: 'completed', aiState: 'failed', aiError: 'x' })])]);
    expect(failed.itemsById[1]!.aiError).toBe('x');
    const msg = replacePackages(failed, [pkg(1, [item(1, 1, { state: 'completed', aiState: 'failed', aiError: 'y' })])]);
    expect(msg.itemsById[1]).not.toBe(failed.itemsById[1]);
  });
  it('progress deltas keep the AI fields', () => {
    const s = replacePackages(initialDownloads, [pkg(1, [item(1, 1, { state: 'downloading', aiState: 'pending' })])]);
    const n = applyProgressDelta(s, { totalSpeed: 5, items: [{ id: 1, downloaded: 10, speed: 5, state: 'downloading' }] });
    expect(n.itemsById[1]!.aiState).toBe('pending');
  });
});

const watch = (id: number, over: Partial<WatchPage> = {}): WatchPage => ({
  id,
  url: `https://example.test/${id}`,
  title: 't',
  intervalMinutes: 60,
  destDir: '/d',
  packageName: null,
  packageSubfolder: true,
  password: null,
  enabled: true,
  lastCheckedAt: null,
  lastAddedAt: null,
  lastError: null,
  knownLinks: 0,
  addedLinks: 0,
  skippedLinks: 0,
  ...over,
});

describe('watch list (watches:changed -> list_watches)', () => {
  it('first load adopts the list', () => {
    const l = [watch(1)];
    expect(replaceWatches(null, l)).toBe(l);
  });
  it('keeps identities of unchanged watches and the whole array when nothing changed', () => {
    const a = [watch(1), watch(2)];
    const same = replaceWatches(a, [watch(1), watch(2)]);
    expect(same).toBe(a);
  });
  it('replaces only the changed watch', () => {
    const a = [watch(1), watch(2)];
    const n = replaceWatches(a, [watch(1), watch(2, { addedLinks: 3, lastAddedAt: 5 })]);
    expect(n).not.toBe(a);
    expect(n[0]).toBe(a[0]);
    expect(n[1]).not.toBe(a[1]);
  });
  it('handles removal and addition', () => {
    const a = [watch(1), watch(2)];
    expect(replaceWatches(a, [watch(2)]).map((w) => w.id)).toEqual([2]);
    expect(replaceWatches(a, [...a, watch(3)]).map((w) => w.id)).toEqual([1, 2, 3]);
  });
  it('the store keeps the list and starts out unloaded', () => {
    useApp.setState({ watches: null });
    expect(useApp.getState().watches).toBeNull();
    useApp.getState().setWatches([watch(1)]);
    expect(useApp.getState().watches).toHaveLength(1);
    useApp.getState().setWatches([]);
    expect(useApp.getState().watches).toEqual([]);
  });
});
