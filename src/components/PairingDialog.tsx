import { useEffect, useRef, useState } from 'react';
import QRCode from 'qrcode';
import { Dialog, Icon, Spinner } from './common';
import { invoke, listen, errorMessage } from '../lib/ipc';
import { copyText } from '../lib/platform';
import { useT } from '../lib/i18n';
import { countdown } from '../lib/remoteLogic';
import { useUi } from '../lib/ui';
import type { DeviceRole, PairingOffer } from '../lib/types';

/**
 * Host side: shows a one-time pairing offer as a QR code and as text.
 * The offer is a secret: it lives only in this component's state, is never
 * logged, stored or put into an error text, and is dropped when the dialog
 * closes (the unmount cleanup also cancels it at the backend).
 */
export function PairingDialog({ role, knownIds, onClose }: { role: DeviceRole; knownIds: string[]; onClose: () => void }) {
  const t = useT();
  const toast = useUi((s) => s.toast);
  const [offer, setOffer] = useState<PairingOffer | null>(null);
  const [svg, setSvg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now());
  const [copied, setCopied] = useState(false);
  /** The offer is still open at the backend (false after a successful pairing). */
  const open = useRef(false);
  const known = useRef(new Set(knownIds));
  const closed = useRef(false);

  const create = async () => {
    setError(null);
    setOffer(null);
    setSvg(null);
    try {
      const o = await invoke('start_pairing', { role });
      if (closed.current) return;
      open.current = true;
      setOffer(o);
      setNow(Date.now());
      setSvg(await QRCode.toString(o.code, { type: 'svg', margin: 1, errorCorrectionLevel: 'M' }));
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  useEffect(() => {
    closed.current = false;
    void create();
    return () => {
      closed.current = true;
      if (open.current) void invoke('cancel_pairing').catch(() => {});
      open.current = false;
      setOffer(null);
      setSvg(null);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);

  // the new device appearing in the list ends the offer
  useEffect(() => {
    let off: (() => void) | undefined;
    let gone = false;
    void listen('remote:devices', () => {
      void invoke('list_devices')
        .then((list) => {
          const fresh = list.find((d) => !known.current.has(d.id));
          if (!fresh || closed.current) return;
          open.current = false; // one success ends the offer
          toast('success', t('remote.pair.deviceAdded', { name: fresh.name }));
          onClose();
        })
        .catch(() => {});
    }).then((f) => (gone ? f() : (off = f)));
    return () => {
      gone = true;
      off?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const cd = offer ? countdown(offer.expiresAt, now) : null;
  const expired = cd?.expired ?? false;

  // an expired offer is useless: drop the secret from state, keep only the expiry for the display
  useEffect(() => {
    if (!expired) return;
    open.current = false;
    setOffer((o) => (o && o.code ? { ...o, code: '' } : o));
    setSvg(null);
  }, [expired]);

  const cancel = () => {
    onClose();
  };

  return (
    <Dialog
      title={t('remote.pair.title')}
      width={520}
      onClose={cancel}
      footer={
        <>
          {expired || error ? (
            <button type="button" className="btn btn-primary" onClick={() => void create()} data-testid="pair-renew">
              <Icon name="refresh" size={14} />
              {t('remote.pair.renew')}
            </button>
          ) : null}
          <button type="button" className="btn" onClick={cancel} data-testid="pair-cancel">
            {t('remote.pair.cancel')}
          </button>
        </>
      }
    >
      <p className="m-0 mb-3 text-muted">{role === 'addOnly' ? t('remote.pair.hintAddOnly') : t('remote.pair.hintFull')}</p>
      {error && (
        <div role="alert" className="selectable mb-3 rounded-md bg-err-bg px-3 py-2 text-err">
          {error}
        </div>
      )}
      {!offer && !error && (
        <div className="flex items-center gap-2 py-8 text-muted" role="status">
          <Spinner /> {t('common.loading')}
        </div>
      )}
      {offer && (
        <div data-testid="pair-offer">
          <div className="flex flex-col items-center gap-3">
            <div
              className={`rounded-md bg-white p-2 text-black ${expired ? 'opacity-25' : ''}`}
              style={{ width: 232, height: 232 }}
              aria-label={t('remote.pair.qrLabel')}
              role="img"
              data-testid="pair-qr"
              dangerouslySetInnerHTML={svg ? { __html: svg.replace('<svg ', '<svg width="216" height="216" ') } : undefined}
            />
            <div className={`flex items-center gap-2 text-[15px] tnum ${expired ? 'text-err' : ''}`} role="timer" aria-live="off" data-testid="pair-countdown">
              <Icon name="refresh" size={14} />
              {expired ? t('remote.pair.expired') : t('remote.pair.expiresIn', { time: cd!.label })}
            </div>
          </div>
          <label className="mb-1 mt-3 block text-muted" htmlFor="pair-code">
            {t('remote.pair.codeText')}
          </label>
          <div className="flex gap-1.5">
            <textarea id="pair-code" readOnly rows={3} className="input selectable min-w-0 flex-1 break-all font-mono text-[11px]" value={offer.code} aria-label={t('remote.pair.codeText')} data-testid="pair-code" />
            <button
              type="button"
              className="btn self-start"
              disabled={expired || !offer.code}
              onClick={() =>
                void copyText(offer.code).then(() => {
                  setCopied(true);
                  setTimeout(() => setCopied(false), 2000);
                })
              }
            >
              <Icon name={copied ? 'check' : 'copy'} size={14} />
              {copied ? t('remote.copied') : t('remote.copy')}
            </button>
          </div>
          <p className="mb-0 mt-2 text-[12px] text-muted">{t('remote.pair.secretNote')}</p>
          <div className="mt-2 flex items-center gap-2 text-muted" role="status">
            <Spinner /> {t('remote.pair.waiting')}
          </div>
        </div>
      )}
    </Dialog>
  );
}
