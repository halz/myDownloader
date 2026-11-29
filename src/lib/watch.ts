import type { WatchPage } from './types';

export const MIN_INTERVAL = 15;
export const INTERVAL_PRESETS = [15, 30, 60, 180, 360, 720, 1440];

/** Parses the interval field; null when it is not a whole number of at least the minimum. */
export function parseInterval(raw: string): number | null {
  if (!/^\d+$/.test(raw.trim())) return null;
  const n = Number(raw);
  return n >= MIN_INTERVAL ? n : null;
}

export type WatchStatus = 'error' | 'disabled' | 'ok' | 'never';
export function watchStatus(w: Pick<WatchPage, 'enabled' | 'lastError' | 'lastCheckedAt'>): WatchStatus {
  if (w.lastError) return 'error';
  if (!w.enabled) return 'disabled';
  return w.lastCheckedAt == null ? 'never' : 'ok';
}

/** "90" -> "1時間30分" style parts for the table: [hours, minutes]. */
export function splitInterval(minutes: number): { h: number; m: number } {
  return { h: Math.floor(minutes / 60), m: minutes % 60 };
}

export function isHttpUrl(s: string): boolean {
  try {
    const u = new URL(s.trim());
    return u.protocol === 'http:' || u.protocol === 'https:';
  } catch {
    return false;
  }
}
