import { useEffect } from 'react';
import { AddLinksDialog } from './components/AddLinksDialog';
import { Icon, ToastHost, type IconName } from './components/common';
import { LoginDialog } from './components/LoginDialog';
import { initApp, saveSettings } from './lib/actions';
import { daysUntil, formatBytes, formatDate, formatSpeed } from './lib/format';
import { useT } from './lib/i18n';
import { useApp } from './lib/store';
import { useUi, type Route } from './lib/ui';
import { DownloadsScreen } from './screens/DownloadsScreen';
import { WatchDialog } from './components/WatchDialog';
import { WatchesScreen } from './screens/WatchesScreen';
import { MyFilesScreen } from './screens/MyFilesScreen';
import { SettingsScreen } from './screens/SettingsScreen';
import { MobileApp } from './components/MobileApp';
import { TargetSwitcher } from './components/TargetSwitcher';
import { AddOnlyView, OfflinePanel, RemoteBanner } from './components/RemoteViews';
import { useRemote, useTargetHost } from './lib/remote';

const NAV: { route: Route; icon: IconName; key: 'nav.downloads' | 'nav.files' | 'nav.watches' | 'nav.settings' }[] = [
  { route: 'downloads', icon: 'download', key: 'nav.downloads' },
  { route: 'files', icon: 'cloud', key: 'nav.files' },
  { route: 'watches', icon: 'eye', key: 'nav.watches' },
  { route: 'settings', icon: 'settings', key: 'nav.settings' },
];

function Sidebar() {
  const t = useT();
  const route = useUi((s) => s.route);
  const setRoute = useUi((s) => s.setRoute);
  const host = useTargetHost();
  const nav = host?.role === 'addOnly' ? NAV.slice(0, 1) : NAV;
  return (
    <nav className="flex w-[164px] shrink-0 flex-col gap-0.5 border-r border-line bg-surface2 p-2 max-[1100px]:w-[52px]" aria-label="Main">
      <div className="mb-2 flex items-center gap-2 px-1 py-1.5 font-semibold">
        <span className="flex h-6 w-6 items-center justify-center rounded-md bg-accent text-accent-fg">
          <Icon name="download" size={14} />
        </span>
        <span className="max-[1100px]:hidden">myDownloader</span>
      </div>
      {nav.map((n) => (
        <button
          key={n.route}
          onClick={() => setRoute(n.route)}
          aria-current={route === n.route ? 'page' : undefined}
          title={t(n.key)}
          className={`flex items-center gap-2.5 rounded-md px-2.5 py-1.5 text-left max-[1100px]:justify-center max-[1100px]:px-0 ${route === n.route ? 'bg-accent-bg font-semibold text-accent' : 'hover:bg-hover'}`}
        >
          <Icon name={n.icon} size={16} />
          <span className="max-[1100px]:sr-only">{t(n.key)}</span>
        </button>
      ))}
    </nav>
  );
}

