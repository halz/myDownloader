import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from 'react';
import { AiBadge, ConfirmDialog, Icon, ProgressBar, StateBadge } from '../components/common';
import { BookInfoDialog } from '../components/BookInfoDialog';
import { RenameDialog } from '../components/RenameDialog';
import { ContextMenu, type MenuItem } from '../components/ContextMenu';
import { invoke } from '../lib/ipc';
import { refreshPackages, run } from '../lib/actions';
import { etaSeconds, formatBytes, formatClock, formatCountdown, formatEta, formatSpeed, percent } from '../lib/format';
import { useT, type TFn } from '../lib/i18n';
import { useList } from '../lib/listStore';
import { copyText } from '../lib/platform';
import { aiRetryableIds, isAiResolvable, isUnverified, pausableIds, retryableIds, startableIds } from '../lib/itemActions';
import { itemKey, pkgKey, resolveSelection } from '../lib/selection';
import { useApp, type PkgMeta } from '../lib/store';
import { useUi } from '../lib/ui';
import { useRemote } from '../lib/remote';
import type { DownloadItem } from '../lib/types';

const ROW_H = 32;
const OVERSCAN = 8;
const GRID = 'grid grid-cols-[minmax(0,1fr)_68px_128px_74px_52px_108px] items-center gap-x-3 px-3';

type Row = { key: string; kind: 'pkg'; pkg: PkgMeta } | { key: string; kind: 'item'; id: number; pkgId: number };

interface RowHandlers {
  onClick: (key: string, e: MouseEvent) => void;
  onContext: (key: string, e: MouseEvent) => void;
  onToggle: (pkgId: number) => void;
}

// ------------------------------------------------------------------- rows

const ItemRow = memo(function ItemRow({
  id,
  rowKey,
  top,
  selected,
  h,
}: {
  id: number;
  rowKey: string;
  top: number;
  selected: boolean;
  h: RowHandlers;
}) {
  const t = useT();
  const it = useApp((s) => s.itemsById[id]);
  const verifyMd5 = useApp((s) => s.settings?.verifyMd5 ?? false);
  if (!it) return null;
  const unverified = isUnverified(it, verifyMd5);
  const verified = verifyMd5 && it.state === 'completed' && it.verified;
  const pct = it.state === 'completed' ? 100 : percent(it.downloaded, it.size);
  const active = it.state === 'downloading';
  const tone = it.state === 'failed' ? 'err' : it.state === 'completed' ? 'ok' : it.state === 'paused' ? 'warn' : 'accent';
  return (
    <div
      role="row"
      aria-selected={selected}
      onClick={(e) => h.onClick(rowKey, e)}
      onContextMenu={(e) => h.onContext(rowKey, e)}
      className={`${GRID} absolute left-0 right-0 border-b border-line/60 ${selected ? 'bg-sel' : 'hover:bg-hover/60'}`}
      style={{ top, height: ROW_H }}
    >
      <div className="flex min-w-0 items-center gap-1.5 pl-7" title={[it.name, it.error, it.aiError].filter(Boolean).join('\n')}>
        <Icon name="file" size={13} className="text-muted" />
        <span className="truncate">
          {it.relativeDir && <span className="text-muted">{it.relativeDir}/</span>}
          {it.name}
        </span>
        {it.aiState !== 'none' && <AiBadge state={it.aiState} label={t(`ai.state.${it.aiState}`)} error={it.aiError} />}
        {(it.error || it.aiError) && <span className="min-w-0 max-w-[55%] shrink-[3] truncate text-[12px] text-err">{it.error ?? it.aiError}</span>}
      </div>
      <div className="tnum text-right text-muted">{formatBytes(it.size)}</div>
      <ProgressBar value={pct} tone={tone} label={it.name} />
      <div className="tnum text-right">{active ? formatSpeed(it.speed) : ''}</div>
      <div className="tnum text-right text-muted">{active ? formatEta(etaSeconds(it.size, it.downloaded, it.speed)) : ''}</div>
      <div className="flex min-w-0 items-center gap-1">
        {unverified ? (
          <span className="badge bg-warn-bg text-warn" title={t('dl.unverified.tip')}>
            <Icon name="alert" size={11} />
            {t(`state.${it.state}`)} · {t('dl.unverified')}
          </span>
        ) : (
          <StateBadge state={it.state} label={t(`state.${it.state}`)} />
        )}
        {verified && (
          <span className="shrink-0 text-muted" title={t('dl.verified.tip')} aria-label={t('dl.verified.tip')}>
            <Icon name="check" size={11} />
          </span>
        )}
      </div>
    </div>
  );
});

