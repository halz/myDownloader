import { describe, expect, it } from 'vitest';
import { hasRuleErrors, isAbsolutePath, locateRuleError, moveItem, newRule, unknownPlaceholder, validateAi, validateRule, validateSettings } from './rules';
import type { AiSettings, FolderRule, Settings } from './types';

const rule = (over: Partial<FolderRule> = {}): FolderRule => ({
  id: 'r',
  name: 'Novels',
  enabled: true,
  conditions: [{ field: 'workTitle', op: 'contains', value: 'abc' }],
  destDir: '/books/{title}',
  ...over,
});

describe('isAbsolutePath', () => {
  it('accepts POSIX, drive and UNC paths', () => {
    for (const p of ['/a', 'C:\\a', 'D:/a', '\\\\nas\\share']) expect(isAbsolutePath(p), p).toBe(true);
  });
  it('accepts the home folder written with ~ (the backend expands it)', () => {
    for (const p of ['~', '~/books', '~\\books', '  ~/books/{title}  ']) expect(isAbsolutePath(p), p).toBe(true);
  });
  it('rejects relative and empty paths', () => {
    for (const p of ['', 'a/b', './a', '../a', 'books', '~books', '~someone/books', 'a/~/b']) expect(isAbsolutePath(p), p).toBe(false);
  });
});

describe('validateRule', () => {
  it('accepts a good rule', () => {
    expect(hasRuleErrors(validateRule(rule()))).toBe(false);
  });
  it('flags an empty name and an empty value', () => {
    const e = validateRule(rule({ name: ' ', conditions: [{ field: 'fileName', op: 'equals', value: ' ' }] }));
    expect(e.name).toBe('nameEmpty');
    expect(e.conditions).toEqual(['valueEmpty']);
  });
  it('does not judge regex syntax: only an empty value is an error', () => {
    // valid in Rust's regex crate but not in JavaScript
    for (const value of ['(?i)^第\\d+巻$', '(?s)a.b', '(?i:abc)']) {
      expect(validateRule(rule({ conditions: [{ field: 'fileName', op: 'regex', value }] })).conditions, value).toEqual([undefined]);
    }
    // valid in JavaScript but rejected by the backend: left to the backend
    for (const value of ['a(?=b)', '(a)\\1', '(?<!x)y', '(']) {
      expect(validateRule(rule({ conditions: [{ field: 'fileName', op: 'regex', value }] })).conditions, value).toEqual([undefined]);
    }
    expect(validateRule(rule({ conditions: [{ field: 'fileName', op: 'regex', value: ' ' }] })).conditions).toEqual(['valueEmpty']);
  });
  it('accepts the {package} placeholder in a destination', () => {
    expect(validateRule(rule({ destDir: '/b/{package}/{title}' })).destDir).toBeUndefined();
    expect(validateRule(rule({ destDir: '/b/{packge}' })).detail).toBe('{packge}');
  });
  it('accepts a ~ destination', () => {
    expect(validateRule(rule({ destDir: '~/books/{title}' })).destDir).toBeUndefined();
  });
  it('flags an empty or relative destination and unknown placeholders', () => {
    expect(validateRule(rule({ destDir: '' })).destDir).toBe('destEmpty');
    expect(validateRule(rule({ destDir: 'books/{title}' })).destDir).toBe('relative');
    const e = validateRule(rule({ destDir: '/books/{titel}' }));
    expect(e.destDir).toBe('placeholder');
    expect(e.detail).toBe('{titel}');
    expect(validateRule(rule({ destDir: '/b/{title}/{volume}/{author}/{publisher}' })).destDir).toBeUndefined();
  });
  it('needs at least one condition', () => {
    expect(validateRule(rule({ conditions: [] })).conditions).toEqual(['noConditions']);
  });
});

describe('unknownPlaceholder', () => {
  it('finds the first unknown name', () => {
    expect(unknownPlaceholder('{a} {title}', ['title'])).toBe('{a}');
    expect(unknownPlaceholder('{title}', ['title'])).toBeNull();
    expect(unknownPlaceholder('no braces', ['title'])).toBeNull();
  });
});

