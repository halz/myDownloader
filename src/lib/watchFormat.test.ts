import { describe, expect, it } from 'vitest';
import { translate } from './i18n';
import { formatInterval, formatIntervalSpan, watchAddedMessage, watchCreatedMessage } from './watchFormat';
import { MAX_INTERVAL, bestUnit, intervalProblem, parseInterval, splitInterval } from './watch';

const ja = (k: Parameters<typeof translate>[1], p?: Record<string, string | number>) => translate('ja', k, p);
const en = (k: Parameters<typeof translate>[1], p?: Record<string, string | number>) => translate('en', k, p);

describe('watch toasts', () => {
  it('says how many were queued and how many were held back', () => {
    expect(watchCreatedMessage({ addedLinks: 3, skippedLinks: 2 }, ja)).toBe('監視を追加しました。3 件をダウンロードに追加しました (既存または重複のため 2 件は見送り)');
    expect(watchCreatedMessage({ addedLinks: 3, skippedLinks: 0 }, en)).toBe('Watch added. Queued 3 downloads');
  });
  it('says so when nothing was queued', () => {
    expect(watchCreatedMessage({ addedLinks: 0, skippedLinks: 0 }, en)).toBe('Watch added. Nothing was queued');
    expect(watchCreatedMessage({ addedLinks: 0, skippedLinks: 4 }, en)).toContain('4 held back');
  });
  it('builds the watches:added text with the skipped count', () => {
    expect(watchAddedMessage({ title: 'T', count: 2, skipped: 1 }, en)).toBe('Queued 2 new links from "T" (1 held back as existing or duplicate)');
    expect(watchAddedMessage({ title: 'T', count: 2, skipped: 0 }, en)).toBe('Queued 2 new links from "T"');
  });
});

describe('interval display', () => {
  it('formats in days, hours and minutes (ja)', () => {
    expect(formatInterval(30, ja)).toBe('30 分ごと');
    expect(formatInterval(120, ja)).toBe('2 時間ごと');
    expect(formatInterval(90, ja)).toBe('1 時間 30 分ごと');
    expect(formatInterval(4320, ja)).toBe('3 日ごと');
    expect(formatInterval(1800, ja)).toBe('1 日 6 時間ごと');
    expect(formatInterval(1440 + 6 * 60 + 15, ja)).toBe('1 日 6 時間 15 分ごと');
    expect(formatInterval(MAX_INTERVAL, ja)).toBe('366 日ごと');
    expect(formatInterval(43200, ja)).toBe('30 日ごと');
  });
  it('formats in English', () => {
    expect(formatInterval(30, en)).toBe('Every 30 min');
    expect(formatInterval(120, en)).toBe('Every 2 h');
    expect(formatInterval(1800, en)).toBe('Every 1 d 6 h');
    expect(formatInterval(MAX_INTERVAL, en)).toBe('Every 366 d');
  });
  it('has a span without "every" for the toast', () => {
    expect(formatIntervalSpan(1440, ja)).toBe('1 日');
    expect(formatIntervalSpan(1440, en)).toBe('1 d');
  });
  it('splits minutes', () => {
    expect(splitInterval(1800)).toEqual({ d: 1, h: 6, m: 0 });
    expect(splitInterval(527040)).toEqual({ d: 366, h: 0, m: 0 });
  });
});

describe('interval field', () => {
  it('picks the largest unit that divides evenly', () => {
    expect(bestUnit(15)).toEqual({ value: 15, unit: 'min' });
    expect(bestUnit(90)).toEqual({ value: 90, unit: 'min' });
    expect(bestUnit(360)).toEqual({ value: 6, unit: 'hour' });
    expect(bestUnit(1440)).toEqual({ value: 1, unit: 'day' });
    expect(bestUnit(1800)).toEqual({ value: 30, unit: 'hour' });
    expect(bestUnit(527040)).toEqual({ value: 366, unit: 'day' });
  });
  it('accepts 15 minutes to 366 days', () => {
    expect(parseInterval('15', 'min')).toBe(15);
    expect(parseInterval('14', 'min')).toBeNull();
    expect(intervalProblem('14', 'min')).toBe('min');
    expect(parseInterval('1', 'day')).toBe(1440);
    expect(parseInterval('366', 'day')).toBe(527040);
    expect(intervalProblem('367', 'day')).toBe('max');
    expect(intervalProblem('527041', 'min')).toBe('max');
    expect(parseInterval('9000', 'hour')).toBeNull();
  });
  it('rejects anything that is not a whole number', () => {
    for (const bad of ['', ' ', '1.5', '-3', 'a', '1e3']) expect(intervalProblem(bad, 'min'), bad).toBe('format');
  });
});
