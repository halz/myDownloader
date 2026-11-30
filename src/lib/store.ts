import { create } from 'zustand';
import { getTarget } from './ipc';
import type {
  AccountState,
  ApiStatus,
  DownloadItem,
  DownloadPackage,
  ExtractEvent,
  ItemState,
  Language,
  ProgressEvent,
  Settings,
  WatchPage,
} from './types';

/** A package without its items; items live in `itemsById` so progress ticks touch only what changed. */
export type PkgMeta = Omit<DownloadPackage, 'items'> & { itemIds: number[] };

export interface Agg {
  total: number;
  size: number;
  downloaded: number;
  speed: number;
  counts: Record<ItemState, number>;
  /** Package level state derived from its items. */
  status: ItemState;
}

const STATES: ItemState[] = ['queued', 'resolving', 'downloading', 'verifying', 'paused', 'completed', 'failed'];

export function emptyCounts(): Record<ItemState, number> {
  return { queued: 0, resolving: 0, downloading: 0, verifying: 0, paused: 0, completed: 0, failed: 0 };
}

export function computeAgg(itemIds: readonly number[], itemsById: Readonly<Record<number, DownloadItem>>): Agg {
  const counts = emptyCounts();
  let size = 0;
  let downloaded = 0;
  let speed = 0;
  let total = 0;
  for (const id of itemIds) {
    const it = itemsById[id];
    if (!it) continue;
    total++;
    counts[it.state]++;
    size += it.size;
    // While verifying, `downloaded` is the progress of the join / MD5 pass
    // (the file itself is complete), so it must not pull the total back.
    downloaded += (it.state === 'completed' || it.state === 'verifying') && it.size > 0 ? it.size : it.downloaded;
    speed += it.speed;
  }
  let status: ItemState = 'queued';
  if (total === 0) status = 'paused';
  else if (counts.downloading > 0) status = 'downloading';
  else if (counts.resolving > 0) status = 'resolving';
  else if (counts.verifying > 0) status = 'verifying';
  else if (counts.completed === total) status = 'completed';
  else if (counts.failed > 0) status = 'failed';
  else if (counts.queued > 0) status = 'queued';
  else status = 'paused';
  return { total, size, downloaded, speed, counts, status };
}

function aggEqual(a: Agg, b: Agg): boolean {
  if (a.total !== b.total || a.size !== b.size || a.downloaded !== b.downloaded || a.speed !== b.speed || a.status !== b.status)
    return false;
  return STATES.every((s) => a.counts[s] === b.counts[s]);
}

function itemEqual(a: DownloadItem, b: DownloadItem): boolean {
  return (
    a.id === b.id &&
    a.packageId === b.packageId &&
    a.fileId === b.fileId &&
    a.url === b.url &&
    a.name === b.name &&
    a.relativeDir === b.relativeDir &&
    a.size === b.size &&
    a.downloaded === b.downloaded &&
    a.state === b.state &&
    a.error === b.error &&
    a.speed === b.speed &&
    a.verified === b.verified &&
    a.aiState === b.aiState &&
    a.aiError === b.aiError
  );
}

function metaEqual(a: PkgMeta, b: PkgMeta): boolean {
  return (
    a.id === b.id &&
    a.name === b.name &&
    a.destDir === b.destDir &&
    a.createdAt === b.createdAt &&
    a.hasPassword === b.hasPassword &&
    a.extractState === b.extractState &&
    a.extractProgress === b.extractProgress &&
    a.extractError === b.extractError &&
    a.itemIds.length === b.itemIds.length &&
    a.itemIds.every((v, i) => v === b.itemIds[i])
  );
}

export interface DownloadsState {
  loaded: boolean;
  packages: PkgMeta[];
  itemsById: Record<number, DownloadItem>;
  aggs: Record<number, Agg>;
  totalSpeed: number;
  /** File currently being extracted, per package. */
  extractFile: Record<number, string | null>;
}

export const initialDownloads: DownloadsState = {
  loaded: false,
  packages: [],
  itemsById: {},
  aggs: {},
  totalSpeed: 0,
  extractFile: {},
};

/** Pure: replaces the list, reusing previous object identities when nothing changed. */
export function replacePackages(prev: DownloadsState, list: DownloadPackage[]): DownloadsState {
  const itemsById: Record<number, DownloadItem> = {};
  const packages: PkgMeta[] = [];
  const aggs: Record<number, Agg> = {};
  let changedPackages = list.length !== prev.packages.length;
  list.forEach((p, idx) => {
    const itemIds: number[] = [];
    for (const it of p.items) {
      const old = prev.itemsById[it.id];
      itemsById[it.id] = old && itemEqual(old, it) ? old : it;
      itemIds.push(it.id);
    }
    const { items: _items, ...rest } = p;
    void _items;
    const meta: PkgMeta = { ...rest, itemIds };
    const oldMeta = prev.packages[idx];
    const reused = oldMeta && metaEqual(oldMeta, meta) ? oldMeta : meta;
    if (reused !== oldMeta) changedPackages = true;
    packages.push(reused);
    const agg = computeAgg(itemIds, itemsById);
    const oldAgg = prev.aggs[p.id];
    aggs[p.id] = oldAgg && aggEqual(oldAgg, agg) ? oldAgg : agg;
  });
  let totalSpeed = 0;
  for (const id in aggs) totalSpeed += aggs[id]!.speed;
  return {
    ...prev,
    loaded: true,
    packages: changedPackages ? packages : prev.packages,
    itemsById,
    aggs,
    totalSpeed: Math.max(totalSpeed, 0),
  };
}

