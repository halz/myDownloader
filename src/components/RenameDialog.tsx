import { useEffect, useRef, useState } from 'react';
import { Dialog, Field, Icon, Spinner } from './common';
import { invoke, errorMessage } from '../lib/ipc';
import { useT } from '../lib/i18n';
import { STATUS_KEYS, canApplyRename, countRenamable, hasFind, shouldCloseAfterApply } from '../lib/rename';
import type { RenameOptions, RenameRow } from '../lib/types';

const TONE: Record<RenameRow['status'], string> = {
  ok: 'bg-ok-bg text-ok',
  unchanged: 'bg-surface2 text-muted',
  conflict: 'bg-warn-bg text-warn',
  invalid: 'bg-err-bg text-err',
  busy: 'bg-warn-bg text-warn',
  failed: 'bg-err-bg text-err',
};

/**
 * Batch rename by find and replace. The preview and the result both come from
 * the backend (`preview_rename` / `rename_items`): it interprets the pattern
 * and decides conflicts, so nothing is computed here.
 */
export function RenameDialog({ ids, onClose, onDone }: { ids: number[]; onClose: () => void; onDone: (renamed: number, close: boolean) => void }) {
  const t = useT();
  const [find, setFind] = useState('');
  const [replace, setReplace] = useState('');
  const [regex, setRegex] = useState(false);
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [rows, setRows] = useState<RenameRow[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [applied, setApplied] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const seq = useRef(0);

  const options: RenameOptions = { find, replace, regex, caseSensitive };

  // debounced preview from the backend; any edit makes an applied result stale
  useEffect(() => {
    const n = ++seq.current;
    setApplied(false);
    setError(null);
    if (!hasFind(options)) {
      setRows([]);
      setLoading(false);
      return;
    }
    setLoading(true);
    const timer = setTimeout(() => {
      invoke('preview_rename', { ids, options: { find, replace, regex, caseSensitive } })
        .then((r) => n === seq.current && setRows(r))
        .catch((e) => {
          if (n !== seq.current) return;
          setRows([]);
          setError(errorMessage(e));
        })
        .finally(() => n === seq.current && setLoading(false));
    }, 250);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [find, replace, regex, caseSensitive]);

  const renamable = countRenamable(rows);
  const canApply = canApplyRename({ find, rows, loading, busy, applied });

  const apply = async () => {
    if (!canApply) return;
    setBusy(true);
    setError(null);
    seq.current++; // a late preview must not overwrite the result
    try {
      const result = await invoke('rename_items', { ids, options });
      setRows(result);
      setApplied(true);
      const ok = result.filter((r) => r.status === 'ok').length;
      onDone(ok, shouldCloseAfterApply(result)); // the dialog stays open while a row was left over
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const okCount = rows.filter((r) => r.status === 'ok').length;

  return (
    <Dialog
      title={t('rename.title')}
      width={760}
      onClose={onClose}
      onSubmit={() => void apply()}
      footer={
        <>
          <span className="mr-auto min-w-0 text-[12px] text-muted" role="status" data-testid="rename-summary">
            {applied ? t('rename.applied', { ok: okCount }) : loading ? t('rename.loading') : ''}
          </span>
          <button type="button" className="btn" onClick={onClose}>
            {t('common.cancel')}
          </button>
          <button type="submit" className="btn btn-primary" disabled={!canApply}>
            {busy ? <Spinner /> : <Icon name="edit" size={14} />}
            {t('rename.apply', { n: renamable })}
          </button>
        </>
      }
    >
      <p className="m-0 mb-3 text-muted">{t('rename.intro', { n: ids.length })}</p>
      <Field label={t('rename.find')} htmlFor="rn-find">
        <input id="rn-find" data-autofocus className="input selectable w-full font-mono text-[12px]" value={find} onChange={(e) => setFind(e.target.value)} spellCheck={false} autoComplete="off" />
      </Field>
      <Field label={t('rename.replace')} htmlFor="rn-replace">
        <input id="rn-replace" className="input selectable w-full font-mono text-[12px]" value={replace} onChange={(e) => setReplace(e.target.value)} spellCheck={false} autoComplete="off" />
      </Field>
      <div className="mb-3 grid grid-cols-[128px_minmax(0,1fr)] gap-x-3">
        <span />
        <div>
          <div className="flex flex-wrap gap-x-5 gap-y-1">
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={caseSensitive} onChange={(e) => setCaseSensitive(e.target.checked)} />
              {t('rename.caseSensitive')}
            </label>
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={regex} onChange={(e) => setRegex(e.target.checked)} />
              {t('rename.regex')}
            </label>
          </div>
          {regex && <div className="mt-1 text-[12px] text-muted">{t('rename.regexHint')}</div>}
        </div>
      </div>

      {error && (
        <div role="alert" className="selectable mb-2 flex items-start gap-2 rounded-md bg-err-bg px-3 py-2 text-err">
          <Icon name="alert" className="mt-0.5" />
          <span className="min-w-0 break-words">{error}</span>
        </div>
      )}

      {rows.length === 0 ? (
        <div className="rounded-md border border-line px-3 py-4 text-center text-muted">{hasFind(options) ? (loading ? t('rename.loading') : '—') : t('rename.empty')}</div>
      ) : (
        <div className="overflow-hidden rounded-md border border-line" data-testid="rename-preview">
          <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_minmax(0,190px)] gap-x-2 border-b border-line bg-surface2 px-2 py-1 text-[12px] text-muted">
            <span>{t('rename.col.old')}</span>
            <span>{t('rename.col.new')}</span>
            <span>{t('rename.col.status')}</span>
          </div>
          <div className="scroll-thin max-h-[clamp(120px,32vh,320px)] overflow-auto" role="table">
            {rows.map((r) => (
              <div key={r.id} role="row" data-status={r.status} className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_minmax(0,190px)] items-start gap-x-2 border-b border-line/60 px-2 py-1 last:border-b-0">
                <span className="selectable [overflow-wrap:anywhere] text-muted" title={r.oldName}>
                  {r.oldName}
                </span>
                <span className={`selectable [overflow-wrap:anywhere] ${r.status === 'ok' ? 'font-medium' : 'text-muted'}`} title={r.newName}>
                  {r.status === 'unchanged' ? '—' : r.newName}
                </span>
                <span className="min-w-0">
                  <span className={`badge ${TONE[r.status]}`}>{applied && r.status === 'ok' ? t('rename.status.done') : t(STATUS_KEYS[r.status])}</span>
                  {r.error && <span className="selectable mt-0.5 block break-words text-[12px] text-muted">{r.error}</span>}
                </span>
              </div>
            ))}
          </div>
        </div>
      )}
    </Dialog>
  );
}
