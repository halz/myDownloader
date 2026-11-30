import { useState } from 'react';
import { DirField, Dialog, Field, Icon, Spinner } from './common';
import { invoke } from '../lib/ipc';
import { refreshWatches } from '../lib/actions';
import { useT } from '../lib/i18n';
import { useApp } from '../lib/store';
import { useUi } from '../lib/ui';
import type { WatchPage } from '../lib/types';
import { INTERVAL_PRESETS, MIN_INTERVAL, isHttpUrl, parseInterval } from '../lib/watch';
import { isAbsolutePath } from '../lib/rules';
import { formatInterval, watchCreatedMessage } from '../lib/watchFormat';

/** Add (with optional prefill) or edit a page watch. */
export function WatchDialog() {
  const t = useT();
  const { editId, prefill } = useUi((s) => s.watchDialog);
  const close = useUi((s) => s.closeWatchDialog);
  const toast = useUi((s) => s.toast);
  const settings = useApp((s) => s.settings);
  const existing = useApp((s) => (editId != null ? s.watches?.find((w) => w.id === editId) : undefined));

  const [url, setUrl] = useState(existing?.url ?? prefill?.url ?? '');
  const [destDir, setDestDir] = useState(existing?.destDir ?? prefill?.destDir ?? settings?.defaultDestDir ?? '');
  const [interval, setIntervalRaw] = useState(String(existing?.intervalMinutes ?? 60));
  const [downloadExisting, setDownloadExisting] = useState(true);
  const [enabled, setEnabled] = useState(existing?.enabled ?? true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [touched, setTouched] = useState(false);

  const urlOk = isHttpUrl(url);
  const intervalN = parseInterval(interval);
  const destOk = destDir.trim() !== '' && isAbsolutePath(destDir);
  const valid = (editId != null || urlOk) && intervalN !== null && destOk;

  const submit = async () => {
    setTouched(true);
    if (!valid || intervalN === null) return;
    setBusy(true);
    setError(null);
    try {
      let created: WatchPage | null = null;
      if (editId != null) await invoke('update_watch', { id: editId, destDir: destDir.trim(), intervalMinutes: intervalN, enabled });
      else created = await invoke('add_watch', { url: url.trim(), destDir: destDir.trim(), intervalMinutes: intervalN, downloadExisting });
      toast('success', created ? watchCreatedMessage(created, t) : t('watch.saved'));
      void refreshWatches();
      close();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  const err = (msg: string) => (
    <div className="mt-1 flex items-center gap-1 text-[12px] text-err" role="alert">
      <Icon name="alert" size={12} />
      {msg}
    </div>
  );

  return (
    <Dialog
      title={t(editId != null ? 'watch.dialog.edit' : 'watch.dialog.add')}
      width={560}
      onClose={close}
      onSubmit={() => void submit()}
      footer={
        <>
          <button type="button" className="btn" onClick={close}>
            {t('common.cancel')}
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {busy ? <Spinner /> : <Icon name="check" size={14} />}
            {t(editId != null ? 'settings.save' : 'common.add')}
          </button>
        </>
      }
    >
      <Field label={t('watch.field.url')} htmlFor="w-url">
        <input
          id="w-url"
          data-autofocus={editId == null || undefined}
          className="input selectable w-full"
          value={url}
          readOnly={editId != null}
          onChange={(e) => setUrl(e.target.value)}
          placeholder="https://"
          spellCheck={false}
          autoComplete="off"
        />
        {touched && editId == null && !urlOk && err(t('watch.err.url'))}
      </Field>
      <Field label={t('dest.label')} htmlFor="w-dest" hint={t('watch.field.destHint')}>
        <DirField id="w-dest" value={destDir} onChange={setDestDir} recent={settings?.recentDestDirs ?? []} />
        {touched && !destOk && err(t('watch.err.dest'))}
      </Field>
      <Field label={t('watch.field.interval')} htmlFor="w-int" hint={t('watch.field.intervalHint', { min: MIN_INTERVAL })}>
        <div className="flex flex-wrap items-center gap-2">
          <input
            id="w-int"
            inputMode="numeric"
            className="input tnum w-24"
            value={interval}
            onChange={(e) => setIntervalRaw(e.target.value)}
            aria-invalid={intervalN === null}
          />
          <span className="text-muted">{t('watch.unit.min')}</span>
          <span className="flex flex-wrap gap-1">
            {INTERVAL_PRESETS.filter((m) => [15, 60, 360, 1440].includes(m)).map((m) => (
              <button key={m} type="button" className="btn btn-sm" onClick={() => setIntervalRaw(String(m))}>
                {formatInterval(m, t)}
              </button>
            ))}
          </span>
        </div>
        {(touched || interval !== '') && intervalN === null && err(t('watch.err.interval', { min: MIN_INTERVAL }))}
      </Field>
      {editId == null ? (
        <div className="grid grid-cols-[128px_minmax(0,1fr)] gap-x-3">
          <span />
          <label className="flex items-start gap-2">
            <input className="mt-[2px]" type="checkbox" checked={downloadExisting} onChange={(e) => setDownloadExisting(e.target.checked)} />
            <span>
              {t('watch.field.downloadExisting')}
              <span className="block text-[12px] text-muted">{t('watch.field.downloadExistingHint')}</span>
            </span>
          </label>
        </div>
      ) : (
        <div className="grid grid-cols-[128px_minmax(0,1fr)] gap-x-3">
          <span />
          <label className="flex items-center gap-2">
            <input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />
            {t('watch.field.enabled')}
          </label>
        </div>
      )}
      {error && (
        <div role="alert" className="selectable mt-3 flex items-start gap-2 rounded-md bg-err-bg px-3 py-2 text-err">
          <Icon name="alert" className="mt-0.5" />
          <span className="min-w-0 break-words">{error}</span>
        </div>
      )}
    </Dialog>
  );
}