const PackageRow = memo(function PackageRow({
  pkg,
  rowKey,
  top,
  selected,
  collapsed,
  h,
}: {
  pkg: PkgMeta;
  rowKey: string;
  top: number;
  selected: boolean;
  collapsed: boolean;
  h: RowHandlers;
}) {
  const t = useT();
  const agg = useApp((s) => s.aggs[pkg.id]);
  if (!agg) return null;
  const extracting = pkg.extractState === 'extracting';
  const pct = agg.status === 'completed' ? 100 : percent(agg.downloaded, agg.size);
  const tone = agg.status === 'failed' ? 'err' : agg.status === 'completed' ? 'ok' : agg.status === 'paused' ? 'warn' : 'accent';
  const active = agg.counts.downloading > 0;
  return (
    <div
      role="row"
      aria-selected={selected}
      aria-expanded={!collapsed}
      onClick={(e) => h.onClick(rowKey, e)}
      onDoubleClick={() => h.onToggle(pkg.id)}
      onContextMenu={(e) => h.onContext(rowKey, e)}
      className={`${GRID} absolute left-0 right-0 border-b border-line font-medium ${selected ? 'bg-sel' : 'bg-surface2 hover:bg-hover'}`}
      style={{ top, height: ROW_H }}
    >
      <div className="flex min-w-0 items-center gap-1" title={pkg.extractError ? `${pkg.name}\n${pkg.extractError}` : `${pkg.name}\n${pkg.destDir}`}>
        <button
          className="btn btn-ghost btn-sm !h-5 !w-5 !p-0"
          aria-label={collapsed ? t('dl.expand') : t('dl.collapse')}
          onClick={(e) => {
            e.stopPropagation();
            h.onToggle(pkg.id);
          }}
        >
          <Icon name="chevron" size={13} className={`transition-transform ${collapsed ? '' : 'rotate-90'}`} />
        </button>
        <Icon name="archive" size={14} className="text-muted" />
        <span className="truncate">{pkg.name}</span>
        <span className="shrink-0 font-normal text-muted tnum">({agg.total})</span>
        {pkg.extractError && <span className="min-w-0 max-w-[45%] shrink-[3] truncate text-[12px] font-normal text-err">{pkg.extractError}</span>}
      </div>
      <div className="tnum text-right text-muted">{formatBytes(agg.size)}</div>
      {extracting ? (
        <div className="flex min-w-0 items-center gap-1.5">
          <span className="shrink-0 text-[11px] font-normal text-muted">{t('dl.extracting.short')}</span>
          <div className="min-w-0 flex-1">
            <ProgressBar value={Math.round(pkg.extractProgress * 100)} tone="warn" label={t('extract.extracting')} />
          </div>
        </div>
      ) : (
        <ProgressBar value={pct} tone={tone} label={pkg.name} />
      )}
      <div className="tnum text-right font-normal">{active ? formatSpeed(agg.speed) : ''}</div>
      <div className="tnum text-right font-normal text-muted">{active ? formatEta(etaSeconds(agg.size, agg.downloaded, agg.speed)) : ''}</div>
      <div className="flex min-w-0 items-center gap-1">
        {agg.status === 'completed' && pkg.extractState !== 'none' ? (
          <ExtractBadge state={pkg.extractState} t={t} />
        ) : (
          <StateBadge state={agg.status} label={t(`state.${agg.status}`)} />
        )}
      </div>
    </div>
  );
});

