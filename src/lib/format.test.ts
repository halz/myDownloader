import { describe, expect, it } from 'vitest';
import { daysUntil, formatCountdown, etaSeconds, formatBytes, formatDate, formatDateTime, formatEta, formatSpeed, percent } from './format';

describe('formatBytes', () => {
  it('uses binary units with adaptive precision', () => {
    expect(formatBytes(0)).toBe('—');
    expect(formatBytes(0, { zero: '0 B' })).toBe('0 B');
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(1024)).toBe('1.00 KB');
    expect(formatBytes(1536)).toBe('1.50 KB');
    expect(formatBytes(10 * 1024 * 1024)).toBe('10.0 MB');
    expect(formatBytes(123 * 1024 ** 2)).toBe('123 MB');
    expect(formatBytes(1.5 * 1024 ** 3)).toBe('1.50 GB');
    expect(formatBytes(2 * 1024 ** 4)).toBe('2.00 TB');
  });
  it('handles unknown and invalid values', () => {
    expect(formatBytes(null)).toBe('—');
    expect(formatBytes(undefined)).toBe('—');
    expect(formatBytes(NaN)).toBe('—');
    expect(formatBytes(-5)).toBe('—');
  });
});

describe('formatSpeed', () => {
  it('appends /s and hides zero', () => {
    expect(formatSpeed(0)).toBe('—');
    expect(formatSpeed(5 * 1024 * 1024)).toBe('5.00 MB/s');
    expect(formatSpeed(900)).toBe('900 B/s');
  });
});

describe('formatEta', () => {
  it('formats m:ss, h:mm:ss and days', () => {
    expect(formatEta(0)).toBe('0:00');
    expect(formatEta(45)).toBe('0:45');
    expect(formatEta(125)).toBe('2:05');
    expect(formatEta(3600)).toBe('1:00:00');
    expect(formatEta(3725)).toBe('1:02:05');
    expect(formatEta(2 * 86400 + 3 * 3600 + 10)).toBe('2d 3h');
  });
  it('is a dash when unknown', () => {
    expect(formatEta(null)).toBe('—');
    expect(formatEta(Infinity)).toBe('—');
    expect(formatEta(-1)).toBe('—');
  });
});

describe('etaSeconds / percent', () => {
  it('computes remaining time', () => {
    expect(etaSeconds(1000, 500, 100)).toBe(5);
    expect(etaSeconds(1000, 500, 0)).toBeNull();
    expect(etaSeconds(0, 0, 100)).toBeNull();
    expect(etaSeconds(1000, 1200, 100)).toBe(0);
  });
  it('floors and clamps percent', () => {
    expect(percent(0, 0)).toBe(0);
    expect(percent(999, 1000)).toBe(99);
    expect(percent(1000, 1000)).toBe(100);
    expect(percent(2000, 1000)).toBe(100);
  });
});

describe('dates', () => {
  const ts = new Date(2025, 0, 5, 13, 7).getTime() / 1000;
  it('formats local dates', () => {
    expect(formatDate(ts)).toBe('2025-01-05');
    expect(formatDateTime(ts)).toBe('2025-01-05 13:07');
    expect(formatDate(null)).toBe('—');
    expect(formatDate(0)).toBe('—');
  });
  it('counts days until', () => {
    const now = new Date(2025, 0, 1, 0, 0).getTime();
    expect(daysUntil(new Date(2025, 0, 11, 0, 0).getTime() / 1000, now)).toBe(10);
    expect(daysUntil(new Date(2024, 11, 30, 0, 0).getTime() / 1000, now)).toBe(-2);
  });
});

describe('formatCountdown', () => {
  it('formats m:ss and h:mm:ss, never negative', () => {
    expect(formatCountdown(65)).toBe('1:05');
    expect(formatCountdown(0.2)).toBe('0:01');
    expect(formatCountdown(3725)).toBe('1:02:05');
    expect(formatCountdown(-5)).toBe('0:00');
  });
});
