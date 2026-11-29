import type { TFn } from './i18n';
import { splitInterval } from './watch';

/** "30 分ごと" / "1 時間ごと" / "1 時間 30 分ごと" */
export function formatInterval(minutes: number, t: TFn): string {
  const { h, m } = splitInterval(minutes);
  if (h === 0) return t('watch.interval.min', { m });
  if (m === 0) return t('watch.interval.hour', { h });
  return t('watch.interval.hm', { h, m });
}
