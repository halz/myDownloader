import type { TFn } from './i18n';
import { splitInterval } from './watch';

/** "30 分ごと" / "1 時間ごと" / "1 時間 30 分ごと" */
export function formatInterval(minutes: number, t: TFn): string {
  const { h, m } = splitInterval(minutes);
  if (h === 0) return t('watch.interval.min', { m });
  if (m === 0) return t('watch.interval.hour', { h });
  return t('watch.interval.hm', { h, m });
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
