import { useState } from 'react';
import { Dialog, Field, Icon, Spinner } from './common';
import { invoke } from '../lib/ipc';
import { useT } from '../lib/i18n';
import { derivePackageName } from '../lib/names';
import type { DownloadItem } from '../lib/types';

/** Small form to finish an AI-failed file by hand (`ai_resolve_item`). */
export function BookInfoDialog({ item, onClose, onDone }: { item: DownloadItem; onClose: () => void; onDone: () => void }) {
  const t = useT();
  const [title, setTitle] = useState(derivePackageName(item.name));
  const [volume, setVolume] = useState('');
  const [author, setAuthor] = useState('');
  const [publisher, setPublisher] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async () => {
    if (!title.trim()) {
      setError(t('ai.resolve.titleRequired'));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await invoke('ai_resolve_item', {
        id: item.id,
        info: { title: title.trim(), volume: volume.trim(), author: author.trim(), publisher: publisher.trim(), confidence: 1 },
      });
      onDone();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  return (
    <Dialog
      title={t('ai.resolve.title')}
      width={480}
      onClose={onClose}
      onSubmit={() => void submit()}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            {t('common.cancel')}
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {busy ? <Spinner /> : <Icon name="check" size={14} />}
            {t('ai.resolve.submit')}
          </button>
        </>
      }
    >
      <p className="selectable m-0 mb-3 break-all text-muted">{t('ai.resolve.intro', { name: item.name })}</p>
      <Field label={t('ai.field.title')} htmlFor="bi-title">
        <input id="bi-title" data-autofocus className="input selectable w-full" value={title} onChange={(e) => setTitle(e.target.value)} spellCheck={false} />
      </Field>
      <Field label={t('ai.field.volume')} htmlFor="bi-volume" hint={t('ai.field.volumeHint')}>
        <input id="bi-volume" className="input selectable w-28" value={volume} onChange={(e) => setVolume(e.target.value)} spellCheck={false} />
      </Field>
      <Field label={t('ai.field.author')} htmlFor="bi-author">
        <input id="bi-author" className="input selectable w-full" value={author} onChange={(e) => setAuthor(e.target.value)} spellCheck={false} />
      </Field>
      <Field label={t('ai.field.publisher')} htmlFor="bi-publisher">
        <input id="bi-publisher" className="input selectable w-full" value={publisher} onChange={(e) => setPublisher(e.target.value)} spellCheck={false} />
      </Field>
      {error && (
        <div role="alert" className="selectable flex items-start gap-2 rounded-md bg-err-bg px-3 py-2 text-err">
          <Icon name="alert" className="mt-0.5" />
          <span className="min-w-0 break-words">{error}</span>
        </div>
      )}
    </Dialog>
  );
}
