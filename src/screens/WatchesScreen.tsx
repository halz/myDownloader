import { useState } from 'react';
import { ConfirmDialog, Icon, Spinner } from '../components/common';
import { invoke } from '../lib/ipc';
import { refreshWatches, run } from '../lib/actions';
import { formatDateTime } from '../lib/format';
import { useT } from '../lib/i18n';
import { useApp } from '../lib/store';
import { useUi } from '../lib/ui';
import { watchStatus } from '../lib/watch';
import { formatInterval } from '../lib/watchFormat';
import { hostOf } from '../lib/linkRows';
import type { WatchPage } from '../lib/types';

function StatusBadge({ w }: { w: WatchPage }) {
  const t = useT();
  const st = watchStatus(w);
  const style = { error: 'bg-err-bg text-err', disabled: 'bg-surface2 text-muted', ok: 'bg-ok-bg text-ok', never: 'bg-surface2 text-muted' }[st];
  const icon = { error: 'alert', disabled: 'pause', ok: 'check', never: 'refresh' }[st] as 'alert' | 'pause' | 'check' | 'refresh';
  return (
    <span className={`badge ${style}`}>
      <Icon name={icon} size={11} />
      {t(`watch.status.${st}`)}
    </span>
  );
}

function WatchCard({ w, onRemove }: { w: WatchPage; onRemove: (w: WatchPage) => void }) {
  const t = useT();
  const toast = useUi((s) => s.toast);
  const openWatchDialog = useUi((s) => s.openWatchDialog);
  const [checking, setChecking] = useState(false);
  /** The value being saved, shown at once until the list refreshes. */
  const [pendingEnabled, setPendingEnabled] = useState<boolean | null>(null);

  const enabledNow = pendingEnabled ?? w.enabled;
  const checkNow = async () => {
    if (!enabledNow) return;
    setChecking(true);
    const ok = await run(() => invoke('check_watch_now', { id: w.id }));
    setChecking(false);
    if (ok) toast('info', t('watch.checkedNow'));
    void refreshWatches();
  };
  const toggle = async (enabled: boolean) => {
    setPendingEnabled(enabled);
    await run(() => invoke('update_watch', { id: w.id, destDir: w.destDir, intervalMinutes: w.intervalMinutes, enabled, packageName: w.packageName, packageSubfolder: w.packageSubfolder, password: w.password }));
    await refreshWatches();
    setPendingEnabled(null);
  };

  return (
    <li className="rounded-lg border border-line bg-surface" data-testid="watch-card" data-watch-id={w.id}>
      <div className="flex items-start gap-3 px-4 py-2.5">
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <span className="truncate font-semibold" title={w.title || w.url}>
              {w.title || hostOf(w.url)}
            </span>
            <StatusBadge w={w} />
          </div>
          <div className="selectable truncate text-[12px] text-muted" title={w.url}>
            {w.url}
          </div>
        </div>
        <label className="flex shrink-0 items-center gap-1.5">
          <input type="checkbox" role="switch" checked={enabledNow} onChange={(e) => void toggle(e.target.checked)} aria-label={`${t('watch.field.enabled')}: ${w.title || w.url}`} />
          {t('watch.field.enabled')}
        </label>
      </div>
      {w.lastError && (
        <div role="alert" className="selectable mx-4 mb-2 flex items-start gap-2 rounded-md bg-err-bg px-3 py-1.5 text-err">
          <Icon name="alert" size={14} className="mt-0.5" />
          <span className="min-w-0 break-words">{t('watch.lastError', { error: w.lastError })}</span>
        </div>
      )}
      <dl className="m-0 grid grid-cols-[minmax(0,1.6fr)_repeat(3,minmax(0,1fr))_minmax(0,1.5fr)] gap-x-4 gap-y-1 border-t border-line/60 px-4 py-2 text-[12px]">
        <div className="min-w-0">
          <dt className="text-muted">{t('dest.label')}</dt>
          <dd className="selectable m-0 truncate" title={w.destDir}>
            {w.destDir}
          </dd>
        </div>
        <div>
          <dt className="text-muted">{t('watch.field.interval')}</dt>
          <dd className="m-0">{formatInterval(w.intervalMinutes, t)}</dd>
        </div>
        <div>
          <dt className="text-muted">{t('watch.lastChecked')}</dt>
          <dd className="tnum m-0">{w.lastCheckedAt ? formatDateTime(w.lastCheckedAt) : t('watch.never')}</dd>
        </div>
        <div>
          <dt className="text-muted">{t('watch.lastAdded')}</dt>
          <dd className="tnum m-0">{w.lastAddedAt ? formatDateTime(w.lastAddedAt) : t('watch.neverAdded')}</dd>
        </div>
        <div>
          <dt className="text-muted">{t('watch.counts')}</dt>
          <dd className="tnum m-0" data-testid="watch-counts">{t('watch.counts.value', { known: w.knownLinks, added: w.addedLinks, skipped: w.skippedLinks })}</dd>
        </div>
        <div className="min-w-0 col-span-2">
          <dt className="text-muted">{t('watch.pkg.label')}</dt>
          <dd className="selectable m-0 truncate" data-testid="watch-pkg" title={w.packageName ?? undefined}>
            {w.packageName ?? <span className="text-muted">{t('watch.pkg.fromTitle')}</span>}
          </dd>
        </div>
        <div className="min-w-0 col-span-3">
          <dt className="text-muted">{t('watch.pkg.folder')}</dt>
          <dd className="selectable m-0 truncate" data-testid="watch-folder">
            {t(w.packageSubfolder ? 'watch.pkg.subfolderOn' : 'watch.pkg.subfolderOff', { dir: w.destDir })}
          </dd>
        </div>
      </dl>
      {w.skippedLinks > 0 && (
        <div className="mx-4 mb-2 flex items-start gap-2 rounded-md bg-warn-bg px-3 py-1.5 text-[12px] text-warn" data-testid="watch-skipped" role="note">
          <Icon name="folder" size={13} className="mt-px shrink-0" />
          <span className="min-w-0">{t('watch.skipped', { n: w.skippedLinks })}</span>
        </div>
      )}
      <div className="flex justify-end gap-1.5 border-t border-line/60 px-4 py-2">
        <span title={enabledNow ? undefined : t('watch.checkNow.disabledTip')}>
          <button className="btn" onClick={() => void checkNow()} disabled={checking || !enabledNow} aria-label={enabledNow ? undefined : `${t('watch.checkNow')} (${t('watch.checkNow.disabledTip')})`}>
            {checking ? <Spinner /> : <Icon name="refresh" size={13} />}
            {checking ? t('watch.checking') : t('watch.checkNow')}
          </button>
        </span>
        <button className="btn" onClick={() => openWatchDialog({ editId: w.id })}>
          <Icon name="edit" size={13} />
          {t('common.edit')}
        </button>
        <button className="btn btn-danger" onClick={() => onRemove(w)}>
          <Icon name="trash" size={13} />
          {t('common.delete')}
        </button>
      </div>
    </li>
  );
}

