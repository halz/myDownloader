import { describe, expect, it } from 'vitest';
import { pad2, previewDestDir, previewTemplate, sanitizeName } from './template';
import { presetFor } from './aiPresets';
import { MIN_INTERVAL, parseInterval, watchStatus, isHttpUrl } from './watch';

const v = { title: 'サンプル', volume: '3', author: '架空 太郎', publisher: 'ダミー書房' };

describe('previewTemplate', () => {
  it('fills all placeholders', () => {
    expect(previewTemplate('[{publisher}] {title} 第{volume}巻 ({author})', v)).toBe('[ダミー書房] サンプル 第3巻 (架空 太郎)');
  });
  it('pads volume2 to two digits, also in ranges', () => {
    expect(previewTemplate('{title} {volume2}', v)).toBe('サンプル 03');
    expect(previewTemplate('{volume2}', { ...v, volume: '12' })).toBe('12');
    expect(previewTemplate('{volume2}', { ...v, volume: '1-10' })).toBe('01-10');
    expect(pad2('7')).toBe('07');
  });
  it('uses _ for an empty value and keeps unknown placeholders visible', () => {
    expect(previewTemplate('{title} {volume}', { ...v, volume: '' })).toBe('サンプル _');
    expect(previewTemplate('{title} {oops}', v)).toBe('サンプル {oops}');
  });
  it('makes values safe for a file name', () => {
    expect(previewTemplate('{title}', { ...v, title: 'A/B: C?' })).toBe('A_B_ C_');
    expect(sanitizeName('  name. ')).toBe('name');
  });
});

describe('previewDestDir', () => {
  it('fills the four folder placeholders', () => {
    expect(previewDestDir('/books/{publisher}/{title}/{volume}', v)).toBe('/books/ダミー書房/サンプル/3');
    expect(previewDestDir('/books/{author}', { ...v, author: '' })).toBe('/books/_');
  });
});

describe('presetFor', () => {
  it('recognises the presets and falls back to custom', () => {
    expect(presetFor('https://api.openai.com/v1')).toBe('openai');
    expect(presetFor('http://localhost:11434/v1/')).toBe('ollama');
    expect(presetFor('http://localhost:1234/v1')).toBe('lmstudio');
    expect(presetFor('http://example.test/v1')).toBe('custom');
    expect(presetFor('')).toBe('custom');
  });
});

describe('watch helpers', () => {
  it('parses the interval with the minimum', () => {
    expect(MIN_INTERVAL).toBe(15);
    expect(parseInterval('15')).toBe(15);
    expect(parseInterval(' 60 ')).toBe(60);
    expect(parseInterval('14')).toBeNull();
    expect(parseInterval('')).toBeNull();
    expect(parseInterval('1.5')).toBeNull();
    expect(parseInterval('abc')).toBeNull();
  });
  it('derives the status', () => {
    const base = { enabled: true, lastError: null, lastCheckedAt: 1 as number | null };
    expect(watchStatus(base)).toBe('ok');
    expect(watchStatus({ ...base, lastCheckedAt: null })).toBe('never');
    expect(watchStatus({ ...base, enabled: false })).toBe('disabled');
    expect(watchStatus({ ...base, lastError: 'x', enabled: false })).toBe('error');
  });
  it('checks URLs', () => {
    expect(isHttpUrl('https://a.test/x')).toBe(true);
    expect(isHttpUrl('ftp://a.test')).toBe(false);
    expect(isHttpUrl('nope')).toBe(false);
  });
});
