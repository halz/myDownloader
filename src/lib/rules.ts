import type { AiSettings, FolderRule, RuleCondition, RuleField, RuleOp, Settings } from './types';

export const RULE_FIELDS: RuleField[] = ['fileName', 'workTitle', 'packageName', 'extension', 'sourceUrl', 'author', 'publisher'];
export const RULE_OPS: RuleOp[] = ['contains', 'equals', 'startsWith', 'endsWith', 'regex'];
/** Fields only known after the AI step; a rule using one never matches before it. */
export const AI_FIELDS: readonly RuleField[] = ['author', 'publisher'];
export const isAiField = (f: RuleField): boolean => AI_FIELDS.includes(f);

export const DEST_PLACEHOLDERS = ['title', 'volume', 'author', 'publisher', 'package'] as const;
export const NAME_PLACEHOLDERS = ['title', 'volume', 'volume2', 'author', 'publisher'] as const;

export type RuleErrorCode = 'nameEmpty' | 'noConditions' | 'valueEmpty' | 'destEmpty' | 'relative' | 'placeholder';

export interface RuleErrors {
  name?: RuleErrorCode;
  conditions: (RuleErrorCode | undefined)[];
  destDir?: RuleErrorCode;
  /** The offending placeholder when `destDir` is 'placeholder'. */
  detail?: string;
}

export const hasRuleErrors = (e: RuleErrors): boolean => !!e.name || !!e.destDir || e.conditions.some(Boolean);

/**
 * A folder the backend accepts: absolute on POSIX (`/x`), Windows drive
 * (`C:\x`, `C:/x`) or UNC (`\\host\x`), or the home folder written as `~`,
 * `~/x` or `~\x` (the backend expands it; `~name` is not accepted).
 */
export function isAbsolutePath(p: string): boolean {
  return /^(\/|[A-Za-z]:[\\/]|\\\\|~$|~[\\/])/.test(p.trim());
}

/** First `{name}` in `s` that is not in `allowed`, or null. */
export function unknownPlaceholder(s: string, allowed: readonly string[]): string | null {
  for (const m of s.matchAll(/\{([^{}]*)\}/g)) if (!allowed.includes(m[1]!)) return m[0];
  return null;
}

/**
 * Only an empty value is judged here. Regular expressions are compiled by the
 * backend with Rust's `regex` crate, whose syntax differs from JavaScript's
 * (`(?i)` is valid, lookaround and backreferences are not), so the UI does
 * not guess: a rejection from the backend is shown instead.
 */
export function validateCondition(c: RuleCondition): RuleErrorCode | undefined {
  return c.value.trim() === '' ? 'valueEmpty' : undefined;
}

/**
 * Finds the rule a backend rejection names. The backend writes
 * `Folder rule "<name>": <reason>` (or `Folder rule <n>: <reason>` for an
 * unnamed rule, n counting from 1). Returns the rule index and the reason, or
 * null when the text does not name a rule.
 */
export function locateRuleError(message: string, rules: readonly FolderRule[]): { index: number; text: string } | null {
  const m = /Folder rule (?:"([^"]*)"|(\d+)): ([\s\S]*)$/.exec(message);
  if (!m) return null;
  const text = m[3]!.trim();
  if (m[1] !== undefined) {
    const index = rules.findIndex((r) => r.name.trim() === m[1]!.trim());
    return index >= 0 ? { index, text } : null;
  }
  const index = Number(m[2]) - 1;
  return index >= 0 && index < rules.length ? { index, text } : null;
}

export function validateRule(rule: FolderRule): RuleErrors {
  const e: RuleErrors = { conditions: rule.conditions.map(validateCondition) };
  if (rule.name.trim() === '') e.name = 'nameEmpty';
  if (rule.conditions.length === 0) e.conditions = ['noConditions'];
  const d = rule.destDir.trim();
  if (d === '') e.destDir = 'destEmpty';
  else if (!isAbsolutePath(d)) e.destDir = 'relative';
  else {
    const bad = unknownPlaceholder(d, DEST_PLACEHOLDERS);
    if (bad) {
      e.destDir = 'placeholder';
      e.detail = bad;
    }
  }
  return e;
}

export type AiErrorCode = 'stagingEmpty' | 'relative' | 'templateEmpty' | 'placeholder';
export interface AiErrors {
  stagingDir?: AiErrorCode;
  renameTemplate?: AiErrorCode;
  renameTemplateNoVolume?: AiErrorCode;
  detail?: string;
}
export const hasAiErrors = (e: AiErrors): boolean => !!(e.stagingDir || e.renameTemplate || e.renameTemplateNoVolume);

/** Staging folder and templates are only checked strictly while the AI step is on. */
export function validateAi(ai: AiSettings): AiErrors {
  const e: AiErrors = {};
  const sd = ai.stagingDir.trim();
  if (sd === '') {
    if (ai.enabled) e.stagingDir = 'stagingEmpty';
  } else if (!isAbsolutePath(sd)) e.stagingDir = 'relative';
  for (const k of ['renameTemplate', 'renameTemplateNoVolume'] as const) {
    const v = ai[k];
    if (v.trim() === '') {
      if (ai.enabled) e[k] = 'templateEmpty';
      continue;
    }
    const bad = unknownPlaceholder(v, NAME_PLACEHOLDERS);
    if (bad) {
      e[k] = 'placeholder';
      e.detail = bad;
    }
  }
  return e;
}

/** Everything the settings screen needs to block saving. */
export function validateSettings(s: Settings): { rules: Record<string, RuleErrors>; ai: AiErrors; ok: boolean } {
  const rules: Record<string, RuleErrors> = {};
  let ok = true;
  for (const r of s.folderRules) {
    const e = validateRule(r);
    rules[r.id] = e;
    if (hasRuleErrors(e)) ok = false;
  }
  const ai = validateAi(s.ai);
  if (hasAiErrors(ai)) ok = false;
  return { rules, ai, ok };
}

let seq = 0;
export function newRule(): FolderRule {
  return {
    id: `rule-${Date.now().toString(36)}-${(seq++).toString(36)}`,
    name: '',
    enabled: true,
    conditions: [{ field: 'workTitle', op: 'contains', value: '' }],
    destDir: '',
  };
}

/** Moves item `i` by `d` positions; out-of-range moves return the same array. */
export function moveItem<T>(list: readonly T[], i: number, d: number): T[] {
  const j = i + d;
  if (i < 0 || i >= list.length || j < 0 || j >= list.length) return list as T[];
  const a = list.slice();
  [a[i], a[j]] = [a[j]!, a[i]!];
  return a;
}