function ExtractBadge({ state, t }: { state: PkgMeta['extractState']; t: TFn }) {
  if (state === 'extracting')
    return (
      <span className="badge bg-accent-bg text-accent">
        <Icon name="archive" size={11} />
        {t('extract.extracting')}
      </span>
    );
  if (state === 'done')
    return (
      <span className="badge bg-ok-bg text-ok">
        <Icon name="check" size={11} />
        {t('extract.done')}
      </span>
    );
  return (
    <span className="badge bg-err-bg text-err">
      <Icon name="alert" size={11} />
      {t('extract.failed')}
    </span>
  );
}

// ------------------------------------------------------------ API hold

function ApiHoldBanner() {
  const t = useT();
  const st = useApp((s) => s.apiStatus);
  const [now, setNow] = useState(() => Date.now());
  const held = !!st && !st.available;
  useEffect(() => {
    if (!held) return;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [held]);
  if (!st || st.available) return null;
  const left = st.retryAt != null ? st.retryAt - now / 1000 : null;
  return (
    <div role="status" className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b border-line bg-warn-bg px-3 py-2" data-testid="api-hold">
      <Icon name="alert" size={15} className="shrink-0 text-warn" />
      <div className="min-w-0 flex-1">
        <div className="font-medium text-warn">{t('api.hold.title')}</div>
        <div className="truncate text-[12px] text-fg" title={st.message ?? undefined}>
          {st.message || t('api.hold.noMessage')}
        </div>
        <div className="tnum text-[12px] text-muted" data-testid="api-hold-next">
          {st.retryAt == null
            ? t('api.hold.manual')
            : left! > 0
              ? t('api.hold.next', { time: formatClock(st.retryAt), left: formatCountdown(left!) })
              : t('api.hold.now')}
        </div>
      </div>
      <button className="btn" onClick={() => void run(async () => useApp.getState().setApiStatus(await invoke('resume_api')))}>
        <Icon name="retry" size={13} />
        {t('api.hold.retryNow')}
      </button>
    </div>
  );
}

// ------------------------------------------------------------------ screen

export function DownloadsScreen() {
  const t = useT();
  const packages = useApp((s) => s.packages);
  const loaded = useApp((s) => s.loaded);
  const collapsed = useList((s) => s.collapsed);
  const sel = useList((s) => s.sel);
  const toast = useUi((s) => s.toast);
  const openAddLinks = useUi((s) => s.openAddLinks);

  const rows = useMemo<Row[]>(() => {
    const out: Row[] = [];
    for (const p of packages) {
      out.push({ key: pkgKey(p.id), kind: 'pkg', pkg: p });
      if (!collapsed.has(p.id)) for (const id of p.itemIds) out.push({ key: itemKey(id), kind: 'item', id, pkgId: p.id });
    }
    return out;
  }, [packages, collapsed]);
  const order = useMemo(() => rows.map((r) => r.key), [rows]);
  const orderRef = useRef(order);
  orderRef.current = order;

  useEffect(() => useList.getState().prune(new Set(order)), [order]);

  // virtual window
  const scroller = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [vh, setVh] = useState(600);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setVh(el.clientHeight));
    ro.observe(el);
    setVh(el.clientHeight);
    return () => ro.disconnect();
  }, [loaded, rows.length === 0]);
  const start = Math.max(0, Math.floor(scrollTop / ROW_H) - OVERSCAN);
  const end = Math.min(rows.length, Math.ceil((scrollTop + vh) / ROW_H) + OVERSCAN);

  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const [renameIds, setRenameIds] = useState<number[] | null>(null);
  const [resolveItem, setResolveItem] = useState<DownloadItem | null>(null);
  const [confirm, setConfirm] = useState<{ packageIds: number[]; itemIds: number[] } | null>(null);

  const getResolved = useCallback(() => resolveSelection(useList.getState().sel.selected, useApp.getState().packages), []);

  const handlers = useMemo<RowHandlers>(
    () => ({
      onClick: (key, e) => {
        useList.getState().click(orderRef.current, key, { ctrl: e.ctrlKey || e.metaKey, shift: e.shiftKey });
        scroller.current?.focus({ preventScroll: true });
      },
      onContext: (key, e) => {
        e.preventDefault();
        if (!useList.getState().sel.selected.has(key)) useList.getState().selectOnly(key);
        setMenu({ x: e.clientX, y: e.clientY });
      },
      onToggle: (id) => useList.getState().toggleCollapsed(id),
    }),
    [],
  );

  // ------------------------------------------------------------ actions
  const itemsOf = (ids: number[]): DownloadItem[] => {
    const m = useApp.getState().itemsById;
    return ids.map((i) => m[i]).filter((x): x is DownloadItem => !!x);
  };
  const doStart = () => {
    const ids = startableIds(itemsOf(getResolved().allItemIds));
    if (ids.length) void run(() => invoke('start_items', { ids }));
  };
  const doPause = () => {
    const ids = pausableIds(itemsOf(getResolved().allItemIds));
    if (ids.length) void run(() => invoke('pause_items', { ids }));
  };
  const doRetry = () => {
    const ids = retryableIds(itemsOf(getResolved().allItemIds));
    if (ids.length) void run(() => invoke('retry_items', { ids }));
  };
  const doAiRetry = () => {
    const ids = aiRetryableIds(itemsOf(getResolved().allItemIds));
    if (ids.length) void run(() => invoke('ai_retry_items', { ids }).then(() => toast('info', t('ai.retry.started', { n: ids.length }))));
  };
  const doAiResolve = () => {
    const it = itemsOf(getResolved().allItemIds).find(isAiResolvable);
    if (it) setResolveItem(it);
  };
  const doRename = () => {
    const ids = getResolved().allItemIds;
    if (ids.length) setRenameIds(ids);
  };
  const doExtract = () => {
    const { packageIds } = getResolved();
    const app = useApp.getState();
    for (const id of packageIds) {
      if (app.aggs[id]?.status === 'completed') void run(() => invoke('extract_package', { packageId: id }));
    }
  };
  const doOpen = () => {
    const first = [...useList.getState().sel.selected].sort((a, b) => order.indexOf(a) - order.indexOf(b))[0];
    if (!first) return;
    const id = Number(first.slice(2));
    // the backend knows the real file name (`.part`, sanitised, de-duplicated), so it resolves the path
    if (first.startsWith('p:')) void run(() => invoke('open_package_dir', { packageId: id }));
    else void run(() => invoke('reveal_item', { id }));
  };
  const doCopy = () => {
    const urls = itemsOf(getResolved().allItemIds).map((i) => i.url);
    void run(async () => {
      await copyText(urls.join('\n'));
      toast('success', t('dl.copied', { n: urls.length }));
    });
  };
  const askDelete = () => {
    const r = getResolved();
    if (r.packageIds.length + r.standaloneItemIds.length === 0) return;
    setConfirm({ packageIds: r.packageIds, itemIds: r.standaloneItemIds });
  };
  const doDelete = async (deleteFiles: boolean) => {
    const c = confirm;
    setConfirm(null);
    if (!c) return;
    await run(async () => {
      if (c.packageIds.length) await invoke('remove_packages', { ids: c.packageIds, deleteFiles });
      if (c.itemIds.length) await invoke('remove_items', { ids: c.itemIds, deleteFiles });
    });
    useList.getState().clear();
    void refreshPackages();
  };

  const resolved = resolveSelection(sel.selected, packages);
  const hasSel = sel.selected.size > 0;
  const aggs = useApp.getState().aggs;
  const canExtract = resolved.packageIds.some((id) => aggs[id]?.status === 'completed');
  const selItems = itemsOf(resolved.allItemIds);
  const canStart = startableIds(selItems).length > 0;
  const canPause = pausableIds(selItems).length > 0;
  const canRetry = retryableIds(selItems).length > 0;
  const hasAi = selItems.some((i) => i.aiState !== 'none');
  const canAiRetry = aiRetryableIds(selItems).length > 0;
  const canAiResolve = selItems.length === 1 && isAiResolvable(selItems[0]!);

  const remoteNow = useRemote((s) => s.target !== null);
  const menuItems: MenuItem[] = [
    { label: t('menu.start'), icon: 'play', onClick: doStart, disabled: !canStart },
    { label: t('menu.pause'), icon: 'pause', onClick: doPause, disabled: !canPause },
    { label: t('menu.retry'), icon: 'retry', onClick: doRetry, disabled: !canRetry },
    ...(hasAi
      ? ([
          { label: t('menu.aiRetry'), icon: 'spark', onClick: doAiRetry, disabled: !canAiRetry },
          { label: t('menu.aiResolve'), icon: 'edit', onClick: doAiResolve, disabled: !canAiResolve },
        ] as MenuItem[])
      : []),
    ...(resolved.packageIds.length ? ([{ label: t('menu.extract'), icon: 'archive', onClick: doExtract, disabled: !canExtract }] as MenuItem[]) : []),
    { label: t('menu.rename'), icon: 'edit', onClick: doRename, disabled: selItems.length === 0 },
    { separator: true },
    { label: remoteNow ? `${t('menu.openFolder')} (${t('remote.denied.short')})` : t('menu.openFolder'), icon: 'folder', onClick: doOpen, disabled: remoteNow },
    { label: t('menu.copyLinks'), icon: 'copy', onClick: doCopy },
    { separator: true },
    { label: t('menu.delete'), icon: 'trash', onClick: askDelete, danger: true },
  ];

  const scrollToIndex = (i: number) => {
    const el = scroller.current;
    if (!el) return;
    const top = i * ROW_H;
    if (top < el.scrollTop) el.scrollTop = top;
    else if (top + ROW_H > el.scrollTop + el.clientHeight) el.scrollTop = top + ROW_H - el.clientHeight;
  };

  const onKey = (e: KeyboardEvent) => {
    const list = useList.getState();
    const cur = list.sel.anchor ? order.indexOf(list.sel.anchor) : -1;
    const move = (to: number) => {
      const i = Math.max(0, Math.min(order.length - 1, to));
      const k = order[i];
      if (k === undefined) return;
      e.preventDefault();
      list.click(order, k, { ctrl: false, shift: e.shiftKey });
      scrollToIndex(i);
    };
    if (e.key === 'ArrowDown') move(cur + 1);
    else if (e.key === 'ArrowUp') move(cur < 0 ? 0 : cur - 1);
    else if (e.key === 'Home') move(0);
    else if (e.key === 'End') move(order.length - 1);
    else if (e.key === 'PageDown') move(cur + Math.floor(vh / ROW_H));
    else if (e.key === 'PageUp') move(cur - Math.floor(vh / ROW_H));
    else if ((e.key === 'a' || e.key === 'A') && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      list.selectAll(order);
    } else if (e.key === 'Delete' || e.key === 'Backspace') {
      e.preventDefault();
      askDelete();
    } else if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) {
      e.preventDefault();
      const r = scroller.current?.getBoundingClientRect();
      if (hasSel && r) setMenu({ x: r.left + 80, y: r.top + 60 });
    } else if ((e.key === 'ArrowLeft' || e.key === 'ArrowRight') && list.sel.anchor?.startsWith('p:')) {
      const id = Number(list.sel.anchor.slice(2));
      const isCollapsed = list.collapsed.has(id);
      if ((e.key === 'ArrowLeft') !== isCollapsed) {
        e.preventDefault();
        list.toggleCollapsed(id);
      }
    }
  };

  const totalItems = useMemo(() => packages.reduce((a, p) => a + p.itemIds.length, 0), [packages]);
  const selCount = resolved.packageIds.length + resolved.standaloneItemIds.length;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex flex-wrap items-center gap-1.5 border-b border-line bg-surface px-3 py-2" role="toolbar" aria-label={t('nav.downloads')}>
        <button className="btn btn-primary" onClick={() => openAddLinks()}>
          <Icon name="plus" size={14} />
          {t('dl.addLinks')}
        </button>
        <span className="mx-1 h-5 w-px bg-line" />
        <button className="btn" title={t('dl.startAll.tip')} onClick={() => void run(() => invoke('start_all'))}>
          <Icon name="play" size={13} />
          {t('dl.startAll')}
        </button>
        <button className="btn" onClick={() => void run(() => invoke('pause_all'))}>
          <Icon name="pause" size={13} />
          {t('dl.stopAll')}
        </button>
        <button className="btn btn-danger" disabled={!hasSel} onClick={askDelete}>
          <Icon name="trash" size={13} />
          {t('dl.delete')}
        </button>
        <button className="btn" onClick={() => void run(() => invoke('clear_completed'))}>
          <Icon name="check" size={13} />
          {t('dl.clearCompleted')}
        </button>
        <span className="ml-auto tnum text-muted">
          {selCount > 0 ? `${t('dl.selected', { n: sel.selected.size })} · ` : ''}
          {t('dl.summary', { p: packages.length, n: totalItems })}
        </span>
      </div>

      <ApiHoldBanner />

      <div className={`${GRID} h-7 border-b border-line bg-surface text-[12px] text-muted`} role="row">
        <div className="pl-7">{t('col.name')}</div>
        <div className="text-right">{t('col.size')}</div>
        <div>{t('col.progress')}</div>
        <div className="text-right">{t('col.speed')}</div>
        <div className="text-right">{t('col.eta')}</div>
        <div>{t('col.state')}</div>
      </div>

      {loaded && rows.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 text-muted">
          <Icon name="download" size={36} />
          <div>{t('dl.empty')}</div>
          <button className="btn btn-primary" onClick={() => openAddLinks()}>
            <Icon name="plus" size={14} />
            {t('dl.addLinks')}
          </button>
        </div>
      ) : (
        <div
          ref={scroller}
          className="scroll-thin relative min-h-0 flex-1 overflow-auto bg-surface outline-none focus-visible:outline-2 focus-visible:-outline-offset-2"
          tabIndex={0}
          role="grid"
          aria-label={t('nav.downloads')}
          aria-multiselectable="true"
          onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
          onKeyDown={onKey}
          onClick={(e) => e.target === e.currentTarget && useList.getState().clear()}
        >
          <div style={{ height: rows.length * ROW_H, position: 'relative' }} onClick={(e) => e.target === e.currentTarget && useList.getState().clear()}>
            {rows.slice(start, end).map((r, n) => {
              const top = (start + n) * ROW_H;
              const selected = sel.selected.has(r.key);
              return r.kind === 'pkg' ? (
                <PackageRow key={r.key} pkg={r.pkg} rowKey={r.key} top={top} selected={selected} collapsed={collapsed.has(r.pkg.id)} h={handlers} />
              ) : (
                <ItemRow key={r.key} id={r.id} rowKey={r.key} top={top} selected={selected} h={handlers} />
              );
            })}
          </div>
        </div>
      )}

      {resolveItem && (
        <BookInfoDialog
          item={resolveItem}
          onClose={() => setResolveItem(null)}
          onDone={() => {
            setResolveItem(null);
            toast('success', t('ai.resolve.done'));
            void refreshPackages();
          }}
        />
      )}
      {renameIds && (
        <RenameDialog
          ids={renameIds}
          onClose={() => setRenameIds(null)}
          onDone={(n, close) => {
            void refreshPackages();
            if (close) {
              setRenameIds(null);
              toast('success', t('rename.done.toast', { n }));
            }
          }}
        />
      )}
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menuItems} onClose={() => setMenu(null)} />}
      {confirm && (
        <ConfirmDialog
          title={t('dl.delete.title')}
          message={t(
            confirm.itemIds.length === 0 ? 'dl.delete.messagePkgs' : confirm.packageIds.length === 0 ? 'dl.delete.messageItems' : 'dl.delete.messageBoth',
            { p: confirm.packageIds.length, i: confirm.itemIds.length },
          )}
          checkbox={t('dl.delete.files')}
          confirmLabel={t('dl.delete')}
          danger
          onConfirm={(c) => void doDelete(c)}
          onClose={() => setConfirm(null)}
        />
      )}
    </div>
  );
}
