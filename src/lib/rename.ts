import type { RenameOptions, RenameRow, RenameStatus } from './types';

/** Whether there is anything to search for; `preview_rename` is not asked before. */
export const hasFind = (o: Pick<RenameOptions, 'find'>): boolean => o.find !== '';

export const countRenamable = (rows: readonly Pick<RenameRow, 'status'>[]): number => rows.filter((r) => r.status === 'ok').length;

/** Rows that were not renamed for a reason the user should see (not merely 'unchanged'). */
export const countProblems = (rows: readonly Pick<RenameRow, 'status'>[]): number =>
  rows.filter((r) => r.status !== 'ok' && r.status !== 'unchanged').length;

/**
 * The apply button is enabled when something is to be searched for, the
 * preview is current (not being fetched, and not already applied) and at
 * least one row will be renamed.
 */
export function canApplyRename(o: { find: string; rows: readonly Pick<RenameRow, 'status'>[]; loading: boolean; busy: boolean; applied: boolean }): boolean {
  return hasFind(o) && !o.loading && !o.busy && !o.applied && countRenamable(o.rows) > 0;
}

/** After applying, the dialog closes only when every row was renamed or had nothing to change. */
export const shouldCloseAfterApply = (rows: readonly Pick<RenameRow, 'status'>[]): boolean => countProblems(rows) === 0;

export const STATUS_KEYS: Record<RenameStatus, 'rename.status.ok' | 'rename.status.unchanged' | 'rename.status.conflict' | 'rename.status.invalid' | 'rename.status.busy' | 'rename.status.failed'> = {
  ok: 'rename.status.ok',
  unchanged: 'rename.status.unchanged',
  conflict: 'rename.status.conflict',
  invalid: 'rename.status.invalid',
  busy: 'rename.status.busy',
  failed: 'rename.status.failed',
};
