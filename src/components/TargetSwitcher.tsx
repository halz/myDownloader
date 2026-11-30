import { useEffect, useRef, useState } from 'react';
import { Icon } from './common';
import { dismissPendingError, switchTarget } from '../lib/actions';
import { useT } from '../lib/i18n';
import { useRemote } from '../lib/remote';
import { useUi } from '../lib/ui';
import type { RemoteHost } from '../lib/types';

function Dot({ online }: { online: boolean }) {
  const t = useT();
  return (
    <span
      role="img"
      aria-label={online ? t('remote.online') : t('remote.offline')}
      className={`inline-block h-2.5 w-2.5 shrink-0 rounded-full ${online ? 'bg-ok' : 'border-2 border-muted bg-transparent'}`}
    />
  );
}

export function HostBadges({ host }: { host: RemoteHost }) {
  const t = useT();
  return (
    <>
      {host.role === 'addOnly' && <span className="badge bg-surface2 text-muted">{t('remote.role.addOnlyShort')}</span>}
      {!host.online && <span className="badge bg-warn-bg text-warn">{t('remote.offline')}</span>}
      {host.pendingLinks > 0 && (
        <span className="badge bg-accent-bg text-accent" title={t('remote.pendingTip', { n: host.pendingLinks })}>
          {t('remote.pending', { n: host.pendingLinks })}
        </span>
      )}
    </>
  );
}

/** Why kept links could not be delivered (or were dropped), with a button to dismiss it. */
export function PendingError({ host, compact = false }: { host: RemoteHost; compact?: boolean }) {
  const t = useT();
  if (!host.pendingError) return null;
  return (
    <div role="alert" data-testid="pending-error" className={`flex items-start gap-2 rounded-md bg-warn-bg text-warn ${compact ? 'mx-2 mb-1 px-2 py-1 text-[12px]' : 'px-3 py-2'}`}>
      <Icon name="alert" size={compact ? 12 : 14} className="mt-0.5" />
      <span className="selectable min-w-0 flex-1 break-words">{host.pendingError}</span>
      <button type="button" className="btn btn-sm shrink-0" onClick={() => void dismissPendingError(host.id)}>
        {t('remote.dismiss')}
      </button>
    </div>
  );
}

/** "操作する PC": the PC every screen shows and operates. */
export function TargetSwitcher({ mobile = false }: { mobile?: boolean }) {
  const t = useT();
  const info = useRemote((s) => s.info);
  const hosts = useRemote((s) => s.hosts) ?? [];
  const target = useRemote((s) => s.target);
  const setRoute = useUi((s) => s.setRoute);
  const [open, setOpen] = useState(false);
  const wrap = useRef<HTMLDivElement>(null);
  const canLocal = info?.canDownload !== false;
  const current = target === null ? null : hosts.find((h) => h.id === target);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent | KeyboardEvent) => {
      if (e instanceof KeyboardEvent) return e.key === 'Escape' && setOpen(false);
      if (!wrap.current?.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener('mousedown', close);
    window.addEventListener('keydown', close);
    return () => {
      window.removeEventListener('mousedown', close);
      window.removeEventListener('keydown', close);
    };
  }, [open]);

  const choose = (id: string | null) => {
    setOpen(false);
    void switchTarget(id);
  };
  const itemCls = (active: boolean) =>
    `flex w-full items-center gap-2 px-3 text-left hover:bg-hover ${mobile ? 'min-h-[52px]' : 'py-1.5'} ${active ? 'bg-accent-bg font-semibold' : ''}`;

  return (
    <div ref={wrap} className={`relative ${mobile ? 'w-full' : 'min-w-0'}`}>
      <button
        type="button"
        data-testid="target-switcher"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t('remote.switcher')}
        onClick={() => setOpen((o) => !o)}
        className={`flex min-w-0 items-center gap-2 rounded-md border px-2.5 ${mobile ? 'min-h-[52px] w-full text-[16px]' : 'h-7'} ${
          target !== null ? 'border-accent bg-accent text-accent-fg font-semibold' : 'border-line bg-surface hover:bg-hover'
        }`}
      >
        <Icon name={target === null ? 'home' : 'cloud'} size={mobile ? 18 : 14} />
        <span className={`shrink-0 text-[11px] opacity-80 ${mobile ? '' : 'max-[1100px]:hidden'}`}>{t('remote.switcherLabel')}</span>
        <span className="min-w-0 truncate" data-testid="target-name">
          {target === null ? (canLocal ? t('remote.thisPc') : t('remote.noTarget')) : (current?.name ?? '…')}
        </span>
        {current && !current.online && <span className="badge bg-warn-bg text-warn">{t('remote.offline')}</span>}
        <Icon name="down" size={12} className="ml-auto" />
      </button>
      {open && (
        <div
          role="menu"
          aria-label={t('remote.switcher')}
          className={`absolute left-0 z-30 mt-1 overflow-hidden rounded-md border border-line bg-surface py-1 ${mobile ? 'right-0' : 'w-[340px] max-w-[90vw]'}`}
          style={{ boxShadow: 'var(--shadow)' }}
        >
          {canLocal && (
            <button role="menuitemradio" aria-checked={target === null} className={itemCls(target === null)} onClick={() => choose(null)}>
              <Icon name="home" size={14} />
              <span className="min-w-0 flex-1 truncate">{t('remote.thisPc')}</span>
              <Dot online />
            </button>
          )}
          {hosts.map((h) => (
            <div key={h.id}>
              <button role="menuitemradio" aria-checked={target === h.id} className={itemCls(target === h.id)} onClick={() => choose(h.id)} data-testid={`host-${h.id}`}>
                <Icon name="cloud" size={14} />
                {h.pendingError && <Icon name="alert" size={13} className="text-warn" />}
                <span className="min-w-0 flex-1 truncate">{h.name}</span>
                <HostBadges host={h} />
                <Dot online={h.online} />
              </button>
              <PendingError host={h} compact />
            </div>
          ))}
          {hosts.length === 0 && !canLocal && <div className="px-3 py-2 text-muted">{t('remote.noHosts')}</div>}
          <div className="my-1 border-t border-line" />
          <button
            role="menuitem"
            className={itemCls(false)}
            onClick={() => {
              setOpen(false);
              if (target !== null && canLocal) void switchTarget(null).then(() => setRoute('settings'));
              else setRoute('settings');
            }}
          >
            <Icon name="plus" size={14} />
            <span>{t('remote.addPcMenu')}</span>
          </button>
        </div>
      )}
    </div>
  );
}
