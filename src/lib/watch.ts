import type { WatchPage } from './types';

export const MIN_INTERVAL = 15;
/** 366 days. */
export const MAX_INTERVAL = 527040;

export type IntervalUnit = 'min' | 'hour' | 'day';
export const INTERVAL_UNITS: IntervalUnit[] = ['min', 'hour', 'day'];
export const UNIT_MINUTES: Record<IntervalUnit, number> = { min: 1, hour: 60, day: 1440 };

export type IntervalProblem = 'format' | 'min' | 'max';

/** Why the interval field is not valid (a whole number of the unit that lands in 15 min .. 366 days), or null. */
export function intervalProblem(raw: string, unit: IntervalUnit): IntervalProblem | null {
  if (!/^\d+$/.test(raw.trim())) return 'format';
  const minutes = Number(raw.trim()) * UNIT_MINUTES[unit];
  if (minutes < MIN_INTERVAL) return 'min';
  if (minutes > MAX_INTERVAL) return 'max';
  return null;
}

/** The interval in minutes, or null when the field is not valid. */
export function parseInterval(raw: string, unit: IntervalUnit = 'min'): number | null {
  return intervalProblem(raw, unit) === null ? Number(raw.trim()) * UNIT_MINUTES[unit] : null;
}

/** The largest unit that divides the interval evenly, with the number in it (90 -> 90 min, 360 -> 6 h, 4320 -> 3 d). */
export function bestUnit(minutes: number): { value: number; unit: IntervalUnit } {
  if (minutes > 0 && minutes % 1440 === 0) return { value: minutes / 1440, unit: 'day' };
  if (minutes > 0 && minutes % 60 === 0) return { value: minutes / 60, unit: 'hour' };
  return { value: minutes, unit: 'min' };
}

export type WatchStatus = 'error' | 'disabled' | 'ok' | 'never';
export function watchStatus(w: Pick<WatchPage, 'enabled' | 'lastError' | 'lastCheckedAt'>): WatchStatus {
  if (w.lastError) return 'error';
  if (!w.enabled) return 'disabled';
  return w.lastCheckedAt == null ? 'never' : 'ok';
}

/** An interval as days, hours and minutes (each part of the remainder of the larger one). */
export function splitInterval(minutes: number): { d: number; h: number; m: number } {
  return { d: Math.floor(minutes / 1440), h: Math.floor((minutes % 1440) / 60), m: minutes % 60 };
}

export function isHttpUrl(s: string): boolean {
  try {
    const u = new URL(s.trim());
    return u.protocol === 'http:' || u.protocol === 'https:';
  } catch {
    return false;
  }
}
