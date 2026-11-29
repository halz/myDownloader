import { DirField, Icon } from './common';
import { FieldError, Group } from './SettingsParts';
import { useT, type Key, type TFn } from '../lib/i18n';
import {
  AI_FIELDS,
  DEST_PLACEHOLDERS,
  RULE_FIELDS,
  RULE_OPS,
  isAiField,
  moveItem,
  newRule,
  validateRule,
  type RuleErrorCode,
  type RuleErrors,
} from '../lib/rules';
import { previewDestDir } from '../lib/template';
import { SAMPLE } from '../lib/sample';
import type { FolderRule, RuleCondition, RuleField, RuleOp } from '../lib/types';

const ERR_KEY: Record<RuleErrorCode, Key> = {
  nameEmpty: 'rules.err.nameEmpty',
  noConditions: 'rules.err.noConditions',
  valueEmpty: 'rules.err.valueEmpty',
  destEmpty: 'rules.err.destEmpty',
  relative: 'rules.err.relative',
  placeholder: 'rules.err.placeholder',
};
const errText = (t: TFn, code: RuleErrorCode, detail?: string) => t(ERR_KEY[code], { p: detail ?? '' });

export function RulesGroup({
  rules,
  onChange,
  recent,
  errors,
  backendError,
}: {
  rules: FolderRule[];
  onChange: (r: FolderRule[]) => void;
  recent: string[];
  errors: Record<string, RuleErrors>;
  /** A rejection from the backend that names one of the rules (index into `rules`). */
  backendError?: { index: number; text: string } | null;
}) {
  const t = useT();
  const patch = (i: number, p: Partial<FolderRule>) => onChange(rules.map((r, j) => (j === i ? { ...r, ...p } : r)));
  const patchCond = (i: number, k: number, p: Partial<RuleCondition>) =>
    patch(i, { conditions: rules[i]!.conditions.map((c, j) => (j === k ? { ...c, ...p } : c)) });

  return (
    <Group title={t('settings.group.rules')} id="rules">
      <p className="m-0 mb-2 text-[12px] text-muted">{t('rules.intro')}</p>

      {rules.length === 0 && <div className="py-3 text-muted">{t('rules.empty')}</div>}

      <ol className="m-0 list-none space-y-3 p-0" aria-label={t('settings.group.rules')}>
        {rules.map((r, i) => {
          const e = errors[r.id] ?? validateRule(r);
          return (
            <li key={r.id} className={`rounded-md border ${r.enabled ? 'border-line' : 'border-line/60 opacity-80'} bg-surface2/50`} data-testid="rule" data-rule-index={i}>
              <div className="flex items-center gap-2 border-b border-line/70 px-3 py-1.5">
                <span className="tnum w-5 shrink-0 text-center text-muted" aria-hidden="true">
                  {i + 1}
                </span>
                <input
                  type="checkbox"
                  checked={r.enabled}
                  onChange={(ev) => patch(i, { enabled: ev.target.checked })}
                  aria-label={`${t('rules.enabled')} ${i + 1}`}
                  title={t('rules.enabled')}
                />
                <input
                  className="input selectable min-w-0 flex-1"
                  value={r.name}
                  onChange={(ev) => patch(i, { name: ev.target.value })}
                  placeholder={t('rules.namePlaceholder')}
                  aria-label={`${t('rules.name')} ${i + 1}`}
                  aria-invalid={!!e.name}
                  spellCheck={false}
                />
                <button type="button" className="btn btn-ghost btn-sm !px-1.5" disabled={i === 0} onClick={() => onChange(moveItem(rules, i, -1))} aria-label={`${t('settings.moveUp')} ${i + 1}`} title={t('settings.moveUp')}>
                  <Icon name="up" size={13} />
                </button>
                <button type="button" className="btn btn-ghost btn-sm !px-1.5" disabled={i === rules.length - 1} onClick={() => onChange(moveItem(rules, i, 1))} aria-label={`${t('settings.moveDown')} ${i + 1}`} title={t('settings.moveDown')}>
                  <Icon name="down" size={13} />
                </button>
                <button type="button" className="btn btn-ghost btn-sm !px-1.5 text-err" onClick={() => onChange(rules.filter((_, j) => j !== i))} aria-label={`${t('rules.remove')} ${i + 1}`} title={t('rules.remove')}>
                  <Icon name="trash" size={13} />
                </button>
              </div>
              <div className="space-y-2 px-3 py-2">
                {backendError?.index === i && (
                  <div role="alert" data-testid="rule-backend-error" className="selectable flex items-start gap-2 rounded-md bg-err-bg px-3 py-1.5 text-err">
                    <Icon name="alert" size={14} className="mt-0.5 shrink-0" />
                    <span className="min-w-0 break-words">{t('rules.err.backend', { error: backendError.text })}</span>
                  </div>
                )}
                {e.name && <FieldError>{errText(t, e.name)}</FieldError>}
                <div className="text-[12px] text-muted">{t('rules.conditions.all')}</div>
                {r.conditions.map((c, k) => {
                  const ce = e.conditions[k];
                  return (
                    <div key={k}>
                      <div className="grid grid-cols-[150px_128px_minmax(0,1fr)_28px] items-center gap-1.5" data-testid="condition">
                        <select className="input" value={c.field} onChange={(ev) => patchCond(i, k, { field: ev.target.value as RuleField })} aria-label={`${t('rules.field')} ${i + 1}.${k + 1}`}>
                          {RULE_FIELDS.map((f) => (
                            <option key={f} value={f}>
                              {t(`rules.field.${f}`)}
                              {isAiField(f) ? ` (${t('rules.afterAi')})` : ''}
                            </option>
                          ))}
                        </select>
                        <select className="input" value={c.op} onChange={(ev) => patchCond(i, k, { op: ev.target.value as RuleOp })} aria-label={`${t('rules.op')} ${i + 1}.${k + 1}`}>
                          {RULE_OPS.map((o) => (
                            <option key={o} value={o}>
                              {t(`rules.op.${o}`)}
                            </option>
                          ))}
                        </select>
                        <input
                          className="input selectable min-w-0 font-mono text-[12px]"
                          value={c.value}
                          onChange={(ev) => patchCond(i, k, { value: ev.target.value })}
                          placeholder={c.op === 'regex' ? t('rules.valueRegex') : t('rules.value')}
                          aria-label={`${t('rules.value')} ${i + 1}.${k + 1}`}
                          aria-invalid={!!ce}
                          spellCheck={false}
                        />
                        <button
                          type="button"
                          className="btn btn-ghost btn-sm !px-1"
                          disabled={r.conditions.length <= 1}
                          onClick={() => patch(i, { conditions: r.conditions.filter((_, j) => j !== k) })}
                          aria-label={`${t('rules.condition.remove')} ${i + 1}.${k + 1}`}
                          title={t('rules.condition.remove')}
                        >
                          <Icon name="x" size={12} />
                        </button>
                      </div>
                      {ce && <FieldError>{errText(t, ce)}</FieldError>}
                      {c.op === 'regex' && <div className="mt-0.5 text-[12px] text-muted">{t('rules.regexNote')}</div>}
                      {isAiField(c.field) && <div className="mt-0.5 text-[12px] text-muted">{t('rules.afterAi.note')}</div>}
                    </div>
                  );
                })}
                {r.conditions.length === 0 && <FieldError>{errText(t, 'noConditions')}</FieldError>}
                <button type="button" className="btn btn-sm" onClick={() => patch(i, { conditions: [...r.conditions, { field: 'fileName', op: 'contains', value: '' }] })}>
                  <Icon name="plus" size={12} />
                  {t('rules.condition.add')}
                </button>
                <div className="pt-1">
                  <label htmlFor={`rule-dest-${r.id}`} className="mb-1 block text-[12px] text-muted">
                    {t('rules.dest')}
                  </label>
                  <DirField id={`rule-dest-${r.id}`} value={r.destDir} onChange={(v) => patch(i, { destDir: v })} recent={recent} />
                  {e.destDir ? (
                    <FieldError>{errText(t, e.destDir, e.detail)}</FieldError>
                  ) : (
                    <div className="selectable mt-0.5 truncate text-[12px] text-muted" title={previewDestDir(r.destDir, SAMPLE)}>
                      {t('rules.preview', { path: previewDestDir(r.destDir, SAMPLE) })}
                    </div>
                  )}
                </div>
              </div>
            </li>
          );
        })}
      </ol>

      <div className="mt-3">
        <button type="button" className="btn" onClick={() => onChange([...rules, newRule()])}>
          <Icon name="plus" size={13} />
          {t('rules.add')}
        </button>
      </div>

      <div className="mt-3 rounded-md bg-surface2 px-3 py-2 text-[12px] text-muted">
        <div className="mb-0.5 font-semibold text-fg">{t('rules.legend.title')}</div>
        <ul className="m-0 list-disc space-y-0.5 pl-4">
          <li>{t('rules.legend.order')}</li>
          <li>
            {t('rules.legend.placeholders', { list: DEST_PLACEHOLDERS.map((p) => `{${p}}`).join(' ') })}
          </li>
          <li>{t('rules.legend.match')}</li>
          <li>{t('rules.regexNote')}</li>
          <li>{t('rules.legend.ai', { fields: AI_FIELDS.map((f) => t(`rules.field.${f}`)).join(' / ') })}</li>
        </ul>
      </div>
    </Group>
  );
}
