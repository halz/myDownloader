import { useEffect, useId, useState } from 'react';
import { DirField, Icon, Spinner } from './common';
import { FieldError, Group, Row, WideRow } from './SettingsParts';
import { invoke, errorMessage } from '../lib/ipc';
import { useT, type Key, type TFn } from '../lib/i18n';
import { BASE_URL_PRESETS, CLAUDE_MODEL_SUGGESTIONS, presetFor } from '../lib/aiPresets';
import { NAME_PLACEHOLDERS, type AiErrorCode, type AiErrors } from '../lib/rules';
import { previewTemplate } from '../lib/template';
import { SAMPLE } from '../lib/sample';
import { useUi } from '../lib/ui';
import { useApp } from '../lib/store';
import { useIsRemote } from '../lib/remote';
import { keyBelongsToOtherAddress, savesSettingsBeforeKey } from '../lib/aiKey';
import type { AiKeyStatus, AiProvider, AiSettings } from '../lib/types';

const ERR_KEY: Record<AiErrorCode, Key> = {
  stagingEmpty: 'ai.err.stagingEmpty',
  relative: 'rules.err.relative',
  templateEmpty: 'ai.err.templateEmpty',
  placeholder: 'rules.err.placeholder',
};
const errText = (t: TFn, c: AiErrorCode, detail?: string) => t(ERR_KEY[c], { p: detail ?? '' });

type TestState = { kind: 'idle' } | { kind: 'saving' } | { kind: 'running' } | { kind: 'ok' } | { kind: 'fail'; error: string };

