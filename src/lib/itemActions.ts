import type { DownloadItem } from './types';

/**
 * Which items each toolbar / menu action applies to. `start_items` queues
 * paused and failed items (see the contract), so 開始 covers both; 再試行
 * (`retry_items`) stays available for failed items only.
 */
export const isStartable = (i: Pick<DownloadItem, 'state'>): boolean => i.state === 'paused' || i.state === 'failed';
export const isPausable = (i: Pick<DownloadItem, 'state'>): boolean =>
  i.state === 'queued' || i.state === 'resolving' || i.state === 'downloading' || i.state === 'verifying';
export const isRetryable = (i: Pick<DownloadItem, 'state'>): boolean => i.state === 'failed';

export const startableIds = (items: readonly DownloadItem[]): number[] => items.filter(isStartable).map((i) => i.id);
export const pausableIds = (items: readonly DownloadItem[]): number[] => items.filter(isPausable).map((i) => i.id);
export const retryableIds = (items: readonly DownloadItem[]): number[] => items.filter(isRetryable).map((i) => i.id);

/** True for a finished file that is shown as 未検証: verification is on but this file was not checked. */
export const isUnverified = (i: Pick<DownloadItem, 'state' | 'verified'>, verifyMd5: boolean): boolean =>
  verifyMd5 && i.state === 'completed' && !i.verified;

/** AI step failed: the file waits in the staging folder and can be retried or finished by hand. */
export const isAiRetryable = (i: Pick<DownloadItem, 'aiState'>): boolean => i.aiState === 'failed';
export const aiRetryableIds = (items: readonly DownloadItem[]): number[] => items.filter(isAiRetryable).map((i) => i.id);
/** Finishing by hand makes sense for failed files and for ones still waiting. */
export const isAiResolvable = (i: Pick<DownloadItem, 'aiState'>): boolean => i.aiState === 'failed' || i.aiState === 'pending';
