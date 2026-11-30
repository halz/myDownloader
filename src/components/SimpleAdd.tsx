import { useEffect, useId, useState } from 'react';
import { Icon, Spinner } from './common';
import { PendingError } from './TargetSwitcher';
import { invokeOn, type Target } from '../lib/ipc';
import { sendLinks } from '../lib/actions';
import { useT } from '../lib/i18n';
import { useRemote } from '../lib/remote';
import type { HostInfo } from '../lib/types';

/** State of the "send links as text" form: the PC checks and adds them itself (`add_links_text`). */
export function useSimpleAdd(dest: Target, initialText = '') {
  const [text, setText] = useState(initialText);
  const [destDir, setDestDir] = useState('');
  const [packageName, setPackageName] = useState('');
  const [busy, setBusy] = useState(false);
  const [info, setInfo] = useState<HostInfo | null>(null);
  const host = useRemote((s) => (dest === null ? null : (s.hosts?.find((h) => h.id === dest) ?? null)));
  const online = dest === null || host?.online === true;

  useEffect(() => {
    let live = true;
    setInfo(dest === null ? null : (useRemote.getState().hostInfo[dest] ?? null));
    if (!online) return;
    invokeOn(dest, 'get_host_info')
      .then((i) => {
        if (!live) return;
        setInfo(i);
        if (dest !== null) useRemote.setState((s) => ({ hostInfo: { ...s.hostInfo, [dest]: i } }));
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [dest, online]);

  const canSend = text.trim().length > 0 && !busy;
  const submit = async (): Promise<boolean> => {
    if (!canSend) return false;
    setBusy(true);
    const ok = await sendLinks(dest, { text, destDir: destDir.trim() || null, packageName: packageName.trim() || null, sourceUrl: null });
    setBusy(false);
    return ok;
  };
  return { text, setText, destDir, setDestDir, packageName, setPackageName, busy, info, host, online, canSend, submit };
}

export type SimpleAddState = ReturnType<typeof useSimpleAdd>;

/** The fields of the form: links, destination (that PC's recent folders or free text), package name. */
export function SimpleAddFields({ s, autoFocus = true }: { s: SimpleAddState; autoFocus?: boolean }) {
  const t = useT();
  const id = useId();
  const listId = `${id}-dirs`;
  const recent = s.info ? [s.info.defaultDestDir, ...s.info.recentDestDirs.filter((d) => d !== s.info!.defaultDestDir)] : [];
  return (
    <div className="space-y-3">
      {s.host?.pendingError && <PendingError host={s.host} />}
      {s.host && !s.online && (
        <div role="note" data-testid="offline-note" className="flex items-start gap-2 rounded-md bg-warn-bg px-3 py-2 text-warn">
          <Icon name="alert" size={14} className="mt-0.5" />
          <span>{t('remote.offlineAddNote', { name: s.host.name })}</span>
        </div>
      )}
      <div>
        <label htmlFor={`${id}-text`} className="mb-1 block text-muted">
          {t('add.textLabel')}
        </label>
        <textarea
          id={`${id}-text`}
          data-autofocus={autoFocus ? true : undefined}
          className="input selectable w-full font-mono text-[12px]"
          rows={5}
          value={s.text}
          onChange={(e) => s.setText(e.target.value)}
          placeholder={t('add.placeholder')}
          spellCheck={false}
          data-testid="simple-text"
        />
        <div className="mt-1 text-[12px] text-muted">{t('remote.simpleHint')}</div>
      </div>
      <div>
        <label htmlFor={`${id}-dir`} className="mb-1 block text-muted">
          {t('dest.label')}
        </label>
        <input
          id={`${id}-dir`}
          className="input selectable w-full"
          list={listId}
          value={s.destDir}
          onChange={(e) => s.setDestDir(e.target.value)}
          placeholder={s.info ? t('remote.destDefault', { dir: s.info.defaultDestDir }) : t('remote.destDefaultUnknown')}
          spellCheck={false}
          autoComplete="off"
        />
        <datalist id={listId}>
          {recent.map((d) => (
            <option key={d} value={d} />
          ))}
        </datalist>
        <div className="mt-1 text-[12px] text-muted">{s.host && !s.online ? t('remote.destOfflineHint') : t('remote.destHint')}</div>
      </div>
      <div>
        <label htmlFor={`${id}-name`} className="mb-1 block text-muted">
          {t('pkg.name')}
        </label>
        <input id={`${id}-name`} className="input selectable w-full" value={s.packageName} onChange={(e) => s.setPackageName(e.target.value)} placeholder={t('remote.packageAuto')} spellCheck={false} autoComplete="off" />
      </div>
    </div>
  );
}

export function SendButton({ s, onDone, label }: { s: SimpleAddState; onDone?: () => void; label?: string }) {
  const t = useT();
  const queued = s.host && !s.online;
  return (
    <button
      type="button"
      className="btn btn-primary"
      disabled={!s.canSend}
      onClick={() =>
        void s.submit().then((ok) => {
          if (ok) onDone?.();
        })
      }
      data-testid="simple-send"
    >
      {s.busy ? <Spinner /> : <Icon name="plus" size={14} />}
      {label ?? (queued ? t('remote.sendQueued') : t('remote.send'))}
    </button>
  );
}