const ai = (over: Partial<AiSettings> = {}): AiSettings => ({
  enabled: true,
  provider: 'anthropic',
  anthropicModel: 'claude-sonnet-5-5',
  openaiBaseUrl: '',
  openaiModel: '',
  stagingDir: '/stage',
  renameTemplate: '{title} {volume2}',
  renameTemplateNoVolume: '{title}',
  ...over,
});

describe('validateAi', () => {
  it('accepts a good setup', () => {
    expect(validateAi(ai())).toEqual({});
  });
  it('requires an absolute staging folder and templates while enabled', () => {
    expect(validateAi(ai({ stagingDir: '' })).stagingDir).toBe('stagingEmpty');
    expect(validateAi(ai({ stagingDir: 'stage' })).stagingDir).toBe('relative');
    expect(validateAi(ai({ renameTemplate: ' ' })).renameTemplate).toBe('templateEmpty');
  });
  it('is lenient about empty values while disabled but still rejects relative paths', () => {
    expect(validateAi(ai({ enabled: false, stagingDir: '', renameTemplate: '' }))).toEqual({});
    expect(validateAi(ai({ enabled: false, stagingDir: 'stage' })).stagingDir).toBe('relative');
  });
  it('rejects unknown placeholders in templates', () => {
    const e = validateAi(ai({ renameTemplateNoVolume: '{title} {vol}' }));
    expect(e.renameTemplateNoVolume).toBe('placeholder');
    expect(e.detail).toBe('{vol}');
    expect(validateAi(ai({ renameTemplate: '{title} {volume} {volume2} {author} {publisher}' }))).toEqual({});
  });
});

describe('validateSettings', () => {
  const s = (rules: FolderRule[], a = ai()) => ({ folderRules: rules, ai: a }) as unknown as Settings;
  it('is ok for valid rules and ai', () => {
    expect(validateSettings(s([rule()])).ok).toBe(true);
  });
  it('blocks on any broken rule, keyed by rule id', () => {
    const v = validateSettings(s([rule({ id: 'a' }), rule({ id: 'b', destDir: 'x' })]));
    expect(v.ok).toBe(false);
    expect(v.rules.a!.destDir).toBeUndefined();
    expect(v.rules.b!.destDir).toBe('relative');
  });
  it('blocks on broken ai settings', () => {
    expect(validateSettings(s([], ai({ stagingDir: 'x' }))).ok).toBe(false);
  });
});

describe('newRule / moveItem', () => {
  it('creates distinct, incomplete rules', () => {
    const a = newRule();
    const b = newRule();
    expect(a.id).not.toBe(b.id);
    expect(hasRuleErrors(validateRule(a))).toBe(true);
  });
  it('moves within bounds only', () => {
    expect(moveItem([1, 2, 3], 0, 1)).toEqual([2, 1, 3]);
    expect(moveItem([1, 2, 3], 2, -1)).toEqual([1, 3, 2]);
    const l = [1, 2, 3];
    expect(moveItem(l, 0, -1)).toBe(l);
    expect(moveItem(l, 2, 1)).toBe(l);
  });
});

describe('locateRuleError', () => {
  const rules = [rule({ name: 'First' }), rule({ name: '' }), rule({ name: 'Third' })];
  it('finds a rule by the quoted name in the backend text', () => {
    const e = 'Folder rule "Third": invalid regular expression: error: look-around, including look-ahead and look-behind, is not supported';
    expect(locateRuleError(e, rules)).toEqual({ index: 2, text: 'invalid regular expression: error: look-around, including look-ahead and look-behind, is not supported' });
  });
  it('finds an unnamed rule by its 1-based number', () => {
    expect(locateRuleError('Folder rule 2: unknown placeholder {x}', rules)).toEqual({ index: 1, text: 'unknown placeholder {x}' });
  });
  it('works when the text is wrapped by something else', () => {
    expect(locateRuleError('Could not save settings. Folder rule "First": bad', rules)?.index).toBe(0);
  });
  it('returns null for texts that name no rule', () => {
    expect(locateRuleError('Please choose a download folder', rules)).toBeNull();
    expect(locateRuleError('Folder rule "Nope": bad', rules)).toBeNull();
    expect(locateRuleError('Folder rule 9: bad', rules)).toBeNull();
  });
});
