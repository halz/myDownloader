import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { Dialog, Field, Icon, Spinner } from './common';
import { SendButton, SimpleAddFields, useSimpleAdd } from './SimpleAdd';
import type { Target } from '../lib/ipc';
import { useRemote } from '../lib/remote';
import { PackageFields, type PackageForm } from './PackageFields';
import { invoke } from '../lib/ipc';
import { refreshSettings, refreshWatches } from '../lib/actions';
import { IntervalField, useInterval } from './IntervalField';
import { formatIntervalSpan } from '../lib/watchFormat';
import { formatBytes } from '../lib/format';
import { useT } from '../lib/i18n';
import { applyExisting, duplicateOfName, existingQuery, hostOf, mergeRows, pageUrlsIn, rowId, shouldReadPages, suggestPackageName, type CheckSource, type Row } from '../lib/linkRows';
import { useApp } from '../lib/store';
import { useUi } from '../lib/ui';
import type { NewLink, PageInfo } from '../lib/types';

const COLS = 'grid-cols-[28px_minmax(0,1fr)_minmax(0,112px)_72px_minmax(0,142px)]';

function FullAddDialog({ picker }: { picker: ReactNode }) {
  const t = useT();
  const settings = useApp((s) => s.settings);
  const incoming = useUi((s) => s.addLinks.incoming);
  const consume = useUi((s) => s.consumeIncoming);
  const close = useUi((s) => s.closeAddLinks);
  const toast = useUi((s) => s.toast);
  const watches = useApp((s) => s.watches);
  const skipExisting = settings?.skipExisting ?? false;
  const skipDuplicates = settings?.skipDuplicateVolumes ?? false;

  const [text, setText] = useState('');
  const [rows, setRows] = useState<Row[]>([]);
  const [pages, setPages] = useState<PageInfo[]>([]);
  const [refreshing, setRefreshing] = useState(false);
  const [checking, setChecking] = useState(0);
  const [error, setError] = useState<string | null>(null);
  /** Page URLs found in clipboard text that have not been read (only a check the user runs reads them). */
  const [unread, setUnread] = useState<string[]>([]);
  const [adding, setAdding] = useState(false);
  /** Pages ticked "監視に追加", the watch interval, per-page failures, and what a failed submit already did. */
  const [watchTicks, setWatchTicks] = useState<Set<string>>(new Set());
  const interval = useInterval(1440);
  const [watchErrors, setWatchErrors] = useState<Record<string, string>>({});
  const [addedUrls, setAddedUrls] = useState<Set<string> | null>(null);
  /** Once the links were added, the table and the package fields are locked: a retry only retries the watches. */
  const locked = addedUrls !== null;
  /** Whether two or more pages were ticked when the links were added: a retry of one page keeps the same naming rule. */
  const [multiPages, setMultiPages] = useState<boolean | null>(null);
  useEffect(() => {
    if (watches === null) void refreshWatches();
  }, [watches]);
  const watchedUrls = useMemo(() => new Set((watches ?? []).map((w) => w.url)), [watches]);
  const [nameEdited, setNameEdited] = useState(false);
  const [form, setForm] = useState<PackageForm>({
    destDir: settings?.defaultDestDir ?? '',
    name: '',
    password: '',
    autoStart: settings?.autoStart ?? true,
    subfolder: settings?.packageSubfolder ?? true,
  });
  const formRef = useRef(form);
  formRef.current = form;
  /** The destination the existing marks were computed for. */
  const markedDest = useRef<string | null>(null);
  const existingSeq = useRef(0);
  const formInit = useRef(false);
  useEffect(() => {
    // settings may arrive after the dialog opened
    if (settings && !formInit.current) {
      formInit.current = true;
      setForm((f) => ({ ...f, destDir: f.destDir || settings.defaultDestDir, autoStart: settings.autoStart, subfolder: settings.packageSubfolder }));
    }
  }, [settings]);

  const runCheck = async (source: string, from: CheckSource) => {
    if (!source.trim()) return;
    setChecking((n) => n + 1);
    setError(null);
    try {
      const dest = formRef.current.destDir.trim();
      markedDest.current = dest;
      const res = await invoke('check_links', { text: source, destDir: dest || null, readPages: shouldReadPages(from) });
      if (res.links.length === 0 && res.pages.length === 0) setError(t('add.noLinks'));
      if (from === 'clipboard') {
        const found = pageUrlsIn(source);
        setUnread((u) => [...u, ...found.filter((x) => !u.includes(x))]);
      } else if (res.pages.length) {
        setUnread((u) => u.filter((x) => !res.pages.some((p) => p.url === x)));
      }
      setPages((ps) => [...ps.filter((p) => !res.pages.some((n) => n.url === p.url)), ...res.pages]);
      setRows((r) => mergeRows(r, res.links, skipExisting, skipDuplicates));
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
    if (auto.length) void runCheck(auto.join('\n'), 'clipboard');
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [incoming]);

  // changing the destination refreshes the 既存 marks locally (no network), not by re-checking the links
  const destDir = form.destDir.trim();
  const rowsRef = useRef(rows);
  rowsRef.current = rows;
  useEffect(() => {
    if (!destDir || markedDest.current === null || markedDest.current === destDir || rowsRef.current.length === 0) return;
    const timer = setTimeout(() => {
      const query = existingQuery(rowsRef.current);
      const seq = ++existingSeq.current;
      markedDest.current = destDir;
      if (query.length === 0) return;
      setRefreshing(true);
      invoke('find_existing', { destDir, keys: query.map((q) => q.key) })
        .then((flags) => {
          if (seq !== existingSeq.current) return;
          setRows((rs) => applyExisting(rs, query, flags, skipExisting, skipDuplicates));
        })
        .catch((e) => seq === existingSeq.current && setError(String(e)))
        .finally(() => seq === existingSeq.current && setRefreshing(false));
    }, 300);
    return () => clearTimeout(timer);
  }, [destDir, skipExisting, skipDuplicates]);

  const checkedRows = rows.filter((r) => r.checked);
  const packageNameFromPageTitle = settings?.packageNameFromPageTitle ?? false;
  useEffect(() => {
    if (nameEdited) return;
    const n = suggestPackageName(
      rows.filter((r) => r.checked).map((r) => r.link),
      pages,
      packageNameFromPageTitle,
    );
    setForm((f) => (f.name === n ? f : { ...f, name: n }));
  }, [rows, pages, nameEdited, packageNameFromPageTitle]);

  const stats = useMemo(() => {
    let online = 0;
    let offline = 0;
    let size = 0;
    let selected = 0;
    let existing = 0;
    let duplicates = 0;
    for (const r of rows) {
      if (r.link.existsLocally) existing++;
      if (r.link.duplicateOf) duplicates++;
      if (r.link.status === 'offline') offline++;
      else online++;
      if (r.checked) {
        selected++;
        size += r.link.size ?? 0;
      }
    }
    return { online, offline, size, selected, existing, duplicates };
  }, [rows]);

  const selectable = rows.filter((r) => r.link.status !== 'offline');
  const allChecked = selectable.length > 0 && selectable.every((r) => r.checked);
  const toggleAll = () =>
    setRows((rs) => rs.map((r) => (r.link.status === 'offline' ? r : { ...r, checked: !allChecked, touched: true })));

  const pending = text.trim().length > 0;
  const tickedPages = pages.filter((p) => !p.error && watchTicks.has(p.url) && !watchedUrls.has(p.url));
  const watchOnly = stats.selected === 0 && tickedPages.length > 0;
  const intervalOk = tickedPages.length === 0 || interval.minutes !== null;
  const canAdd =
    checking === 0 &&
    !adding &&
    form.destDir.trim() !== '' &&
    intervalOk &&
    ((stats.selected > 0 && form.name.trim() !== '') || watchOnly || (addedUrls !== null && tickedPages.length > 0));

  const add = async () => {
    setAdding(true);
    setError(null);
    const toastFn = toast;
    let n = 0;
    let done = addedUrls;
    try {
      if (done === null) {
        const links: NewLink[] = checkedRows.map(({ link: l }) => ({
          url: l.url,
          fileId: l.fileId,
          name: l.name,
          size: l.size,
          relativeDir: l.relativeDir,
          sourceUrl: l.sourceUrl,
        }));
        if (links.length > 0) {
          await invoke('add_package', {
            name: form.name.trim(),
            destDir: form.destDir.trim(),
            password: form.password.trim() || null,
            links,
            autoStart: form.autoStart,
            packageSubfolder: form.subfolder,
          });
        }
        n = links.length;
        done = new Set(links.map((l) => l.url));
        setAddedUrls(done);
        void refreshSettings();
      }
    } catch (e) {
      setError(String(e));
      setAdding(false);
      return;
    }
    // then the watches: every link of the page the dialog showed counts as dealt with (added now or left unticked)
    const multi = multiPages ?? tickedPages.length >= 2;
    setMultiPages(multi);
    const minutes = interval.minutes;
    const errors: Record<string, string> = {};
    let created = 0;
    if (minutes !== null) {
      for (const p of tickedPages) {
        // every link the dialog showed, whatever source it is listed under: the watch keys links by file id
        const seen = rows.map((r) => r.link.url);
        try {
          await invoke('add_watch', {
            url: p.url,
            destDir: form.destDir.trim(),
            intervalMinutes: minutes,
            downloadExisting: false,
            // two or more pages: each page's title names its packages
            packageName: !multi ? form.name.trim() || null : null,
            packageSubfolder: form.subfolder,
            password: form.password.trim() || null,
            seenLinks: seen,
          });
          created++;
        } catch (e) {
          errors[p.url] = String(e);
        }
      }
    }
    void refreshWatches();
    setWatchErrors(errors);
    const span = minutes !== null ? formatIntervalSpan(minutes, t) : '';
    if (created > 0) toastFn('success', t(n > 0 ? 'add.watch.summary' : 'add.watch.onlySummary', { n, p: created, span }));
    else if (n > 0) toastFn('success', t('add.added', { n }));
    if (Object.keys(errors).length === 0) {
      close();
    } else {
      if (created > 0 || n > 0) setWatchTicks((ts) => new Set([...ts].filter((u) => u in errors)));
      setAdding(false);
    }
  };

  const submit = () => {
    if (pending) {
      const src = text;
      setText('');
      void runCheck(src, 'user');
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
      width={840}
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
              {adding ? <Spinner /> : <Icon name={watchOnly || locked ? 'eye' : 'plus'} size={14} />}
              {t(watchOnly || locked ? 'add.watchOnly' : 'add.submit')}
            </button>
          )}
        </>
      }
    >
      {picker}
      <label htmlFor="add-text" className="mb-1 block text-muted">
        {rows.length ? t('add.moreLabel') : t('add.textLabel')}
      </label>
      <textarea
        id="add-text"
        data-autofocus
        className="input selectable w-full font-mono text-[12px]"
        rows={rows.length ? 2 : 5}
        value={text}
        disabled={locked}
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

      {unread.length > 0 && (
        <div role="note" data-testid="unread-pages" className="mt-2 flex items-start gap-2 rounded-md bg-warn-bg px-3 py-2 text-[12px] text-warn">
          <Icon name="alert" size={14} className="mt-px shrink-0" />
          <span className="min-w-0 flex-1">
            {t('add.unreadPages', { n: unread.length })}
            <span className="selectable block truncate text-muted" title={unread.join('\n')}>
              {unread.map(hostOf).join(', ')}
            </span>
          </span>
          <button
            type="button"
            className="btn btn-sm shrink-0"
            disabled={checking > 0}
            onClick={() => {
              // the button disappears once the pages are read: keep keyboard focus (and Escape) inside the dialog
              document.getElementById('add-text')?.focus();
              void runCheck(unread.join('\n'), 'user');
            }}
          >
            <Icon name="file" size={13} />
            {t('add.readPages')}
          </button>
        </div>
      )}

      {pages.length > 0 && (
        <ul className="m-0 mt-3 list-none space-y-1 p-0" aria-label={t('add.pages')}>
          {pages.map((p) => (
            <li
              key={p.url}
              className={`flex flex-wrap items-center gap-2 rounded-md border px-3 py-1.5 ${p.error ? 'border-err/40 bg-err-bg' : 'border-line bg-surface2'}`}
            >
              <Icon name={p.error ? 'alert' : 'file'} size={14} className={p.error ? 'text-err' : 'text-muted'} />
              <div className="min-w-0 flex-1">
                <div className="truncate font-medium" title={p.title || p.url}>
                  {p.error ? p.url : p.title || p.url}
                </div>
                <div className={`selectable truncate text-[12px] ${p.error ? 'text-err' : 'text-muted'}`} title={p.error ?? p.url}>
                  {p.error ? t('add.page.error', { error: p.error }) : `${t('add.page.links', { n: p.linkCount })} · ${hostOf(p.url)}`}
                </div>
              </div>
              {!p.error &&
                (watchedUrls.has(p.url) ? (
                  <span className="badge shrink-0 bg-ok-bg text-ok" title={t('add.watching.tip')} data-testid="page-watching">
                    <Icon name="eye" size={11} />
                    {t('add.watching')}
                  </span>
                ) : (
                  <label className="flex shrink-0 items-center gap-1.5">
                    <input
                      type="checkbox"
                      checked={watchTicks.has(p.url)}
                      onChange={(e) =>
                        setWatchTicks((ts) => {
                          const n = new Set(ts);
                          if (e.target.checked) n.add(p.url);
                          else n.delete(p.url);
                          return n;
                        })
                      }
                      data-testid="page-watch-tick"
                    />
                    {t('add.watchTick')}
                  </label>
                ))}
              {watchErrors[p.url] && (
                <div role="alert" data-testid="page-watch-error" className="selectable basis-full text-[12px] text-err">
                  {t('add.watch.failed', { error: watchErrors[p.url]! })}
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
      {tickedPages.length > 0 && (
        <div className="mt-1 text-[12px] text-muted" data-testid="watch-notes">
          <div>{t('add.watch.note')}</div>
          {(multiPages ?? tickedPages.length >= 2) && <div data-testid="watch-multi-note">{t('add.watch.multiNote')}</div>}
        </div>
      )}

      {rows.length > 0 && (
        <div className="mt-3 overflow-hidden rounded-md border border-line">
          <div className={`grid ${COLS} items-center gap-x-2 border-b border-line bg-surface2 px-2 py-1 text-[12px] text-muted`}>
            <input type="checkbox" checked={allChecked} disabled={locked} onChange={toggleAll} aria-label={t('add.selectAll')} />
            <span>{t('col.fileName')}</span>
            <span>{t('col.source')}</span>
            <span className="text-right">{t('col.size')}</span>
            <span>{t('col.status')}</span>
          </div>
          <div className="scroll-thin max-h-[clamp(110px,26vh,300px)] overflow-auto" role="table" aria-label={t('add.results')}>
            {rows.map((r) => {
              const off = r.link.status === 'offline';
              const src = r.link.sourceUrl;
              const srcPage = src ? pages.find((p) => p.url === src) : undefined;
              return (
                <label
                  key={rowId(r.link)}
                  className={`grid ${COLS} cursor-default items-center gap-x-2 border-b border-line/60 px-2 py-1 last:border-b-0 ${off ? 'bg-err-bg/40 text-muted' : 'hover:bg-hover/60'}`}
                  title={r.link.error ?? r.link.url}
                >
                  <input
                    type="checkbox"
                    checked={r.checked}
                    disabled={off || locked}
                    onChange={(e) => setRows((rs) => rs.map((x) => (x === r ? { ...x, checked: e.target.checked, touched: true } : x)))}
                    aria-label={r.link.name ?? r.link.url}
                  />
                  <span className={`truncate ${off ? 'line-through decoration-muted/60' : ''}`}>
                    {r.link.relativeDir && <span className="text-muted">{r.link.relativeDir}/</span>}
                    {r.link.name ?? <span className="text-muted">{r.link.url}</span>}
                  </span>
                  <span className="truncate text-[12px] text-muted" title={src ? `${srcPage?.title ?? ''}\n${src}`.trim() : undefined}>
                    {src ? (srcPage?.cleanTitle || hostOf(src)) : t('add.source.direct')}
                  </span>
                  <span className="tnum text-right text-muted">{formatBytes(r.link.size)}</span>
                  <span className="flex flex-nowrap gap-1">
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
                    {r.link.duplicateOf && (
                      <span className="badge bg-warn-bg text-warn" title={t('add.duplicate.tip', { name: duplicateOfName(rows, r.link) ?? '' })} data-testid="dup-badge">
                        <Icon name="copy" size={11} />
                        {t('add.duplicate')}
                      </span>
                    )}
                    {r.link.existsLocally && (
                      <span className="badge bg-warn-bg text-warn" title={t('add.existing.tip')}>
                        <Icon name="folder" size={11} />
                        {t('add.existing')}
                      </span>
                    )}
                  </span>
                </label>
              );
            })}
          </div>
          <div className="flex flex-wrap gap-x-3 border-t border-line bg-surface2 px-3 py-1 text-[12px] tnum text-muted">
            <span>{t('add.online', { n: stats.online })}</span>
            <span className={stats.offline ? 'text-err' : ''}>{t('add.offline', { n: stats.offline })}</span>
            {stats.existing > 0 && <span>{t('add.existing.count', { n: stats.existing })}</span>}
            {stats.duplicates > 0 && <span data-testid="dup-count">{t('add.duplicate.count', { n: stats.duplicates })}</span>}
            {refreshing && (
              <span className="flex items-center gap-1 text-accent" role="status">
                <Spinner size={11} />
                {t('add.existing.refreshing')}
              </span>
            )}
            {skipExisting && stats.existing > 0 && <span className="ml-auto">{t('add.existing.skipped')}</span>}
            {skipDuplicates && stats.duplicates > 0 && <span className={skipExisting && stats.existing > 0 ? '' : 'ml-auto'}>{t('add.duplicate.skipped')}</span>}
          </div>
        </div>
      )}

      {rows.length > 0 && (
        <div className="mt-4 border-t border-line pt-3">
          {locked && (
            <div role="note" data-testid="links-locked-note" className="mb-2 rounded-md bg-warn-bg px-3 py-1.5 text-[12px] text-warn">
              {t('add.watch.locked')}
            </div>
          )}
          <PackageFields disabled={locked} value={form} onChange={setForm} onNameEdited={() => setNameEdited(true)} recent={settings?.recentDestDirs ?? []}>
            {tickedPages.length > 0 && (
              <Field label={t('add.watch.interval')} htmlFor="add-watch-int">
                <IntervalField s={interval} id="add-watch-int" />
              </Field>
            )}
          </PackageFields>
        </div>
      )}
    </Dialog>
  );
}

/** "送り先の PC": links can go to another PC without switching to it. */
function DestPicker({ dest, onChange }: { dest: Target; onChange: (t: Target) => void }) {
  const t = useT();
  const info = useRemote((s) => s.info);
  const hosts = useRemote((s) => s.hosts) ?? [];
  const canLocal = info?.canDownload !== false;
  if (hosts.length === 0 && canLocal) return null;
  return (
    <div className="mb-3 flex flex-wrap items-center gap-2 rounded-md bg-surface2 px-3 py-2">
      <label htmlFor="add-dest-pc" className="font-medium">
        {t('remote.destPc')}
      </label>
      <select
        id="add-dest-pc"
        className="input min-w-0 flex-1"
        value={dest ?? ''}
        onChange={(e) => onChange(e.target.value === '' ? null : e.target.value)}
        data-testid="dest-pc"
      >
        {canLocal && <option value="">{t('remote.thisPc')}</option>}
        {hosts.map((h) => (
          <option key={h.id} value={h.id}>
            {h.name}
            {!h.online ? ` (${t('remote.offline')})` : ''}
            {h.role === 'addOnly' ? ` (${t('remote.role.addOnlyShort')})` : ''}
          </option>
        ))}
      </select>
    </div>
  );
}

/** This device's own check-and-add flow only works on the PC being operated; any other PC gets the links as text. */
function SimpleAddDialog({ dest, picker }: { dest: Target; picker: ReactNode }) {
  const t = useT();
  const incoming = useUi((s) => s.addLinks.incoming);
  const consume = useUi((s) => s.consumeIncoming);
  const close = useUi((s) => s.closeAddLinks);
  const s = useSimpleAdd(dest);
  const { setText } = s;
  useEffect(() => {
    if (incoming.length === 0) return;
    consume(incoming.map((i) => i.id));
    setText((cur) => [cur, ...incoming.map((i) => i.text)].filter(Boolean).join('\n'));
  }, [incoming, consume, setText]);
  return (
    <Dialog
      title={t('add.title')}
      width={640}
      onClose={close}
      onSubmit={() => void s.submit().then((ok) => ok && close())}
      footer={
        <>
          <button type="button" className="btn" onClick={close}>
            {t('common.cancel')}
          </button>
          <SendButton s={s} onDone={close} />
        </>
      }
    >
      {picker}
      <SimpleAddFields s={s} />
    </Dialog>
  );
}

export function AddLinksDialog() {
  const info = useRemote((s) => s.info);
  const hosts = useRemote((s) => s.hosts) ?? [];
  const target = useRemote((s) => s.target);
  const start = useUi((s) => s.addLinks.destHost);
  const canLocal = info?.canDownload !== false;
  const android = info?.platform === 'android';
  const [dest, setDest] = useState<Target>(() => {
    if (start === null && canLocal) return null;
    if (typeof start === 'string' && hosts.some((h) => h.id === start)) return start;
    return target;
  });
  const host = dest === null ? null : hosts.find((h) => h.id === dest);
  const full = !android && dest === target && (dest === null || (host?.online === true && host.role === 'full'));
  const picker = <DestPicker dest={dest} onChange={setDest} />;
  return full ? <FullAddDialog key="full" picker={picker} /> : <SimpleAddDialog key={`simple-${dest}`} dest={dest} picker={picker} />;
}
