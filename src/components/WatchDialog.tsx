import { useState } from 'react';
import { DirField, Dialog, Field, Icon, Spinner } from './common';
import { invoke } from '../lib/ipc';
import { refreshWatches } from '../lib/actions';
import { useT } from '../lib/i18n';
import { useApp } from '../lib/store';
import { useUi } from '../lib/ui';
import type { WatchPage } from '../lib/types';
import { MIN_INTERVAL, isHttpUrl } from '../lib/watch';
import { IntervalField, useInterval } from './IntervalField';
import { isAbsolutePath } from '../lib/rules';
import { watchCreatedMessage } from '../lib/watchFormat';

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
  const interval = useInterval(existing?.intervalMinutes ?? 60);
  const [packageName, setPackageName] = useState(existing?.packageName ?? '');
  const [subfolder, setSubfolder] = useState(existing?.packageSubfolder ?? settings?.packageSubfolder ?? true);
  const [password, setPassword] = useState(existing?.password ?? '');
  const [downloadExisting, setDownloadExisting] = useState(true);
  const [enabled, setEnabled] = useState(existing?.enabled ?? true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [touched, setTouched] = useState(false);

  const urlOk = isHttpUrl(url);
  const intervalN = interval.minutes;
  const destOk = destDir.trim() !== '' && isAbsolutePath(destDir);
  const valid = (editId != null || urlOk) && intervalN !== null && destOk;

  const submit = async () => {
    setTouched(true);
    if (!valid || intervalN === null) return;
    setBusy(true);
    setError(null);
    try {
      let created: WatchPage | null = null;
      const pkg = { packageName: packageName.trim() || null, packageSubfolder: subfolder, password: password.trim() || null };
      if (editId != null) await invoke('update_watch', { id: editId, destDir: destDir.trim(), intervalMinutes: intervalN, enabled, ...pkg });
      else created = await invoke('add_watch', { url: url.trim(), destDir: destDir.trim(), intervalMinutes: intervalN, downloadExisting, ...pkg, seenLinks: null });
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
        <IntervalField s={interval} id="w-int" showError={touched || interval.raw !== ''} />
      </Field>
      <Field label={t('watch.field.pkgName')} htmlFor="w-pkg" hint={t('watch.field.pkgNameHint')}>
        <input id="w-pkg" className="input selectable w-full" value={packageName} onChange={(e) => setPackageName(e.target.value)} placeholder={t('watch.pkg.fromTitle')} spellCheck={false} autoComplete="off" />
      </Field>
      <Field label={t('watch.field.password')} htmlFor="w-pw" hint={t('watch.field.passwordHint')}>
        <input id="w-pw" className="input selectable w-full" value={password} onChange={(e) => setPassword(e.target.value)} spellCheck={false} autoComplete="off" />
      </Field>
      <div className="mb-3 grid grid-cols-[128px_minmax(0,1fr)] gap-x-3">
        <span />
        <label className="flex items-center gap-2">
          <input id="w-subfolder" type="checkbox" checked={subfolder} onChange={(e) => setSubfolder(e.target.checked)} />
          {t('watch.field.subfolder')}
        </label>
      </div>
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
