/** Number/date formatters. Pure and language independent unless noted. */

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'] as const;
const DASH = '—';

/** Binary units (1 KB = 1024 B), JDownloader style. 0/unknown renders as an em dash. */
export function formatBytes(bytes: number | null | undefined, opts: { zero?: string } = {}): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes < 0) return DASH;
  if (bytes === 0) return opts.zero ?? DASH;
  let v = bytes;
  let i = 0;
  while (v >= 1024 && i < UNITS.length - 1) {
    v /= 1024;
    i++;
  }
  if (i === 0) return `${Math.round(v)} B`;
  const digits = v >= 100 ? 0 : v >= 10 ? 1 : 2;
  return `${v.toFixed(digits)} ${UNITS[i]}`;
}

/** Bytes per second. 0 renders as an em dash. */
export function formatSpeed(bps: number | null | undefined): string {
  if (bps == null || !Number.isFinite(bps) || bps <= 0) return DASH;
  return `${formatBytes(bps)}/s`;
}

/** Remaining time as m:ss, h:mm:ss or "Nd Nh". Unknown/infinite renders as an em dash. */
export function formatEta(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds) || seconds < 0) return DASH;
  const s = Math.round(seconds);
  const d = Math.floor(s / 86400);
  const h = Math.floor((s % 86400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}:${pad(m)}:${pad(sec)}`;
  return `${m}:${pad(sec)}`;
}

/** ETA in seconds for the remaining bytes at the current speed, or null when unknown. */
export function etaSeconds(size: number, downloaded: number, speed: number): number | null {
  if (!(speed > 0) || !(size > 0)) return null;
  return Math.max(0, (size - downloaded) / speed);
}

/** Whole percent 0..100; 0 when the size is unknown. */
export function percent(downloaded: number, size: number): number {
  if (!(size > 0)) return 0;
  return Math.max(0, Math.min(100, Math.floor((downloaded / size) * 100)));
}

const p2 = (n: number) => String(n).padStart(2, '0');

/** Local date as YYYY-MM-DD from unix seconds. */
export function formatDate(unixSeconds: number | null | undefined): string {
  if (unixSeconds == null || !Number.isFinite(unixSeconds) || unixSeconds <= 0) return DASH;
  const d = new Date(unixSeconds * 1000);
  return `${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())}`;
}

/** Local date and time as YYYY-MM-DD HH:mm from unix seconds. */
export function formatDateTime(unixSeconds: number | null | undefined): string {
  if (unixSeconds == null || !Number.isFinite(unixSeconds) || unixSeconds <= 0) return DASH;
  const d = new Date(unixSeconds * 1000);
  return `${formatDate(unixSeconds)} ${p2(d.getHours())}:${p2(d.getMinutes())}`;
}

/** Whole days from `now` until `unixSeconds` (negative when past). */
export function daysUntil(unixSeconds: number, nowMs: number = Date.now()): number {
  return Math.ceil((unixSeconds * 1000 - nowMs) / 86_400_000);
}

/** Local clock time HH:mm:ss from unix seconds. */
export function formatClock(unixSeconds: number): string {
  const d = new Date(unixSeconds * 1000);
  return `${p2(d.getHours())}:${p2(d.getMinutes())}:${p2(d.getSeconds())}`;
}

/** Remaining time as m:ss (h:mm:ss from one hour); 0:00 once reached. */
export function formatCountdown(seconds: number): string {
  const s = Math.max(0, Math.ceil(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h > 0 ? `${h}:${p2(m)}:${p2(s % 60)}` : `${m}:${p2(s % 60)}`;
}
