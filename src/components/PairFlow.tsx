import { useEffect, useState } from 'react';
import { Icon, Spinner } from './common';
import { inspectCode, pairWithHost, type CodeInfo } from '../lib/actions';
import { formatDateTime } from '../lib/format';
import { useT } from '../lib/i18n';

/**
 * "Paste a code, check what it pairs with, confirm": the code is read with
 * `inspect_pairing_code` first and only used by `pair_with_host` after the
 * user confirmed. The code is a secret: it stays in this state only and is
 * cleared after pairing.
 */
export function usePairFlow(initialName = '') {
  const [code, setCodeRaw] = useState('');
  const [name, setName] = useState(initialName);
  const [info, setInfo] = useState<CodeInfo | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => setName((n) => n || initialName), [initialName]);

  const setCode = (c: string) => {
    setCodeRaw(c);
    setInfo(null);
    setError(null);
  };
  const inspect = async (c: string) => {
    setBusy(true);
    setError(null);
    const r = await inspectCode(c);
    setBusy(false);
    if ('error' in r) setError(r.error);
    else setInfo(r.info);
  };
  const check = () => inspect(code);
  /** A scanned code: fills the field and goes through the same inspect-and-confirm step as a pasted one. */
  const scanned = (c: string) => {
    setCodeRaw(c);
    void inspect(c);
  };
  const confirm = async () => {
    setBusy(true);
    const err = await pairWithHost(code, name);
    setBusy(false);
    if (err) {
      setError(err);
      setInfo(null);
    } else {
      setCodeRaw('');
      setInfo(null);
    }
  };
  return { code, setCode, scanned, name, setName, info, busy, error, check, confirm, cancel: () => setInfo(null) };
}

export type PairFlow = ReturnType<typeof usePairFlow>;

/** The confirmation line and buttons; replaces the "check" button once the code was read. */
export function PairActions({ f, nameOk, testPrefix, full = false }: { f: PairFlow; nameOk: boolean; testPrefix: string; full?: boolean }) {
  const t = useT();
  if (f.info) {
    return (
      <div className="rounded-md border border-accent/40 bg-accent-bg p-3" data-testid={`${testPrefix}-confirm`}>
        <div className="font-medium">
          {t('remote.pair.confirmLine', {
            name: f.info.hostName,
            role: f.info.role === 'full' ? t('remote.role.full') : t('remote.role.addOnly'),
            date: formatDateTime(f.info.expiresAt),
          })}
        </div>
        <div className="mt-2 flex justify-end gap-2">
          <button type="button" className="btn" onClick={f.cancel}>
            {t('remote.pair.back')}
          </button>
          <button type="button" className="btn btn-primary" disabled={f.busy || !nameOk} onClick={() => void f.confirm()} data-testid={`${testPrefix}-pair`}>
            {f.busy ? <Spinner /> : <Icon name="check" size={14} />}
            {t('remote.pair.submit')}
          </button>
        </div>
      </div>
    );
  }
  return (
    <div className={`flex ${full ? '' : 'justify-end'}`}>
      <button type="button" className={`btn btn-primary ${full ? 'w-full' : ''}`} disabled={f.busy || !f.code.trim() || !nameOk} onClick={() => void f.check()} data-testid={`${testPrefix}-check`}>
        {f.busy ? <Spinner /> : <Icon name="plus" size={14} />}
        {t('remote.pair.check')}
      </button>
    </div>
  );
}
