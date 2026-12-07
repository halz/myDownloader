import { useState } from 'react';
import { ConfirmDialog, Icon, ProgressBar, StateBadge, ToastHost, type IconName } from './common';
import { AddLinksDialog } from './AddLinksDialog';
import { AddOnlyView, FirstRun, OfflinePanel, RemoteBanner } from './RemoteViews';
import { RemoteSettings } from './RemoteSettings';
import { TargetSwitcher } from './TargetSwitcher';
import { Group, Row } from './SettingsParts';
import { WatchesScreen } from '../screens/WatchesScreen';
import { WatchDialog } from './WatchDialog';
import { refreshPackages, run, setUiLanguage } from '../lib/actions';
import { formatBytes, formatSpeed } from '../lib/format';
import { useT } from '../lib/i18n';
import { invoke } from '../lib/ipc';
import { pausableIds, retryableIds, startableIds } from '../lib/itemActions';
import { useTargetHost, useRemote } from '../lib/remote';
import { useApp } from '../lib/store';
import { useUi, type Route } from '../lib/ui';

const TABS: { route: Route; icon: IconName; key: 'nav.downloads' | 'nav.watches' | 'nav.settings' }[] = [
  { route: 'downloads', icon: 'download', key: 'nav.downloads' },
  { route: 'watches', icon: 'eye', key: 'nav.watches' },
  { route: 'settings', icon: 'settings', key: 'nav.settings' },
];

function PackageCard({ id }: { id: number }) {
  const t = useT();
  const pkg = useApp((s) => s.packages.find((p) => p.id === id));
  const agg = useApp((s) => s.aggs[id]);
  const itemsById = useApp((s) => s.itemsById);
  const [confirm, setConfirm] = useState(false);
  if (!pkg || !agg) return null;
  const items = pkg.itemIds.map((i) => itemsById[i]!).filter(Boolean);
  const pct = agg.size > 0 ? Math.min(100, Math.floor((agg.downloaded / agg.size) * 100)) : 0;
  const canStart = startableIds(items).length > 0;
  const canPause = pausableIds(items).length > 0;
  const canRetry = retryableIds(items).length > 0;
  const tone = agg.status === 'failed' ? 'err' : agg.status === 'completed' ? 'ok' : agg.status === 'paused' ? 'warn' : 'accent';
  const btn = 'btn !h-11 min-w-[44px] flex-1';
  return (
    <li className="rounded-xl border border-line bg-surface p-3" data-testid="m-package">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <div className="break-words text-[15px] font-semibold leading-snug">{pkg.name}</div>
          <div className="mt-0.5 text-[12px] text-muted tnum">
            {t('remote.m.files', { n: agg.total })} · {formatBytes(agg.size)}
            {agg.speed > 0 ? ` · ${formatSpeed(agg.speed)}` : ''}
          </div>
        </div>
        <StateBadge state={agg.status} label={t(`state.${agg.status}`)} />
      </div>
      <div className="mt-2">
        <ProgressBar value={agg.status === 'completed' ? 100 : pct} tone={tone} label={pkg.name} />
      </div>
      <div className="mt-2 flex gap-2">
        {canPause && (
          <button className={btn} onClick={() => void run(() => invoke('pause_items', { ids: pausableIds(items) }))} aria-label={t('menu.pause')}>
            <Icon name="pause" size={18} />
            {t('menu.pause')}
          </button>
        )}
        {canStart && (
          <button className={btn} onClick={() => void run(() => invoke('start_items', { ids: startableIds(items) }))} aria-label={t('menu.start')}>
            <Icon name="play" size={18} />
            {t('menu.start')}
          </button>
        )}
        {canRetry && (
          <button className={btn} onClick={() => void run(() => invoke('retry_items', { ids: retryableIds(items) }))}>
            <Icon name="retry" size={18} />
            {t('menu.retry')}
          </button>
        )}
        <button className={`${btn} btn-danger flex-none`} onClick={() => setConfirm(true)} aria-label={t('dl.delete')}>
          <Icon name="trash" size={18} />
        </button>
      </div>
      {confirm && (
        <ConfirmDialog
          title={t('dl.delete.title')}
          message={t('dl.delete.messagePkgs', { p: 1 })}
          confirmLabel={t('dl.delete')}
          danger
          onClose={() => setConfirm(false)}
          onConfirm={() => {
            setConfirm(false);
            void run(() => invoke('remove_packages', { ids: [id], deleteFiles: false })).then(() => refreshPackages());
          }}
        />
      )}
    </li>
  );
}

