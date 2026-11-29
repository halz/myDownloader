import { describe, expect, it } from 'vitest';
import { en, ja, translate } from './i18n';

describe('i18n dictionaries', () => {
  it('have identical keys in ja and en', () => {
    expect(Object.keys(en).sort()).toEqual(Object.keys(ja).sort());
  });
  it('have no empty values and matching placeholders', () => {
    const ph = (s: string) => (s.match(/\{\w+\}/g) ?? []).sort().join(',');
    for (const k of Object.keys(ja) as (keyof typeof ja)[]) {
      expect(ja[k].length, k).toBeGreaterThan(0);
      expect(en[k].length, k).toBeGreaterThan(0);
      expect(ph(en[k]), `placeholders of ${k}`).toBe(ph(ja[k]));
    }
  });
  it('interpolates params', () => {
    expect(translate('en', 'dl.copied', { n: 3 })).toBe('Copied 3 links');
    expect(translate('ja', 'dl.selected', { n: 2 })).toBe('2 行選択');
  });
});
