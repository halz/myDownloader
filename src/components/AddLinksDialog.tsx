import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { Dialog, Icon, Spinner } from './common';
import { PackageFields, type PackageForm } from './PackageFields';
import { invoke } from '../lib/ipc';
import { refreshSettings } from '../lib/actions';
import { formatBytes } from '../lib/format';
import { useT } from '../lib/i18n';
import { derivePackageNameFromLinks } from '../lib/names';
import { useApp } from '../lib/store';
import { useUi } from '../lib/ui';
import type { CheckedLink, NewLink } from '../lib/types';

interface Row {
  link: CheckedLink;
  checked: boolean;
}

const rowId = (l: CheckedLink) => l.fileId || l.url;

/** Merges newly checked links into the existing rows (deduplicated by file id). */
export function mergeRows(rows: Row[], links: CheckedLink[]): Row[] {
  const seen = new Set(rows.map((r) => rowId(r.link)));
  const added = links.filter((l) => !seen.has(rowId(l))).map((link) => ({ link, checked: link.status !== 'offline' }));
  return added.length ? [...rows, ...added] : rows;
}

export function AddLinksDialog() {
  const t = useT();
  const settings = useApp((s) => s.settings);
  const incoming = useUi((s) => s.addLinks.incoming);
  const consume = useUi((s) => s.consumeIncoming);
  const close = useUi((s) => s.closeAddLinks);
  const toast = useUi((s) => s.toast);

  const [text, setText] = useState('');
  const [rows, setRows] = useState<Row[]>([]);
  const [checking, setChecking] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [nameEdited, setNameEdited] = useState(false);
  const [form, setForm] = useState<PackageForm>({
    destDir: settings?.defaultDestDir ?? '',
    name: '',
    password: '',
    autoStart: settings?.autoStart ?? true,
  });
  const formInit = useRef(false);
  useEffect(() => {
    // settings may arrive after the dialog opened
    if (settings && !formInit.current) {
      formInit.current = true;
      setForm((f) => ({ ...f, destDir: f.destDir || settings.defaultDestDir, autoStart: settings.autoStart }));
    }
  }, [settings]);

  const runCheck = async (source: string) => {
    if (!source.trim()) return;
    setChecking((n) => n + 1);
    setError(null);
    try {
      const links = await invoke('check_links', { text: source });
      if (links.length === 0) setError(t('add.noLinks'));
      else setRows((r) => mergeRows(r, links));
    } catch (e) {
      setError(String(e));
    } finally {
      setChecking((n) => n - 1);
    }
  };

  // links arriving while the dialog is open (clipboard watcher) are appended
  useEffect(() => {
    if (incoming.length === 0) return;
    consume(incoming.map((i) => i.id));
    const auto = incoming.filter((i) => i.auto).map((i) => i.text);
    const manual = incoming.filter((i) => !i.auto).map((i) => i.text);
    if (manual.length) setText((cur) => [cur, ...manual].filter(Boolean).join('\n'));
    if (auto.length) void runCheck(auto.join('\n'));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [incoming]);

  const checkedRows = rows.filter((r) => r.checked);
  useEffect(() => {
    if (nameEdited) return;
    const n = derivePackageNameFromLinks(checkedRows.map((r) => r.link));
    setForm((f) => (f.name === n ? f : { ...f, name: n }));
  }, [rows, nameEdited]); // eslint-disable-line react-hooks/exhaustive-deps

  const stats = useMemo(() => {
    let online = 0;
    let offline = 0;
    let size = 0;
    let selected = 0;
    for (const r of rows) {
      if (r.link.status === 'offline') offline++;
      else online++;
      if (r.checked) {
        selected++;
        size += r.link.size ?? 0;
      }
    }
    return { online, offline, size, selected };
  }, [rows]);

  const selectable = rows.filter((r) => r.link.status !== 'offline');
  const allChecked = selectable.length > 0 && selectable.every((r) => r.checked);
  const toggleAll = () => setRows((rs) => rs.map((r) => (r.link.status === 'offline' ? r : { ...r, checked: !allChecked })));

  const pending = text.trim().length > 0;
  const canAdd = stats.selected > 0 && checking === 0 && !adding && form.destDir.trim() !== '' && form.name.trim() !== '';

  const add = async () => {
    setAdding(true);
    setError(null);
    try {
      const links: NewLink[] = checkedRows.map(({ link: l }) => ({
        url: l.url,
        fileId: l.fileId,
        name: l.name,
        size: l.size,
        relativeDir: l.relativeDir,
      }));
      await invoke('add_package', {
        name: form.name.trim(),
        destDir: form.destDir.trim(),
        password: form.password.trim() || null,
        links,
        autoStart: form.autoStart,
      });
      toast('success', t('add.added', { n: links.length }));
      void refreshSettings();
      close();
    } catch (e) {
      setError(String(e));
      setAdding(false);
    }
  };

  const submit = () => {
    if (pending) {
      const src = text;
      setText('');
      void runCheck(src);
    } else if (canAdd) void add();
  };

  const onTextKey = (e: KeyboardEvent) => {
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      submit();
    }
  };

  return (
    <Dialog
      title={t('add.title')}
      width={780}
      onClose={close}
      onSubmit={submit}
      footer={
        <>
          <span className="mr-auto tnum text-muted">
            {rows.length > 0 && t('add.totals', { sel: stats.selected, total: rows.length, size: formatBytes(stats.size) })}
          </span>
          <button type="button" className="btn" onClick={close}>
            {t('common.cancel')}
          </button>
          {pending || rows.length === 0 ? (
            <button type="submit" className="btn btn-primary" disabled={!pending}>
              <Icon name="check" size={14} />
              {t('add.check')}
            </button>
          ) : (
            <button type="submit" className="btn btn-primary" disabled={!canAdd}>
              {adding ? <Spinner /> : <Icon name="plus" size={14} />}
              {t('add.submit')}
            </button>
          )}
        </>
      }
    >
      <label htmlFor="add-text" className="mb-1 block text-muted">
        {rows.length ? t('add.moreLabel') : t('add.textLabel')}
      </label>
      <textarea
        id="add-text"
        data-autofocus
        className="input selectable w-full font-mono text-[12px]"
        rows={rows.length ? 2 : 5}
        value={text}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={onTextKey}
        placeholder={t('add.placeholder')}
        spellCheck={false}
      />
      <div className="mt-1 flex items-center gap-2 text-[12px] text-muted">
        <span>{t('add.hint')}</span>
        {checking > 0 && (
          <span className="ml-auto flex items-center gap-1.5 text-accent" role="status">
            <Spinner />
            {t('add.checking')}
          </span>
        )}
      </div>

      {error && (
        <div role="alert" className="selectable mt-2 flex items-start gap-2 rounded-md bg-err-bg px-3 py-2 text-err">
          <Icon name="alert" className="mt-0.5" />
          <span className="min-w-0 break-words">{error}</span>
        </div>
      )}

      {rows.length > 0 && (
        <div className="mt-3 overflow-hidden rounded-md border border-line">
          <div className="grid grid-cols-[28px_minmax(0,1fr)_80px_96px] items-center gap-x-2 border-b border-line bg-surface2 px-2 py-1 text-[12px] text-muted">
            <input type="checkbox" checked={allChecked} onChange={toggleAll} aria-label={t('add.selectAll')} />
            <span>{t('col.fileName')}</span>
            <span className="text-right">{t('col.size')}</span>
            <span>{t('col.status')}</span>
          </div>
          <div className="scroll-thin max-h-[clamp(110px,26vh,300px)] overflow-auto" role="table" aria-label={t('add.results')}>
            {rows.map((r) => {
              const off = r.link.status === 'offline';
              return (
                <label
                  key={rowId(r.link)}
                  className={`grid cursor-default grid-cols-[28px_minmax(0,1fr)_80px_96px] items-center gap-x-2 border-b border-line/60 px-2 py-1 last:border-b-0 ${off ? 'bg-err-bg/40 text-muted' : 'hover:bg-hover/60'}`}
                  title={r.link.error ?? r.link.url}
                >
                  <input
                    type="checkbox"
                    checked={r.checked}
                    disabled={off}
                    onChange={(e) => setRows((rs) => rs.map((x) => (x === r ? { ...x, checked: e.target.checked } : x)))}
                    aria-label={r.link.name ?? r.link.url}
                  />
                  <span className={`truncate ${off ? 'line-through decoration-muted/60' : ''}`}>
                    {r.link.relativeDir && <span className="text-muted">{r.link.relativeDir}/</span>}
                    {r.link.name ?? <span className="text-muted">{r.link.url}</span>}
                  </span>
                  <span className="tnum text-right text-muted">{formatBytes(r.link.size)}</span>
                  <span>
                    {off ? (
                      <span className="badge bg-err-bg text-err">
                        <Icon name="x" size={11} />
                        {t('link.offline')}
                      </span>
                    ) : r.link.status === 'online' ? (
                      <span className="badge bg-ok-bg text-ok">
                        <Icon name="check" size={11} />
                        {t('link.online')}
                      </span>
                    ) : (
                      <span className="badge bg-warn-bg text-warn">{t('link.unknown')}</span>
                    )}
                  </span>
                </label>
              );
            })}
          </div>
          <div className="flex gap-3 border-t border-line bg-surface2 px-3 py-1 text-[12px] tnum text-muted">
            <span>{t('add.online', { n: stats.online })}</span>
            <span className={stats.offline ? 'text-err' : ''}>{t('add.offline', { n: stats.offline })}</span>
          </div>
        </div>
      )}

      {rows.length > 0 && (
        <div className="mt-4 border-t border-line pt-3">
          <PackageFields value={form} onChange={setForm} onNameEdited={() => setNameEdited(true)} recent={settings?.recentDestDirs ?? []} />
        </div>
      )}
    </Dialog>
  );
}
