import { describe, expect, it } from 'vitest';
import { canApplyRename, countProblems, countRenamable, shouldCloseAfterApply } from './rename';

const rows = (...s: ('ok' | 'unchanged' | 'conflict' | 'invalid' | 'busy' | 'failed')[]) => s.map((status) => ({ status }));
const base = { find: 'a', rows: rows('ok'), loading: false, busy: false, applied: false };

describe('rename dialog state', () => {
  it('counts the rows that will be renamed and the problems', () => {
    const r = rows('ok', 'ok', 'unchanged', 'conflict', 'busy');
    expect(countRenamable(r)).toBe(2);
    expect(countProblems(r)).toBe(2);
  });
  it('enables apply only with a search text, a current preview and at least one ok row', () => {
    expect(canApplyRename(base)).toBe(true);
    expect(canApplyRename({ ...base, find: '' })).toBe(false);
    expect(canApplyRename({ ...base, loading: true })).toBe(false);
    expect(canApplyRename({ ...base, busy: true })).toBe(false);
    expect(canApplyRename({ ...base, applied: true })).toBe(false);
    expect(canApplyRename({ ...base, rows: rows('conflict', 'unchanged', 'busy', 'invalid') })).toBe(false);
    expect(canApplyRename({ ...base, rows: [] })).toBe(false);
  });
  it('closes after applying only when nothing was left over (unchanged rows do not count)', () => {
    expect(shouldCloseAfterApply(rows('ok', 'unchanged'))).toBe(true);
    expect(shouldCloseAfterApply(rows('ok', 'conflict'))).toBe(false);
    expect(shouldCloseAfterApply(rows('failed'))).toBe(false);
  });
});