export function AiGroup({
  ai,
  onChange,
  recent,
  errors,
  ensureSaved,
}: {
  ai: AiSettings;
  onChange: (a: AiSettings) => void;
  recent: string[];
  errors: AiErrors;
  /** Saves the draft first (the connection test and key binding use the saved settings); resolves to null, or the reason it could not. */
  ensureSaved: () => Promise<string | null>;
}) {
  const t = useT();
  const remote = useIsRemote();
  const toast = useUi((s) => s.toast);
  const id = useId();
  const set = <K extends keyof AiSettings>(k: K, v: AiSettings[K]) => onChange({ ...ai, [k]: v });

  const counts = useApp((s) => {
    let pending = 0;
    let failed = 0;
    for (const it of Object.values(s.itemsById)) {
      if (it.aiState === 'pending') pending++;
      else if (it.aiState === 'failed') failed++;
    }
    return pending * 100000 + failed;
  });
  const pendingN = Math.floor(counts / 100000);
  const failedN = counts % 100000;

  const [keyStatus, setKeyStatus] = useState<AiKeyStatus | null>(null);
  const [keyInput, setKeyInput] = useState('');
  const [keyBusy, setKeyBusy] = useState(false);
  const [keyError, setKeyError] = useState<string | null>(null);
  /** The address the stored OpenAI-compatible key was last known to be saved for. */
  const savedBaseUrl = useApp((s) => s.settings?.ai.openaiBaseUrl ?? '');
  const [keyUrl, setKeyUrl] = useState(savedBaseUrl);
  const [test, setTest] = useState<TestState>({ kind: 'idle' });

  useEffect(() => {
    invoke('get_ai_key_status').then(setKeyStatus).catch(() => setKeyStatus(null));
  }, []);
  // the typed key belongs to one provider; do not carry it over when switching
  useEffect(() => {
    setKeyInput('');
    setKeyError(null);
    setTest({ kind: 'idle' });
  }, [ai.provider]);

  const isAnthropic = ai.provider === 'anthropic';
  const hasKey = keyStatus ? (isAnthropic ? keyStatus.anthropic : keyStatus.openaiCompatible) : null;

  const storeKey = async (provider: AiProvider, key: string) => {
    setKeyBusy(true);
    setKeyError(null);
    try {
      if (key && savesSettingsBeforeKey(provider)) {
        // the backend binds the key to the address saved right now: save the draft first
        const why = await ensureSaved();
        if (why) {
          setKeyError(why);
          return;
        }
      }
      setKeyStatus(await invoke('set_ai_key', { provider, key }));
      if (provider === 'openai_compatible') setKeyUrl(ai.openaiBaseUrl);
      setKeyInput('');
      toast('success', t(key ? 'ai.key.savedToast' : 'ai.key.removedToast'));
    } catch (e) {
      setKeyError(errorMessage(e));
    } finally {
      setKeyBusy(false);
    }
  };

  const runTest = async () => {
    setTest({ kind: 'saving' });
    const why = await ensureSaved();
    if (why) {
      setTest({ kind: 'fail', error: `${t('ai.test.notSaved')} ${why}` });
      return;
    }
    setTest({ kind: 'running' });
    try {
      await invoke('test_ai');
      setTest({ kind: 'ok' });
    } catch (e) {
      setTest({ kind: 'fail', error: errorMessage(e) });
    }
  };

  const otherAddress = !isAnthropic && keyBelongsToOtherAddress(hasKey === true, keyUrl, ai.openaiBaseUrl);
  const preset = presetFor(ai.openaiBaseUrl);
  const withVol = previewTemplate(ai.renameTemplate, SAMPLE);
  const noVol = previewTemplate(ai.renameTemplateNoVolume, { ...SAMPLE, volume: '' });
  const legend = NAME_PLACEHOLDERS.map((p) => `{${p}}`).join(' ');

  return (
    <Group title={t('settings.group.ai')} id="ai">
      <div className="border-b border-line/60 py-2">
        <label className="flex items-start gap-3">
          <input className="mt-[2px]" type="checkbox" checked={ai.enabled} onChange={(e) => set('enabled', e.target.checked)} />
          <span>
            {t('ai.enabled')}
            <span className="block text-[12px] text-muted">{t('ai.enabledHint')}</span>
          </span>
        </label>
        {(pendingN > 0 || failedN > 0) && (
          <div role="note" data-testid="ai-off-note" className="ml-[28px] mt-1 text-[12px] text-warn">
            {t('ai.offNote', { pending: pendingN, failed: failedN })}
          </div>
        )}
      </div>

      <div role="note" className="my-2 flex items-start gap-2 rounded-md bg-warn-bg px-3 py-2 text-[12px] text-warn">
        <Icon name="alert" size={14} className="mt-px" />
        <span>{t('ai.privacy')}</span>
      </div>

      <Row label={t('ai.provider')}>
        <div className="flex flex-wrap gap-x-4 gap-y-1" role="radiogroup" aria-label={t('ai.provider')}>
          {(['anthropic', 'openai_compatible'] as const).map((p) => (
            <label key={p} className="flex items-center gap-1.5">
              <input type="radio" name={`${id}-provider`} checked={ai.provider === p} onChange={() => set('provider', p)} />
              {t(p === 'anthropic' ? 'ai.provider.anthropic' : 'ai.provider.openai')}
            </label>
          ))}
        </div>
      </Row>

      {isAnthropic ? (
        <WideRow label={t('ai.anthropicModel')} hint={t('ai.anthropicModelHint')} htmlFor={`${id}-am`}>
          <div className="flex flex-wrap items-center gap-2">
            <input
              id={`${id}-am`}
              className="input selectable w-[260px] font-mono text-[12px]"
              list={`${id}-models`}
              value={ai.anthropicModel}
              onChange={(e) => set('anthropicModel', e.target.value)}
              spellCheck={false}
              autoComplete="off"
            />
            <datalist id={`${id}-models`}>
              {CLAUDE_MODEL_SUGGESTIONS.map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>
            {CLAUDE_MODEL_SUGGESTIONS.map((m) => (
              <button key={m} type="button" aria-pressed={ai.anthropicModel === m} className={`btn btn-sm font-mono text-[11px] ${ai.anthropicModel === m ? 'btn-primary' : ''}`} onClick={() => set('anthropicModel', m)}>
                {m}
              </button>
            ))}
          </div>
        </WideRow>
      ) : (
        <>
          <Row label={t('ai.baseUrlPreset')} htmlFor={`${id}-preset`}>
            <select
              id={`${id}-preset`}
              className="input w-full"
              value={preset}
              onChange={(e) => {
                const p = BASE_URL_PRESETS.find((x) => x.id === e.target.value);
                if (p && p.id !== 'custom') set('openaiBaseUrl', p.url);
                else if (p) set('openaiBaseUrl', preset === 'custom' ? ai.openaiBaseUrl : '');
              }}
            >
              {BASE_URL_PRESETS.map((p) => (
                <option key={p.id} value={p.id}>
                  {t(`ai.preset.${p.id}`)}
                </option>
              ))}
            </select>
          </Row>
          <Row label={t('ai.baseUrl')} htmlFor={`${id}-url`}>
            <input id={`${id}-url`} className="input selectable w-full font-mono text-[12px]" value={ai.openaiBaseUrl} onChange={(e) => set('openaiBaseUrl', e.target.value)} placeholder="https://" spellCheck={false} autoComplete="off" />
          </Row>
          <Row label={t('ai.openaiModel')} hint={t('ai.openaiModelHint')} htmlFor={`${id}-om`}>
            <input id={`${id}-om`} className="input selectable w-full font-mono text-[12px]" value={ai.openaiModel} onChange={(e) => set('openaiModel', e.target.value)} spellCheck={false} autoComplete="off" />
          </Row>
        </>
      )}

      <Row label={t('ai.key.label')} hint={isAnthropic ? t('ai.key.hint') : `${t('ai.key.hint')} ${t('ai.key.localHint')}`} htmlFor={`${id}-key`}>
        <div className="mb-1.5 flex items-center gap-2" data-testid="ai-key-status">
          {hasKey === null ? (
            <span className="text-muted">…</span>
          ) : hasKey ? (
            <span className="badge bg-ok-bg text-ok">
              <Icon name="check" size={11} />
              {t('ai.key.saved')}
            </span>
          ) : (
            <span className="badge bg-surface2 text-muted">{t('ai.key.unset')}</span>
          )}
          {hasKey && (
            <button type="button" className="btn btn-sm text-err" disabled={keyBusy || remote} onClick={() => void storeKey(ai.provider, '')}>
              <Icon name="trash" size={12} />
              {t('ai.key.remove')}
            </button>
          )}
        </div>
        <div className="flex gap-1.5">
          <input
            id={`${id}-key`}
            type="password"
            className="input selectable min-w-0 flex-1 font-mono text-[12px]"
            disabled={remote}
            value={keyInput}
            onChange={(e) => setKeyInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                if (keyInput.trim()) void storeKey(ai.provider, keyInput.trim());
              }
            }}
            placeholder={hasKey ? t('ai.key.replacePlaceholder') : t('ai.key.placeholder')}
            autoComplete="off"
            spellCheck={false}
          />
          <button type="button" className="btn" disabled={!keyInput.trim() || keyBusy || remote} onClick={() => void storeKey(ai.provider, keyInput.trim())}>
            {keyBusy ? <Spinner /> : <Icon name="check" size={13} />}
            {t('ai.key.save')}
          </button>
        </div>
        {remote && (
          <div className="mt-1 text-[12px] text-warn" data-testid="ai-key-denied">
            {t('remote.denied.aiKey')}
          </div>
        )}
        {!isAnthropic && <div className="mt-1 text-[12px] text-muted">{t('ai.key.savesFirst')}</div>}
        {otherAddress && (
          <div role="note" data-testid="ai-key-address-note" className="mt-1 rounded-md bg-warn-bg px-3 py-1.5 text-[12px] text-warn">
            {t('ai.key.otherAddress')}
          </div>
        )}
        {keyError && <FieldError>{keyError}</FieldError>}
      </Row>

      <Row label={t('ai.stagingDir')} hint={t('ai.stagingDirHint')} htmlFor={`${id}-stage`}>
        <DirField id={`${id}-stage`} value={ai.stagingDir} onChange={(v) => set('stagingDir', v)} recent={recent} />
        {errors.stagingDir && <FieldError>{errText(t, errors.stagingDir, errors.detail)}</FieldError>}
      </Row>

      <WideRow label={t('ai.template')} hint={t('ai.templateHint')} htmlFor={`${id}-tpl`}>
        <input id={`${id}-tpl`} className="input selectable w-full font-mono text-[12px]" value={ai.renameTemplate} onChange={(e) => set('renameTemplate', e.target.value)} spellCheck={false} aria-invalid={!!errors.renameTemplate} />
        {errors.renameTemplate && <FieldError>{errText(t, errors.renameTemplate, errors.detail)}</FieldError>}
      </WideRow>
      <WideRow label={t('ai.templateNoVolume')} hint={t('ai.templateNoVolumeHint')} htmlFor={`${id}-tpl2`}>
        <input id={`${id}-tpl2`} className="input selectable w-full font-mono text-[12px]" value={ai.renameTemplateNoVolume} onChange={(e) => set('renameTemplateNoVolume', e.target.value)} spellCheck={false} aria-invalid={!!errors.renameTemplateNoVolume} />
        {errors.renameTemplateNoVolume && <FieldError>{errText(t, errors.renameTemplateNoVolume, errors.detail)}</FieldError>}
      </WideRow>

      <div className="border-b border-line/60 py-2 text-[12px]">
        <div className="mb-1 text-muted">{t('ai.legend', { list: legend })}</div>
        <div className="rounded-md bg-surface2 px-3 py-2" data-testid="ai-preview" aria-label={t('ai.preview')}>
          <div className="mb-1 text-muted">{t('ai.preview.sample', { title: SAMPLE.title, volume: SAMPLE.volume, author: SAMPLE.author, publisher: SAMPLE.publisher })}</div>
          <div className="flex gap-2">
            <span className="w-14 shrink-0 text-muted">{t('ai.preview.withVolume')}</span>
            <span className="selectable min-w-0 break-all font-mono" data-testid="ai-preview-vol">
              {withVol}.zip
            </span>
          </div>
          <div className="flex gap-2">
            <span className="w-14 shrink-0 text-muted">{t('ai.preview.noVolume')}</span>
            <span className="selectable min-w-0 break-all font-mono" data-testid="ai-preview-novol">
              {noVol}.zip
            </span>
          </div>
        </div>
      </div>

      <div className="py-2">
        <div className="flex flex-wrap items-center gap-3">
          <button type="button" className="btn" onClick={() => void runTest()} disabled={remote || test.kind === 'saving' || test.kind === 'running'} title={remote ? t('remote.denied.aiTest') : undefined}>
            {test.kind === 'saving' || test.kind === 'running' ? <Spinner /> : <Icon name="spark" size={13} />}
            {t('ai.test')}
          </button>
          <span className="text-[12px] text-muted">{remote ? t('remote.denied.aiTest') : t('ai.test.savesFirst')}</span>
        </div>
        <div className="mt-2 min-h-[1.25rem]" role="status" aria-live="polite" data-testid="ai-test-result">
          {test.kind === 'saving' && <span className="text-muted">{t('ai.test.saving')}</span>}
          {test.kind === 'running' && <span className="text-muted">{t('ai.test.running')}</span>}
          {test.kind === 'ok' && (
            <span className="flex items-center gap-1.5 text-ok">
              <Icon name="check" size={14} />
              {t('ai.test.ok')}
            </span>
          )}
          {test.kind === 'fail' && (
            <span role="alert" className="selectable flex items-start gap-1.5 break-words text-err">
              <Icon name="alert" size={14} className="mt-0.5" />
              {t('ai.test.fail', { error: test.error })}
            </span>
          )}
        </div>
      </div>
    </Group>
  );
}