export function WatchesScreen() {
  const t = useT();
  const watches = useApp((s) => s.watches);
  const openWatchDialog = useUi((s) => s.openWatchDialog);
  const [removing, setRemoving] = useState<WatchPage | null>(null);

  const doRemove = async () => {
    const w = removing;
    setRemoving(null);
    if (!w) return;
    await run(() => invoke('remove_watch', { id: w.id }));
    void refreshWatches();
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b border-line bg-surface px-3 py-2">
        <button className="btn btn-primary" onClick={() => openWatchDialog()}>
          <Icon name="plus" size={14} />
          {t('watch.add')}
        </button>
        <span className="min-w-0 flex-1 text-muted">{t('watch.intro')}</span>
      </div>
      <div className="scroll-thin min-h-0 flex-1 overflow-auto p-4">
        <div className="mx-auto max-w-[900px]">
          {watches === null ? (
            <div className="text-muted">{t('common.loading')}</div>
          ) : watches.length === 0 ? (
            <div className="flex flex-col items-center gap-3 py-16 text-muted">
              <Icon name="eye" size={36} />
              <div>{t('watch.empty')}</div>
              <button className="btn btn-primary" onClick={() => openWatchDialog()}>
                <Icon name="plus" size={14} />
                {t('watch.add')}
              </button>
            </div>
          ) : (
            <ul className="m-0 list-none space-y-3 p-0" aria-label={t('nav.watches')}>
              {watches.map((w) => (
                <WatchCard key={w.id} w={w} onRemove={setRemoving} />
              ))}
            </ul>
          )}
        </div>
      </div>
      {removing && (
        <ConfirmDialog
          title={t('watch.remove.title')}
          message={t('watch.remove.message', { title: removing.title || removing.url })}
          confirmLabel={t('common.delete')}
          danger
          onConfirm={() => void doRemove()}
          onClose={() => setRemoving(null)}
        />
      )}
    </div>
  );
}
