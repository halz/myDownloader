import { useEffect } from 'react';
import { Icon } from './common';
import { HostBadges, PendingError } from './TargetSwitcher';
import { SendButton, SimpleAddFields, useSimpleAdd } from './SimpleAdd';
import { PairActions, usePairFlow } from './PairFlow';
import { errorMessage, inTauri, invoke } from '../lib/ipc';
import { translate, useT, type Key } from '../lib/i18n';
import { useApp } from '../lib/store';
import { isAndroid, useTargetHost } from '../lib/remote';
import { useUi } from '../lib/ui';
import type { RemoteHost } from '../lib/types';

/** Names the PC being operated; shown under the header on every screen while another PC is the target. */
export function RemoteBanner() {
  const t = useT();
  const host = useTargetHost();
  if (!host) return null;
  return (
    <>
    <div
      data-testid="remote-banner"
      role="status"
      className="flex shrink-0 items-center gap-2 border-b border-accent/40 bg-accent-bg px-3 py-1.5 text-accent"
    >
      <Icon name="cloud" size={14} />
      <span className="font-semibold">{t('remote.operating', { name: host.name })}</span>
      <HostBadges host={host} />
      <span className="ml-auto hidden text-[12px] text-muted min-[700px]:inline">{host.role === 'addOnly' ? t('remote.bannerAddOnly') : t('remote.bannerHint')}</span>
    </div>
    {host.pendingError && (
      <div className="shrink-0 border-b border-line bg-surface px-3 py-1.5">
        <PendingError host={host} />
      </div>
    )}
    </>
  );
}

/** The PC the screen shows is not reachable: nothing to list, but links can still be left for it. */
export function OfflinePanel({ host }: { host: RemoteHost }) {
  const t = useT();
  const s = useSimpleAdd(host.id);
  return (
    <div className="scroll-thin h-full overflow-auto p-4">
      <div className="mx-auto max-w-[620px]" data-testid="offline-panel">
        <div className="mb-4 flex items-start gap-3 rounded-lg border border-warn/40 bg-warn-bg p-4 text-warn">
          <Icon name="alert" size={18} className="mt-0.5" />
          <div>
            <div className="text-[15px] font-semibold">{t('remote.offlineTitle', { name: host.name })}</div>
            <div className="mt-1 text-fg">{t('remote.offlineBody')}</div>
            {host.pendingLinks > 0 && <div className="mt-1 font-medium">{t('remote.pendingHere', { n: host.pendingLinks })}</div>}
          </div>
        </div>
        <div className="rounded-lg border border-line bg-surface p-4">
          <h3 className="m-0 mb-3 text-[14px] font-semibold">{t('remote.addLinksTitle')}</h3>
          <SimpleAddFields s={s} autoFocus={false} />
          <div className="mt-3 flex justify-end">
            <SendButton s={s} onDone={() => s.setText('')} />
          </div>
        </div>
      </div>
    </div>
  );
}

/** The only screen for a PC where this device may only add links. */
export function AddOnlyView({ host }: { host: RemoteHost }) {
  const t = useT();
  const s = useSimpleAdd(host.online ? host.id : host.id);
  return (
    <div className="scroll-thin h-full overflow-auto p-4">
      <div className="mx-auto max-w-[620px]" data-testid="addonly-view">
        <div className="mb-4 rounded-lg border border-line bg-surface2 p-4">
          <div className="flex items-center gap-2 text-[15px] font-semibold">
            <Icon name="plus" size={16} />
            {t('remote.addOnlyTitle', { name: host.name })}
          </div>
          <div className="mt-1 text-muted">{t('remote.addOnlyBody')}</div>
          {host.pendingLinks > 0 && <div className="mt-1 font-medium text-accent">{t('remote.pendingHere', { n: host.pendingLinks })}</div>}
        </div>
        <div className="rounded-lg border border-line bg-surface p-4">
          <SimpleAddFields s={s} autoFocus={false} />
          <div className="mt-3 flex justify-end">
            <SendButton s={s} onDone={() => s.setText('')} />
          </div>
        </div>
      </div>
    </div>
  );
}

