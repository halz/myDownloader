import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Dialog, Icon, Spinner } from '../components/common';
import { PackageFields, type PackageForm } from '../components/PackageFields';
import { invoke } from '../lib/ipc';
import { refreshSettings } from '../lib/actions';
import { formatBytes, formatDate } from '../lib/format';
import { useT } from '../lib/i18n';
import { derivePackageName } from '../lib/names';
import { useApp } from '../lib/store';
import { useUi } from '../lib/ui';
import { RemoteUnavailable } from '../components/RemoteViews';
import { useIsRemote } from '../lib/remote';
import type { FolderListing, RemoteFile, SortColumn, SortDirection } from '../lib/types';

interface Crumb {
  id: string | null;
  name: string;
}

/** Browsing the Rapidgator folders is a command a remote device may not call (`browse_folder`). */
export function MyFilesScreen() {
  const t = useT();
  const remote = useIsRemote();
  if (remote) return <RemoteUnavailable title={t('remote.files.title')} body={t('remote.files.body')} />;
  return <LocalFilesScreen />;
}

function LocalFilesScreen() {
  const t = useT();
  const account = useApp((s) => s.account);
  const [path, setPath] = useState<Crumb[]>([{ id: null, name: '' }]);
  const [page, setPage] = useState(1);
  const [sortColumn, setSortColumn] = useState<SortColumn>('name');
  const [sortDirection, setSortDirection] = useState<SortDirection>('ASC');
  const [listing, setListing] = useState<FolderListing | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [selFolders, setSelFolders] = useState<ReadonlySet<string>>(new Set());
  const [selFiles, setSelFiles] = useState<ReadonlySet<string>>(new Set());
  const [dialog, setDialog] = useState(false);
  const reqId = useRef(0);

  const current = path[path.length - 1]!;

  const load = useCallback(async () => {
    const id = ++reqId.current;
    setLoading(true);
    setError(null);
    try {
      const l = await invoke('browse_folder', { folderId: current.id, page, sortColumn, sortDirection });
      if (id !== reqId.current) return;
      setListing(l);
    } catch (e) {
      if (id !== reqId.current) return;
      setError(String(e));
      setListing(null);
    } finally {
      if (id === reqId.current) setLoading(false);
    }
  }, [current.id, page, sortColumn, sortDirection]);

  useEffect(() => {
    void load();
  }, [load, account?.loggedIn]);

  useEffect(() => {
    setSelFolders(new Set());
    setSelFiles(new Set());
  }, [current.id, page, sortColumn, sortDirection]);

  const enter = (id: string, name: string) => {
    setPath((p) => [...p, { id, name }]);
    setPage(1);
  };
  const goTo = (idx: number) => {
    setPath((p) => p.slice(0, idx + 1));
    setPage(1);
  };
  const sortBy = (c: SortColumn) => {
    if (c === sortColumn) setSortDirection((d) => (d === 'ASC' ? 'DESC' : 'ASC'));
    else {
      setSortColumn(c);
      setSortDirection(c === 'name' ? 'ASC' : 'DESC');
    }
    setPage(1);
  };

  const folders = listing?.folders ?? [];
  const files = listing?.files ?? [];
  const total = folders.length + files.length;
  const selCount = selFolders.size + selFiles.size;
  const allSel = total > 0 && selCount === total;
  const toggleAll = () => {
    if (allSel) {
      setSelFolders(new Set());
      setSelFiles(new Set());
    } else {
      setSelFolders(new Set(folders.map((f) => f.folderId)));
      setSelFiles(new Set(files.map((f) => f.fileId)));
    }
  };
  const toggle = (set: ReadonlySet<string>, id: string, fn: (s: Set<string>) => void) => {
    const n = new Set(set);
    if (n.has(id)) n.delete(id);
    else n.add(id);
    fn(n);
  };

  const selectedFiles = files.filter((f) => selFiles.has(f.fileId));
  const selectedFolders = folders.filter((f) => selFolders.has(f.folderId));
  const selSize = selectedFiles.reduce((a, f) => a + f.size, 0) + selectedFolders.reduce((a, f) => a + f.sizeFiles, 0);

  const sortHead = (col: SortColumn, label: string, className = '') => {
    const active = sortColumn === col;
    return (
      <button
        className={`flex items-center gap-1 rounded px-1 py-0.5 hover:bg-hover ${active ? 'font-semibold text-fg' : ''} ${className}`}
        onClick={() => sortBy(col)}
        aria-label={`${label} (${active ? (sortDirection === 'ASC' ? t('files.asc') : t('files.desc')) : t('files.sort')})`}
      >
        {label}
        {active && <Icon name={sortDirection === 'ASC' ? 'sortAsc' : 'sortDesc'} size={12} />}
      </button>
    );
  };

  const GRID = 'grid grid-cols-[28px_minmax(0,1fr)_96px_110px] items-center gap-x-3 px-3';

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex items-center gap-2 border-b border-line bg-surface px-3 py-2">
        <nav aria-label={t('files.breadcrumb')} className="flex min-w-0 flex-1 flex-wrap items-center gap-0.5">
          {path.map((c, i) => (
            <span key={i} className="flex items-center gap-0.5">
              {i > 0 && <Icon name="chevron" size={12} className="text-muted" />}
              <button
                className={`btn btn-ghost btn-sm ${i === path.length - 1 ? 'font-semibold' : 'text-muted'}`}
                onClick={() => goTo(i)}
                aria-current={i === path.length - 1 ? 'page' : undefined}
              >
                {i === 0 ? (
                  <>
                    <Icon name="cloud" size={14} />
                    {t('files.root')}
                  </>
                ) : (
                  c.name
                )}
              </button>
            </span>
          ))}
        </nav>
        <button className="btn" onClick={() => void load()} disabled={loading}>
          <Icon name="refresh" size={13} />
          {t('files.reload')}
        </button>
        <button className="btn btn-primary" disabled={selCount === 0} onClick={() => setDialog(true)}>
          <Icon name="download" size={14} />
          {t('files.downloadSelected')}
        </button>
      </div>

      <div className={`${GRID} h-7 border-b border-line bg-surface text-[12px] text-muted`}>
        <input type="checkbox" checked={allSel} onChange={toggleAll} disabled={total === 0} aria-label={t('add.selectAll')} />
        {sortHead('name', t('col.name'), 'justify-self-start')}
        {sortHead('size', t('col.size'), 'justify-self-end')}
        {sortHead('created', t('col.created'))}
      </div>

      <div className="scroll-thin relative min-h-0 flex-1 overflow-auto bg-surface">
        {loading && !listing && (
          <div className="flex h-full items-center justify-center gap-2 text-muted" role="status">
            <Spinner size={16} />
            {t('files.loading')}
          </div>
        )}
        {error && (
          <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center" role="alert">
            <Icon name="alert" size={28} className="text-err" />
            <div className="selectable max-w-[520px] break-words text-err">{error}</div>
            <button className="btn" onClick={() => void load()}>
              <Icon name="retry" size={13} />
              {t('common.retry')}
            </button>
          </div>
        )}
        {listing && (
          <div className={loading ? 'opacity-60 transition-opacity' : ''} aria-busy={loading}>
            {total === 0 && <div className="py-16 text-center text-muted">{t('files.empty')}</div>}
            {folders.map((f) => (
              <div
                key={f.folderId}
                className={`${GRID} h-8 border-b border-line/60 ${selFolders.has(f.folderId) ? 'bg-sel' : 'hover:bg-hover/60'}`}
              >
                <input
                  type="checkbox"
                  checked={selFolders.has(f.folderId)}
                  onChange={() => toggle(selFolders, f.folderId, setSelFolders)}
                  aria-label={f.name}
                />
                <button className="flex min-w-0 items-center gap-2 text-left hover:underline" onClick={() => enter(f.folderId, f.name)} title={f.name}>
                  <Icon name="folder" size={15} className="text-accent" />
                  <span className="truncate font-medium">{f.name}</span>
                  <span className="shrink-0 text-[12px] text-muted tnum">{t('files.counts', { d: f.nbFolders, f: f.nbFiles })}</span>
                </button>
                <span className="tnum text-right text-muted">{formatBytes(f.sizeFiles)}</span>
                <span className="tnum text-muted">{formatDate(f.created)}</span>
              </div>
            ))}
            {files.map((f) => (
              <div key={f.fileId} className={`${GRID} h-8 border-b border-line/60 ${selFiles.has(f.fileId) ? 'bg-sel' : 'hover:bg-hover/60'}`}>
                <input type="checkbox" checked={selFiles.has(f.fileId)} onChange={() => toggle(selFiles, f.fileId, setSelFiles)} aria-label={f.name} />
                <label className="flex min-w-0 cursor-default items-center gap-2" title={f.name}>
                  <Icon name="file" size={15} className="text-muted" />
                  <span className="truncate">{f.name}</span>
                </label>
                <span className="tnum text-right text-muted">{formatBytes(f.size)}</span>
                <span className="tnum text-muted">{formatDate(f.created)}</span>
              </div>
            ))}
          </div>
        )}
      </div>

      <div className="flex items-center gap-3 border-t border-line bg-surface px-3 py-1.5 text-muted">
        <span className="tnum">
          {selCount > 0 ? t('files.selected', { n: selCount, size: formatBytes(selSize) }) : t('files.summary', { d: listing?.folder.nbFolders ?? 0, f: listing?.folder.nbFiles ?? 0 })}
        </span>
        {listing && listing.totalPages > 1 && <Pager page={listing.page} total={listing.totalPages} onPage={setPage} />}
      </div>

      {dialog && (
        <RemoteDialog
          files={selectedFiles}
          folderIds={selectedFolders.map((f) => f.folderId)}
          defaultName={selectedFolders.length === 1 && selectedFiles.length === 0 ? selectedFolders[0]!.name : defaultName(selectedFiles, current.name)}
          onClose={() => setDialog(false)}
        />
      )}
    </div>
  );
}

