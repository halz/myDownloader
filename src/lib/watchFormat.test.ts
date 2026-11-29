import { describe, expect, it } from 'vitest';
import { translate } from './i18n';
import { watchAddedMessage, watchCreatedMessage } from './watchFormat';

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