function MobileDownloads() {
  const t = useT();
  const packages = useApp((s) => s.packages);
  const loaded = useApp((s) => s.loaded);
  const totalSpeed = useApp((s) => s.totalSpeed);
  const openAddLinks = useUi((s) => s.openAddLinks);
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex items-center gap-2 border-b border-line bg-surface px-3 py-2" role="toolbar" aria-label={t('nav.downloads')}>
        <button className="btn !h-11 flex-1" onClick={() => void run(() => invoke('start_all'))}>
          <Icon name="play" size={18} />
          {t('dl.startAll')}
        </button>
        <button className="btn !h-11 flex-1" onClick={() => void run(() => invoke('pause_all'))}>
          <Icon name="pause" size={18} />
          {t('dl.stopAll')}
        </button>
      </div>
      <div className="px-4 pt-2 text-[12px] text-muted tnum">{t('header.totalSpeed')}: {totalSpeed > 0 ? formatSpeed(totalSpeed) : '0 B/s'}</div>
      <div className="scroll-thin min-h-0 flex-1 overflow-auto px-3 pb-24 pt-2">
        {loaded && packages.length === 0 ? (
          <div className="py-12 text-center text-muted">
            <p>{t('dl.empty')}</p>
            <button className="btn btn-primary !h-12 mt-2 px-6" onClick={() => openAddLinks()}>
              <Icon name="plus" size={18} />
              {t('dl.addLinks')}
            </button>
          </div>
        ) : (
          <ul className="m-0 list-none space-y-2 p-0">
            {packages.map((p) => (
              <PackageCard key={p.id} id={p.id} />
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

function MobileSettings() {
  const t = useT();
  const lang = useApp((s) => s.language);
  const info = useRemote((s) => s.info);
  return (
    <div className="scroll-thin h-full overflow-auto p-3 pb-24" data-testid="m-settings">
      <RemoteSettings />
      <Group title={t('settings.group.advanced')}>
        <Row label={t('settings.language')}>
          <div className="flex gap-6" role="radiogroup" aria-label={t('settings.language')}>
            {(['ja', 'en'] as const).map((l) => (
              <label key={l} className="flex min-h-[44px] items-center gap-2 text-[15px]">
                <input type="radio" name="m-lang" checked={lang === l} onChange={() => void setUiLanguage(l)} />
                {l === 'ja' ? '日本語' : 'English'}
              </label>
            ))}
          </div>
        </Row>
        {info && <Row label={t('remote.appVersion')}>{info.version}</Row>}
      </Group>
    </div>
  );
}

/** The Android layout: one column, large touch targets, the PC switcher first. */
export function MobileApp() {
  const t = useT();
  const route = useUi((s) => s.route);
  const setRoute = useUi((s) => s.setRoute);
  const addOpen = useUi((s) => s.addLinks.open);
  const watchOpen = useUi((s) => s.watchDialog.open);
  const openAddLinks = useUi((s) => s.openAddLinks);
  const hosts = useRemote((s) => s.hosts);
  const epoch = useRemote((s) => s.epoch);
  const host = useTargetHost();
  const noHosts = (hosts ?? []).length === 0;

  let body;
  if (noHosts && route !== 'settings') body = <FirstRun />;
  else if (route === 'settings') body = <MobileSettings />;
  else if (!host) body = <FirstRun />;
  else if (host.role === 'addOnly') body = <AddOnlyView host={host} />;
  else if (!host.online) body = <OfflinePanel host={host} />;
  else body = route === 'watches' ? <WatchesScreen /> : <MobileDownloads />;

  const canAdd = !!host && !noHosts && route !== 'settings' && host.role !== 'addOnly' && host.online;

  return (
    <div className="mobile flex h-full flex-col" data-testid="mobile-app">
      <header className="shrink-0 border-b border-line bg-surface p-2">
        <TargetSwitcher mobile />
      </header>
      <RemoteBanner />
      <main className="relative min-h-0 flex-1" key={epoch} aria-hidden={addOpen || watchOpen}>
        {body}
        {canAdd && (
          <button
            className="btn btn-primary absolute bottom-4 right-4 !h-14 gap-2 !rounded-full px-5 text-[15px]"
            style={{ boxShadow: 'var(--shadow)' }}
            onClick={() => openAddLinks()}
            data-testid="m-fab"
          >
            <Icon name="plus" size={20} />
            {t('dl.addLinks')}
          </button>
        )}
      </main>
      <nav className="grid shrink-0 grid-cols-3 border-t border-line bg-surface" aria-label="Main">
        {TABS.map((n) => (
          <button
            key={n.route}
            onClick={() => setRoute(n.route)}
            aria-current={route === n.route ? 'page' : undefined}
            className={`flex min-h-[56px] flex-col items-center justify-center gap-0.5 text-[12px] ${route === n.route ? 'font-semibold text-accent' : 'text-muted'}`}
          >
            <Icon name={n.icon} size={22} />
            {t(n.key)}
          </button>
        ))}
      </nav>
      {addOpen && <AddLinksDialog />}
      {watchOpen && <WatchDialog />}
      <ToastHost />
    </div>
  );
}