function Header() {
  const t = useT();
  const account = useApp((s) => s.account);
  const settings = useApp((s) => s.settings);
  const totalSpeed = useApp((s) => s.totalSpeed);
  const openLogin = useUi((s) => s.openLogin);
  const setRoute = useUi((s) => s.setRoute);
  const host = useTargetHost();
  const remote = host !== null;
  const hostReady = !remote || (host.online && host.role === 'full');
  const limited = settings?.speedLimitEnabled ?? false;

  return (
    <header className="flex h-11 shrink-0 items-center gap-4 border-b border-line bg-surface px-3">
      <div className="min-w-0 shrink-0 max-w-[360px]">
        <TargetSwitcher />
      </div>
      {hostReady && (
      <button
        className="flex min-w-0 shrink items-center gap-2 rounded-md px-1.5 py-1 hover:bg-hover"
        onClick={() => (account?.loggedIn || remote ? setRoute('settings') : openLogin())}
        title={remote ? t('remote.loginOnPc') : t('header.account')}
      >
        <Icon name="user" size={16} className="text-muted" />
        {account?.loggedIn ? (
          <span className="flex min-w-0 items-center gap-2">
            <span className="selectable max-w-[220px] truncate font-medium max-[1000px]:max-w-[150px]">{account.email}</span>
            {account.isPremium ? (
              <span className="badge bg-ok-bg text-ok">
                <Icon name="check" size={11} />
                {t('account.premium')}
              </span>
            ) : (
              <span className="badge bg-warn-bg text-warn">{t('account.free')}</span>
            )}
          </span>
        ) : (
          <span className="badge bg-warn-bg text-warn">
            <Icon name="alert" size={11} />
            {t('account.loggedOut')}
          </span>
        )}
      </button>
      )}
      {hostReady && account?.loggedIn && (
        <div className="flex shrink-0 items-center gap-4 whitespace-nowrap text-[12px] text-muted tnum max-[1000px]:gap-3">
          {account.premiumEndTime && (
            <span title={t('account.premiumExpiry')}>
              {t('account.until', { date: formatDate(account.premiumEndTime), days: daysUntil(account.premiumEndTime) })}
            </span>
          )}
          {account.trafficLeft != null && (
            <span title={t('account.trafficLeft')}>{t('account.trafficShort', { left: formatBytes(account.trafficLeft), total: formatBytes(account.trafficTotal) })}</span>
          )}
        </div>
      )}
      {hostReady && (
      <div className="ml-auto flex items-center gap-3">
        <span className="flex items-center gap-1.5 tnum" title={t('header.totalSpeed')}>
          <Icon name="download" size={14} className="text-muted" />
          <span className="min-w-[78px] text-right font-medium">{totalSpeed > 0 ? formatSpeed(totalSpeed) : '0 B/s'}</span>
        </span>
        <button
          className={`btn ${limited ? 'btn-primary' : ''}`}
          role="switch"
          aria-checked={limited}
          disabled={!settings || !hostReady}
          onClick={() => void saveSettings({ speedLimitEnabled: !limited })}
          title={t('header.speedLimitHint')}
        >
          <Icon name="gauge" size={14} />
          {limited ? t('header.limitOn', { v: formatBytes((settings?.speedLimitKib ?? 0) * 1024) }) : t('header.limitOff')}
        </button>
      </div>
      )}
    </header>
  );
}

export function App() {
  const route = useUi((s) => s.route);
  const loginOpen = useUi((s) => s.login.open);
  const addOpen = useUi((s) => s.addLinks.open);
  const watchOpen = useUi((s) => s.watchDialog.open);
  const lang = useApp((s) => s.language);
  const info = useRemote((s) => s.info);
  const epoch = useRemote((s) => s.epoch);
  const host = useTargetHost();

  useEffect(() => {
    document.documentElement.lang = lang;
  }, [lang]);

  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    void initApp().then((f) => (cancelled ? f() : (off = f)));
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  if (!info) return <div className="h-full" aria-busy="true" />;
  if (info.platform === 'android') return <MobileApp />;

  return (
    <div className="flex h-full min-w-[900px] min-h-[560px]">
      <Sidebar />
      <div className="flex min-w-0 flex-1 flex-col">
        <Header />
        <RemoteBanner />
        <main className="min-h-0 flex-1" key={epoch} aria-hidden={loginOpen || addOpen || watchOpen}>
          {host?.role === 'addOnly' ? (
            <AddOnlyView host={host} />
          ) : host && !host.online ? (
            <OfflinePanel host={host} />
          ) : (
            <>
              {route === 'downloads' && <DownloadsScreen />}
              {route === 'files' && <MyFilesScreen />}
              {route === 'watches' && <WatchesScreen />}
              {route === 'settings' && <SettingsScreen />}
            </>
          )}
        </main>
      </div>
      {addOpen && <AddLinksDialog />}
      {watchOpen && <WatchDialog />}
      {loginOpen && <LoginDialog />}
      <ToastHost />
    </div>
  );
}