/** A screen that cannot work on another PC (it needs this PC's own file manager or login). */
export function RemoteUnavailable({ title, body }: { title: string; body: string }) {
  return (
    <div className="flex h-full items-center justify-center p-6" data-testid="remote-unavailable">
      <div className="max-w-[460px] rounded-lg border border-line bg-surface p-5 text-center">
        <Icon name="alert" size={22} className="mx-auto text-muted" />
        <div className="mt-2 text-[15px] font-semibold">{title}</div>
        <div className="mt-1 text-muted">{body}</div>
      </div>
    </div>
  );
}

/** Android, no PC paired yet: pair by scanning a QR code (later) or by pasting the code. */
export function FirstRun() {
  const t = useT();
  const f = usePairFlow();
  const { code, setCode, name, setName, error } = f;
  useEffect(() => {
    invoke('get_remote_config')
      .then((c) => setName((n) => n || c.deviceName))
      .catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return (
    <div className="scroll-thin h-full overflow-auto p-4" data-testid="first-run">
      <div className="mx-auto max-w-[520px]">
        <h1 className="m-0 text-[22px] font-semibold">{t('remote.first.title')}</h1>
        <p className="mt-2 text-muted">{t('remote.first.body')}</p>
        <ScanCodeButton onCode={f.scanned} />
        <label htmlFor="fr-code" className="mt-4 block font-medium">
          {t('remote.pair.codeLabel')}
        </label>
        <textarea
          id="fr-code"
          className="input selectable mt-1 w-full font-mono text-[12px]"
          rows={4}
          value={code}
          onChange={(e) => setCode(e.target.value)}
          placeholder="mydl1:…"
          autoComplete="off"
          spellCheck={false}
        />
        <label htmlFor="fr-name" className="mt-3 block font-medium">
          {t('remote.pair.nameLabel')}
        </label>
        <input id="fr-name" className="input mt-1 w-full" value={name} onChange={(e) => setName(e.target.value)} placeholder={t('remote.pair.namePlaceholder')} autoComplete="off" />
        {error && (
          <div role="alert" className="selectable mt-3 rounded-md bg-err-bg px-3 py-2 text-err">
            {error}
          </div>
        )}
        <div className="mt-4">
          <PairActions f={f} nameOk={!!name.trim()} testPrefix="first" full />
        </div>
        <div className="mt-4 rounded-md bg-surface2 p-3 text-[12px] text-muted">{t('remote.first.tailscale')}</div>
      </div>
    </div>
  );
}

/**
 * Reads a QR code with the camera (Android, official barcode-scanner plugin).
 * The camera permission is asked here, when the user taps the button, never
 * at start-up. Resolves to the text of the code, or `null` when the user
 * cancelled or nothing could be read (a permission that was refused is
 * reported to the user).
 */
export async function scanPairingCode(): Promise<string | null> {
  if (!inTauri() || !isAndroid()) return null;
  const tr = (k: Key) => translate(useApp.getState().language, k);
  try {
    const { checkPermissions, requestPermissions, scan, Format } = await import('@tauri-apps/plugin-barcode-scanner');
    let state = await checkPermissions();
    if (state !== 'granted') state = await requestPermissions();
    if (state !== 'granted') {
      useUi.getState().toast('error', tr('remote.scan.denied'));
      return null;
    }
    const r = await scan({ windowed: false, formats: [Format.QRCode] });
    return r.content ?? null;
  } catch (e) {
    // Closing the scanner rejects too; only a real failure is shown.
    const msg = errorMessage(e);
    if (!/cancel/i.test(msg)) useUi.getState().toast('error', tr('remote.scan.failed'));
    return null;
  }
}

export function ScanCodeButton({ onCode }: { onCode: (code: string) => void }) {
  const t = useT();
  const available = inTauri() && isAndroid();
  return (
    <button
      type="button"
      className="btn mt-4 w-full"
      style={{ minHeight: 48 }}
      disabled={!available}
      title={available ? undefined : t('remote.first.scanLater')}
      onClick={() => void scanPairingCode().then((c) => c && onCode(c))}
      data-testid="scan-qr"
    >
      <Icon name="eye" size={16} />
      {t('remote.first.scan')}
    </button>
  );
}
