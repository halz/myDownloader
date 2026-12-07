import type { TFn } from './i18n';
import { splitInterval } from './watch';

/** "1 日 6 時間" / "30 分": the length of an interval, without "every". */
export function formatIntervalSpan(minutes: number, t: TFn): string {
  const { d, h, m } = splitInterval(minutes);
  const parts: string[] = [];
  if (d > 0) parts.push(t('watch.interval.d', { n: d }));
  if (h > 0) parts.push(t('watch.interval.h', { n: h }));
  if (m > 0 || parts.length === 0) parts.push(t('watch.interval.m', { n: m }));
  return parts.join(' ');
}

/** "3 日ごと" / "1 日 6 時間ごと" / "2 時間ごと" / "30 分ごと" */
export function formatInterval(minutes: number, t: TFn): string {
  return t('watch.interval.every', { span: formatIntervalSpan(minutes, t) });
}

/** The text after a skipped count, '' when nothing was held back. */
const skippedSuffix = (skipped: number, t: TFn): string => (skipped > 0 ? t('watch.skippedSuffix', { s: skipped }) : '');

/** Toast after adding a watch, from the returned `WatchPage`: how many were queued and how many held back. */
export function watchCreatedMessage(w: { addedLinks: number; skippedLinks: number }, t: TFn): string {
  const base = w.addedLinks > 0 ? t('watch.createdQueued', { n: w.addedLinks }) : t('watch.createdNone');
  return base + skippedSuffix(w.skippedLinks, t);
}

/** Toast for the `watches:added` event. */
export function watchAddedMessage(ev: { title: string; count: number; skipped: number }, t: TFn): string {
  return t('watch.added.toast', { title: ev.title, n: ev.count }) + skippedSuffix(ev.skipped, t);
}