/** Pure: applies a `downloads:progress` delta in place; only touched items/packages get new identities. */
export function applyProgressDelta(prev: DownloadsState, ev: ProgressEvent): DownloadsState {
  let itemsById: Record<number, DownloadItem> | null = null;
  const touched = new Set<number>();
  for (const u of ev.items) {
    const cur = (itemsById ?? prev.itemsById)[u.id];
    if (!cur) continue;
    if (cur.downloaded === u.downloaded && cur.speed === u.speed && cur.state === u.state) continue;
    if (!itemsById) itemsById = { ...prev.itemsById };
    itemsById[u.id] = { ...cur, downloaded: u.downloaded, speed: u.speed, state: u.state };
    touched.add(cur.packageId);
  }
  if (!itemsById) return prev.totalSpeed === ev.totalSpeed ? prev : { ...prev, totalSpeed: ev.totalSpeed };
  const aggs = { ...prev.aggs };
  for (const p of prev.packages) {
    if (!touched.has(p.id)) continue;
    const agg = computeAgg(p.itemIds, itemsById);
    const old = prev.aggs[p.id];
    aggs[p.id] = old && aggEqual(old, agg) ? old : agg;
  }
  return { ...prev, itemsById, aggs, totalSpeed: ev.totalSpeed };
}

/** Pure: applies an `extract:progress` event to the package it names. */
export function applyExtractEvent(prev: DownloadsState, ev: ExtractEvent): DownloadsState {
  const idx = prev.packages.findIndex((p) => p.id === ev.packageId);
  if (idx < 0) return prev;
  const old = prev.packages[idx]!;
  const next: PkgMeta = { ...old, extractState: ev.state, extractProgress: ev.progress, extractError: ev.error };
  const packages = prev.packages.slice();
  packages[idx] = next;
  return { ...prev, packages, extractFile: { ...prev.extractFile, [ev.packageId]: ev.currentFile } };
}

function watchEqual(a: WatchPage, b: WatchPage): boolean {
  return (Object.keys(a) as (keyof WatchPage)[]).every((k) => a[k] === b[k]) && Object.keys(a).length === Object.keys(b).length;
}

/** Pure: replaces the watch list, keeping the identity of entries that did not change. */
export function replaceWatches(prev: WatchPage[] | null, list: WatchPage[]): WatchPage[] {
  if (!prev) return list;
  const out = list.map((w) => {
    const old = prev.find((x) => x.id === w.id);
    return old && watchEqual(old, w) ? old : w;
  });
  return out.length === prev.length && out.every((w, i) => w === prev[i]) ? prev : out;
}

export function apiStatusEqual(a: ApiStatus | null, b: ApiStatus | null): boolean {
  return a === b || (!!a && !!b && a.available === b.available && a.message === b.message && a.retryAt === b.retryAt);
}

interface AppState extends DownloadsState {
  account: AccountState | null;
  /** The settings of the PC being operated (this PC or a remote host). */
  settings: Settings | null;
  /**
   * The language of this device's screen. It follows this PC's own settings;
   * the settings of a remote PC never change it.
   */
  language: Language;
  setLanguage: (l: Language) => void;
  /** Forgets everything loaded from the previous target; the screens reload. */
  resetTarget: () => void;
  /** Rapidgator API hold; null until loaded. The banner shows while `available` is false. */
  apiStatus: ApiStatus | null;
  /** Watched pages; null until loaded. */
  watches: WatchPage[] | null;
  setWatches: (list: WatchPage[]) => void;
  setApiStatus: (s: ApiStatus) => void;
  setAccount: (a: AccountState) => void;
  setSettings: (s: Settings) => void;
  setPackages: (list: DownloadPackage[]) => void;
  applyProgress: (ev: ProgressEvent) => void;
  applyExtract: (ev: ExtractEvent) => void;
}

export const useApp = create<AppState>((set) => ({
  ...initialDownloads,
  account: null,
  settings: null,
  language: 'ja',
  setLanguage: (language) => set({ language }),
  resetTarget: () => set({ ...initialDownloads, account: null, settings: null, apiStatus: null, watches: null }),
  apiStatus: null,
  watches: null,
  setWatches: (list) => set((s) => ({ watches: replaceWatches(s.watches, list) })),
  setApiStatus: (apiStatus) => set((s) => (apiStatusEqual(s.apiStatus, apiStatus) ? s : { apiStatus })),
  setAccount: (account) => set({ account }),
  setSettings: (settings) => set((s) => ({ settings, language: getTarget() === null ? settings.language : s.language })),
  setPackages: (list) => set((s) => replacePackages(s, list)),
  applyProgress: (ev) => set((s) => applyProgressDelta(s, ev)),
  applyExtract: (ev) => set((s) => applyExtractEvent(s, ev)),
}));
