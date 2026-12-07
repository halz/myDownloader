import { useEffect, useRef, useState } from 'react';
import { DirField, Icon, Spinner } from '../components/common';
import { AiGroup } from '../components/AiGroup';
import { RulesGroup } from '../components/RulesGroup';
import { Group, Row } from '../components/SettingsParts';
import { locateRuleError, validateSettings } from '../lib/rules';
import { invoke } from '../lib/ipc';
import { logout, run, setUiLanguage, trySaveSettings } from '../lib/actions';
import { RemoteSettings } from '../components/RemoteSettings';
import { useIsRemote } from '../lib/remote';
import { daysUntil, formatBytes, formatDate } from '../lib/format';
import { useT } from '../lib/i18n';
import { useApp } from '../lib/store';
import { useUi } from '../lib/ui';
import type { AccountState, Language, Settings } from '../lib/types';
import type { TFn } from '../lib/i18n';

export function SettingsScreen() {
  const t = useT();
  const saved = useApp((s) => s.settings);
  const account = useApp((s) => s.account);
  const remote = useIsRemote();
  const lang = useApp((s) => s.language);
  const toast = useUi((s) => s.toast);
  const openLogin = useUi((s) => s.openLogin);
  const [draft, setDraft] = useState<Settings | null>(saved);
  const [busy, setBusy] = useState(false);
  const [newPw, setNewPw] = useState('');
  const [saveError, setSaveError] = useState<string | null>(null);
  /** The backend's rejection text and the rules it was about, to show it next to the rule while they are unchanged. */
  const [rejection, setRejection] = useState<{ error: string; rules: string } | null>(null);

  const prevSaved = useRef(saved);
  useEffect(() => {
    // follow external changes (language switch, recent dirs) unless the user has unsaved edits
    setDraft((d) => (d === null || JSON.stringify(d) === JSON.stringify(prevSaved.current) ? saved : d));
    prevSaved.current = saved;
  }, [saved]);

  if (!draft || !saved) return <div className="p-6 text-muted">{t('common.loading')}</div>;
  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => setDraft({ ...draft, [k]: v });
  const dirty = JSON.stringify(draft) !== JSON.stringify(saved);
  const validation = validateSettings(draft);
  const ruleRejection = rejection && rejection.rules === JSON.stringify(draft.folderRules) ? locateRuleError(rejection.error, draft.folderRules) : null;

  const clampInt = (v: string, min: number, max: number, fallback: number) => {
    const n = Math.round(Number(v));
    return Number.isFinite(n) && v !== '' ? Math.max(min, Math.min(max, n)) : fallback;
  };

  /** Saves the draft. Resolves to null on success, otherwise the text to show (invalid input is never sent). */
  const persist = async (): Promise<string | null> => {
    if (!validation.ok) {
      const m = t('settings.invalid');
      setSaveError(m);
      return m;
    }
    setBusy(true);
    setSaveError(null);
    setRejection(null);
    const err = await trySaveSettings(draft);
    setBusy(false);
    if (err) {
      setRejection({ error: err, rules: JSON.stringify(draft.folderRules) });
      const m = t('settings.rejected', { error: err });
      setSaveError(m);
      return m;
    }
    return null;
  };
  const save = async () => {
    if ((await persist()) === null) toast('success', t('settings.saved'));
  };
  const ensureSaved = async (): Promise<string | null> => (dirty ? persist() : null);

  const setLanguage = async (language: Language) => {
    // the language of this screen belongs to this device; a remote PC's own language setting is left alone
    if (!remote) setDraft({ ...draft, language });
    await setUiLanguage(language);
  };

  const addPw = () => {
    const p = newPw.trim();
    if (!p || draft.extractPasswords.includes(p)) return;
    set('extractPasswords', [...draft.extractPasswords, p]);
    setNewPw('');
  };
  const movePw = (i: number, d: number) => {
    const a = [...draft.extractPasswords];
    const j = i + d;
    if (j < 0 || j >= a.length) return;
    [a[i], a[j]] = [a[j]!, a[i]!];
    set('extractPasswords', a);
  };

  const check = (k: 'speedLimitEnabled' | 'autoStart' | 'verifyMd5' | 'clipboardMonitor' | 'autoExtract' | 'extractToSubfolder' | 'deleteArchivesAfterExtract' | 'notifyOnComplete' | 'apiLog' | 'skipExisting' | 'skipDuplicateVolumes' | 'packageSubfolder' | 'packageNameFromPageTitle' | 'groupByWorkTitle', label: string, hint?: string) => (
    <div className="border-b border-line/60 py-2 last:border-b-0">
      <label className="flex items-start gap-3">
        <input className="mt-[2px]" type="checkbox" checked={draft[k]} onChange={(e) => set(k, e.target.checked)} />
        <span>
          {label}
          {hint && <span className="block text-[12px] text-muted">{hint}</span>}
        </span>
      </label>
    </div>
  );

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="scroll-thin min-h-0 flex-1 overflow-auto p-4">
        <div className="mx-auto max-w-[820px]">
          <Group title={t('settings.account')}>
            <Row label={account?.loggedIn ? (account.email ?? '') : t('account.loggedOut')} hint={remote ? t('remote.denied.login') : account?.loggedIn ? accountHint(account, t) : undefined}>
              {account?.loggedIn ? (
                <button className="btn" disabled={remote} title={remote ? t('remote.denied.login') : undefined} onClick={() => void logout()}>
                  {t('settings.logout')}
                </button>
              ) : (
                <button className="btn btn-primary" disabled={remote} title={remote ? t('remote.denied.login') : undefined} onClick={() => openLogin()}>
                  {t('login.submit')}
                </button>
              )}
            </Row>
          </Group>

          <Group title={t('settings.group.dest')}>
            <Row label={t('settings.defaultDest')} htmlFor="s-dest">
              <DirField id="s-dest" value={draft.defaultDestDir} onChange={(v) => set('defaultDestDir', v)} recent={draft.recentDestDirs} />
            </Row>
            <Row label={t('settings.recentDirs')} hint={t('settings.recentDirsHint', { n: draft.recentDestDirs.length })}>
              <button className="btn" disabled={draft.recentDestDirs.length === 0} onClick={() => set('recentDestDirs', [])}>
                {t('settings.clearRecent')}
              </button>
            </Row>
          </Group>

          <Group title={t('settings.group.download')}>
            <Row label={t('settings.maxConcurrent')} hint="1–10" htmlFor="s-max">
              <input id="s-max" type="number" min={1} max={10} className="input w-24 tnum" value={draft.maxConcurrentDownloads} onChange={(e) => set('maxConcurrentDownloads', clampInt(e.target.value, 1, 10, draft.maxConcurrentDownloads))} />
            </Row>
            <Row label={t('settings.connections')} hint={t('settings.connectionsHint')} htmlFor="s-conn">
              <input id="s-conn" type="number" min={1} max={8} className="input w-24 tnum" value={draft.connectionsPerFile} onChange={(e) => set('connectionsPerFile', clampInt(e.target.value, 1, 8, draft.connectionsPerFile))} />
            </Row>
            {check('autoStart', t('settings.autoStart'), t('settings.autoStartHint'))}
            {check('verifyMd5', t('settings.verifyMd5'))}
          </Group>

          <Group title={t('settings.group.speed')}>
            {check('speedLimitEnabled', t('settings.speedLimitEnabled'))}
            <Row label={t('settings.speedLimitKib')} hint={`≈ ${formatBytes(draft.speedLimitKib * 1024)}/s`} htmlFor="s-kib">
              <div className="flex items-center gap-2">
                <input id="s-kib" type="number" min={1} step={256} className="input w-28 tnum" value={draft.speedLimitKib} onChange={(e) => set('speedLimitKib', clampInt(e.target.value, 1, 10_000_000, draft.speedLimitKib))} />
                <span className="text-muted">KiB/s</span>
              </div>
            </Row>
          </Group>

          <Group title={t('settings.group.existing')} id="existing">
            {check('skipExisting', t('settings.skipExisting'), t('settings.skipExistingHint'))}
            {check('skipDuplicateVolumes', t('settings.skipDuplicateVolumes'), t('settings.skipDuplicateVolumesHint'))}
            {check('packageSubfolder', t('settings.packageSubfolder'), t('settings.packageSubfolderHint'))}
            {check('packageNameFromPageTitle', t('settings.packageNameFromPageTitle'), t('settings.packageNameFromPageTitleHint'))}
            {check('groupByWorkTitle', t('settings.groupByWorkTitle'), t('settings.groupByWorkTitleHint'))}
          </Group>

          <RulesGroup rules={draft.folderRules} onChange={(r) => set('folderRules', r)} recent={draft.recentDestDirs} errors={validation.rules} backendError={ruleRejection} />

          <AiGroup ai={draft.ai} onChange={(a) => set('ai', a)} recent={draft.recentDestDirs} errors={validation.ai} ensureSaved={ensureSaved} />

          <Group title={t('settings.group.clipboard')}>{check('clipboardMonitor', t('settings.clipboardMonitor'), t('settings.clipboardMonitorHint'))}</Group>

          <Group title={t('settings.group.extract')}>
            {check('autoExtract', t('settings.autoExtract'))}
            {check('extractToSubfolder', t('settings.extractToSubfolder'))}
            {check('deleteArchivesAfterExtract', t('settings.deleteArchives'))}
            <Row label={t('settings.passwords')} hint={t('settings.passwordsHint')} htmlFor="s-pw">
              <ul className="m-0 mb-2 list-none p-0">
                {draft.extractPasswords.length === 0 && <li className="text-muted">{t('settings.noPasswords')}</li>}
                {draft.extractPasswords.map((p, i) => (
                  <li key={p} className="flex items-center gap-1 border-b border-line/60 py-0.5 last:border-b-0">
                    <span className="selectable min-w-0 flex-1 truncate font-mono text-[12px]">{p}</span>
                    <button className="btn btn-ghost btn-sm !px-1" disabled={i === 0} onClick={() => movePw(i, -1)} aria-label={t('settings.moveUp')}>
                      <Icon name="up" size={12} />
                    </button>
                    <button className="btn btn-ghost btn-sm !px-1" disabled={i === draft.extractPasswords.length - 1} onClick={() => movePw(i, 1)} aria-label={t('settings.moveDown')}>
                      <Icon name="up" size={12} className="rotate-180" />
                    </button>
                    <button className="btn btn-ghost btn-sm !px-1 text-err" onClick={() => set('extractPasswords', draft.extractPasswords.filter((_, j) => j !== i))} aria-label={t('settings.removePassword')}>
                      <Icon name="x" size={12} />
                    </button>
                  </li>
                ))}
              </ul>
              <div className="flex gap-1.5">
                <input
                  id="s-pw"
                  className="input selectable min-w-0 flex-1"
                  value={newPw}
                  onChange={(e) => setNewPw(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      e.preventDefault();
                      addPw();
                    }
                  }}
                  placeholder={t('settings.passwordPlaceholder')}
                  autoComplete="off"
                  spellCheck={false}
                />
                <button className="btn" onClick={addPw} disabled={!newPw.trim()}>
                  <Icon name="plus" size={13} />
                  {t('common.add')}
                </button>
              </div>
            </Row>
          </Group>

          <Group title={t('settings.group.notify')}>{check('notifyOnComplete', t('settings.notifyOnComplete'))}</Group>

          <RemoteSettings />

          <Group title={t('settings.group.advanced')}>
            <Row label={t('settings.language')} hint={remote ? t('remote.languageNote') : undefined}>
              <div className="flex gap-4" role="radiogroup" aria-label={t('settings.language')}>
                {(['ja', 'en'] as const).map((l) => (
                  <label key={l} className="flex items-center gap-1.5">
                    <input type="radio" name="lang" checked={lang === l} onChange={() => void setLanguage(l)} />
                    {l === 'ja' ? '日本語' : 'English'}
                  </label>
                ))}
              </div>
            </Row>
            {check('apiLog', t('settings.apiLog'), t('settings.apiLogHint'))}
            <Row label={t('settings.logDir')} hint={remote ? t('remote.denied.logDir') : undefined}>
              <button className="btn" disabled={remote} title={remote ? t('remote.denied.logDir') : undefined} onClick={() => void run(() => invoke('open_log_dir'))}>
                <Icon name="folder" size={14} />
                {t('settings.openLogDir')}
              </button>
            </Row>
          </Group>
        </div>
      </div>

      <div className="flex items-center justify-end gap-2 border-t border-line bg-surface px-4 py-2">
        <span className={`mr-auto min-w-0 truncate text-[12px] ${saveError || !validation.ok ? 'text-err' : dirty ? 'text-warn' : 'text-muted'}`} role="status" title={saveError ?? undefined} data-testid="settings-status">
          {saveError ?? (!validation.ok && dirty ? t('settings.invalid') : dirty ? t('settings.unsaved') : '')}
        </span>
        <button className="btn" disabled={!dirty || busy} onClick={() => { setDraft(saved); setSaveError(null); setRejection(null); }}>
          {t('settings.revert')}
        </button>
        <button className="btn btn-primary" disabled={!dirty || busy || !validation.ok} onClick={() => void save()}>
          {busy ? <Spinner /> : <Icon name="check" size={14} />}
          {t('settings.save')}
        </button>
      </div>
    </div>
  );
}

function accountHint(a: AccountState, t: TFn): string {
  const parts: string[] = [];
  if (a.isPremium && a.premiumEndTime) parts.push(t('account.premiumUntil', { date: formatDate(a.premiumEndTime), days: daysUntil(a.premiumEndTime) }));
  else parts.push(t('account.free'));
  if (a.trafficLeft != null) parts.push(t('account.traffic', { left: formatBytes(a.trafficLeft), total: formatBytes(a.trafficTotal) }));
  parts.push(a.credentialsSaved ? t('account.saved') : t('account.notSaved'));
  return parts.join(' · ');
}
