import { describe, expect, it } from 'vitest';
import { isUnverified, pausableIds, retryableIds, startableIds } from './itemActions';
import type { DownloadItem, ItemState } from './types';

const it_ = (id: number, state: ItemState, verified = false): DownloadItem => ({
  id,
  packageId: 1,
  fileId: `f${id}`,
  url: '',
  name: `f${id}`,
  relativeDir: '',
  size: 1,
  downloaded: 0,
  state,
  error: null,
  speed: 0,
  verified,
});
const all = (['queued', 'resolving', 'downloading', 'verifying', 'paused', 'completed', 'failed'] as ItemState[]).map((s, i) => it_(i + 1, s));

describe('start enablement', () => {
  it('start covers paused and failed items only', () => {
    expect(startableIds(all)).toEqual([5, 7]);
  });
  it('is empty when nothing can be started', () => {
    expect(startableIds([it_(1, 'queued'), it_(2, 'completed')])).toEqual([]);
  });
  it('retry stays failed-only and pause covers active items', () => {
    expect(retryableIds(all)).toEqual([7]);
    expect(pausableIds(all)).toEqual([1, 2, 3, 4]);
  });
});

describe('isUnverified', () => {
  it('marks completed unverified files only while verification is on', () => {
    expect(isUnverified(it_(1, 'completed', false), true)).toBe(true);
    expect(isUnverified(it_(1, 'completed', false), false)).toBe(false);
    expect(isUnverified(it_(1, 'completed', true), true)).toBe(false);
    expect(isUnverified(it_(1, 'downloading', false), true)).toBe(false);
  });
});