function defaultName(files: RemoteFile[], folderName: string): string {
  return derivePackageName(files[0]?.name) || folderName;
}

function Pager({ page, total, onPage }: { page: number; total: number; onPage: (p: number) => void }) {
  const t = useT();
  const nums = useMemo(() => {
    const s = new Set<number>([1, total, page - 1, page, page + 1]);
    return [...s].filter((n) => n >= 1 && n <= total).sort((a, b) => a - b);
  }, [page, total]);
  return (
    <nav className="ml-auto flex items-center gap-1" aria-label={t('files.pager')}>
      <button className="btn btn-sm" disabled={page <= 1} onClick={() => onPage(page - 1)}>
        {t('files.prev')}
      </button>
      {nums.map((n, i) => (
        <span key={n} className="flex items-center gap-1">
          {i > 0 && n - nums[i - 1]! > 1 && <span>…</span>}
          <button className={`btn btn-sm tnum ${n === page ? 'btn-primary' : ''}`} aria-current={n === page ? 'page' : undefined} onClick={() => onPage(n)}>
            {n}
          </button>
        </span>
      ))}
      <button className="btn btn-sm" disabled={page >= total} onClick={() => onPage(page + 1)}>
        {t('files.next')}
      </button>
    </nav>
  );
}

function RemoteDialog({
  files,
  folderIds,
  defaultName,
  onClose,
}: {
  files: RemoteFile[];
  folderIds: string[];
  defaultName: string;
  onClose: () => void;
}) {
  const t = useT();
  const settings = useApp((s) => s.settings);
  const toast = useUi((s) => s.toast);
  const setRoute = useUi((s) => s.setRoute);
  const [form, setForm] = useState<PackageForm>({
    destDir: settings?.defaultDestDir ?? '',
    name: defaultName,
    password: '',
    autoStart: settings?.autoStart ?? true,
    subfolder: settings?.packageSubfolder ?? true,
  });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ok = form.destDir.trim() !== '' && form.name.trim() !== '' && !busy;

  const submit = async () => {
    if (!ok) return;
    setBusy(true);
    setError(null);
    try {
      await invoke('add_remote', {
        name: form.name.trim(),
        destDir: form.destDir.trim(),
        password: form.password.trim() || null,
        files,
        folderIds,
        autoStart: form.autoStart,
        packageSubfolder: form.subfolder,
      });
      toast('success', t('files.queued', { n: files.length + folderIds.length }));
      void refreshSettings();
      onClose();
      setRoute('downloads');
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  return (
    <Dialog
      title={t('files.dialog.title')}
      width={560}
      onClose={onClose}
      onSubmit={() => void submit()}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            {t('common.cancel')}
          </button>
          <button type="submit" className="btn btn-primary" disabled={!ok}>
            {busy ? <Spinner /> : <Icon name="download" size={14} />}
            {t('files.dialog.submit')}
          </button>
        </>
      }
    >
      <p className="mt-0 text-muted">{t('files.dialog.summary', { f: files.length, d: folderIds.length })}</p>
      <PackageFields value={form} onChange={setForm} onNameEdited={() => {}} recent={settings?.recentDestDirs ?? []} />
      {error && (
        <div role="alert" className="selectable mt-3 flex items-start gap-2 rounded-md bg-err-bg px-3 py-2 text-err">
          <Icon name="alert" className="mt-0.5" />
          <span className="break-words">{error}</span>
        </div>
      )}
    </Dialog>
  );
}
