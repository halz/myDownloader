import { useEffect, useId, useRef, useState, type ReactNode, type FormEvent, type KeyboardEvent } from 'react';
import { useT } from '../lib/i18n';
import { pickFolder } from '../lib/platform';
import { useUi } from '../lib/ui';
import { useRemote } from '../lib/remote';
import { errorMessage } from '../lib/ipc';
import type { AiState, ItemState } from '../lib/types';

// ------------------------------------------------------------------ icons

const PATHS = {
  download: 'M12 4v11m0 0-4.5-4.5M12 15l4.5-4.5M5 19h14',
  folder: 'M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z',
  cloud: 'M7 18a4 4 0 0 1-.6-7.96A5.5 5.5 0 0 1 17 8.5a4.75 4.75 0 0 1 0 9.5z',
  settings:
    'M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zm7.4-3a7.4 7.4 0 0 0-.1-1.3l2-1.5-2-3.4-2.3.9a7.6 7.6 0 0 0-2.2-1.3L14.4 3h-4l-.4 2.4a7.6 7.6 0 0 0-2.2 1.3l-2.3-.9-2 3.4 2 1.5a7.400 7.400 0 0 0 0 2.6l-2 1.5 2 3.4 2.300-.9a7.600 7.600 0 0 0 2.200 1.300l.4 2.400h4l.4-2.400a7.600 7.600 0 0 0 2.200-1.300l2.300.9 2-3.400-2-1.500c.1-.4.100-.9.100-1.300z',
  plus: 'M12 5v14M5 12h14',
  play: 'M8 5.5v13l10-6.5z',
  pause: 'M8 5v14M16 5v14',
  trash: 'M4 7h16M9 7V4h6v3m-8 0 1 13h8l1-13M10 11v6m4-6v6',
  retry: 'M4 12a8 8 0 1 1 2.5 5.8M4 19v-5h5',
  chevron: 'M9 6l6 6-6 6',
  check: 'M5 12.5l4.500 4.500L19 7.500',
  x: 'M6 6l12 12M18 6 6 18',
  copy: 'M9 9h10v10H9zM5 15V5h10',
  external: 'M14 5h5v5m0-5-8 8M18 14v5H5V6h5',
  sortAsc: 'M12 19V6m0 0-5 5m5-5 5 5',
  sortDesc: 'M12 5v13m0 0-5-5m5 5 5-5',
  archive: 'M4 5h16v4H4zM6 9v10h12V9M10 13h4',
  file: 'M7 3h7l5 5v13H7zM14 3v5h5',
  alert: 'M12 4 3 20h18zM12 10v4m0 3v.01',
  gauge: 'M4 17a8 8 0 1 1 16 0M12 17l4-5',
  user: 'M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM5 20c0-3.500 3-6 7-6s7 2.500 7 6',
  home: 'M4 11l8-7 8 7v9h-5v-6H9v6H4z',
  refresh: 'M20 12a8 8 0 1 1-2.500-5.800M20 4v5h-5',
  up: 'M5 15l7-7 7 7',
  dots: 'M6 12h.01M12 12h.01M18 12h.01',
  eye: 'M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12zM12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z',
  edit: 'M4 20h4L19 9l-4-4L4 16zM13 7l4 4',
  spark: 'M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z',
  down: 'M5 9l7 7 7-7',
} as const;
export type IconName = keyof typeof PATHS;

export function Icon({ name, size = 16, className = '' }: { name: IconName; size?: number; className?: string }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={`shrink-0 ${className}`}
    >
      <path d={PATHS[name]} />
    </svg>
  );
}

export function Spinner({ size = 14 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" className="spin shrink-0" aria-hidden="true">
      <circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" strokeOpacity="0.25" strokeWidth="3" />
      <path d="M21 12a9 9 0 0 0-9-9" fill="none" stroke="currentColor" strokeWidth="3" strokeLinecap="round" />
    </svg>
  );
}

// ------------------------------------------------------------------ state

const STATE_STYLE: Record<ItemState, string> = {
  queued: 'bg-surface2 text-muted',
  resolving: 'bg-accent-bg text-accent',
  downloading: 'bg-accent-bg text-accent',
  verifying: 'bg-accent-bg text-accent',
  paused: 'bg-warn-bg text-warn',
  completed: 'bg-ok-bg text-ok',
  failed: 'bg-err-bg text-err',
};
const STATE_GLYPH: Record<ItemState, IconName | null> = {
  queued: null,
  resolving: 'refresh',
  downloading: 'download',
  verifying: 'check',
  paused: 'pause',
  completed: 'check',
  failed: 'alert',
};

export function StateBadge({ state, label }: { state: ItemState; label: string }) {
  const g = STATE_GLYPH[state];
  return (
    <span className={`badge ${STATE_STYLE[state]}`}>
      {g && <Icon name={g} size={11} />}
      {label}
    </span>
  );
}

const AI_STYLE: Record<Exclude<AiState, 'none'>, string> = {
  pending: 'bg-surface2 text-muted',
  processing: 'bg-accent-bg text-accent',
  done: 'bg-ok-bg text-ok',
  failed: 'bg-err-bg text-err',
};
const AI_GLYPH: Record<Exclude<AiState, 'none'>, IconName> = { pending: 'spark', processing: 'refresh', done: 'check', failed: 'alert' };

/** Small secondary badge for the AI rename step; the error text is in the tooltip and the accessible name. */
export function AiBadge({ state, label, error }: { state: Exclude<AiState, 'none'>; label: string; error?: string | null }) {
  const tip = error ? `${label}: ${error}` : label;
  return (
    <span className={`badge ${AI_STYLE[state]}`} title={tip} aria-label={tip} data-ai-state={state}>
      <Icon name={AI_GLYPH[state]} size={11} />
      {label}
    </span>
  );
}

export function ProgressBar({
  value,
  tone = 'accent',
  label,
}: {
  /** 0..100 */
  value: number;
  tone?: 'accent' | 'ok' | 'err' | 'warn' | 'muted';
  label?: string;
}) {
  const color = { accent: 'bg-accent', ok: 'bg-ok', err: 'bg-err', warn: 'bg-warn', muted: 'bg-muted' }[tone];
  return (
    <div className="flex items-center gap-2 min-w-0">
      <div
        className="h-1.5 flex-1 min-w-0 overflow-hidden rounded-full bg-track"
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={value}
        aria-label={label}
      >
        <div className={`h-full rounded-full ${color}`} style={{ width: `${value}%` }} />
      </div>
      <span className="tnum w-9 shrink-0 text-right text-[12px] text-muted">{value}%</span>
    </div>
  );
}

// ----------------------------------------------------------------- dialog

const FOCUSABLE =
  'a[href],button:not(:disabled),input:not(:disabled):not([type=hidden]),select:not(:disabled),textarea:not(:disabled),[tabindex]:not([tabindex="-1"])';

export function Dialog({
  title,
  onClose,
  onSubmit,
  children,
  footer,
  width = 520,
  describedBy,
}: {
  title: string;
  onClose: () => void;
  /** When set the content is wrapped in a form: Enter submits. */
  onSubmit?: () => void;
  children: ReactNode;
  footer?: ReactNode;
  width?: number;
  describedBy?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  useEffect(() => {
    const prev = document.activeElement as HTMLElement | null;
    const root = ref.current;
    const target = root?.querySelector<HTMLElement>('[data-autofocus]') ?? root?.querySelector<HTMLElement>(FOCUSABLE);
    target?.focus();
    return () => {
      if (prev && document.contains(prev)) prev.focus();
    };
  }, []);

  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === 'Escape') {
      e.stopPropagation();
      e.preventDefault();
      onClose();
      return;
    }
    if (e.key === 'Tab') {
      const nodes = [...(ref.current?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? [])].filter((n) => n.offsetParent !== null);
      if (nodes.length === 0) return;
      const first = nodes[0]!;
      const last = nodes[nodes.length - 1]!;
      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    }
  };

  const submit = (e: FormEvent) => {
    e.preventDefault();
    onSubmit?.();
  };

  const Wrapper = onSubmit ? 'form' : 'div';
  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/45 p-4" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={describedBy}
        onKeyDown={onKey}
        className="flex max-h-full w-full flex-col overflow-hidden rounded-lg border border-line bg-surface"
        style={{ maxWidth: width, boxShadow: 'var(--shadow)' }}
      >
        <Wrapper onSubmit={onSubmit ? submit : undefined} className="flex min-h-0 flex-1 flex-col">
          <div className="flex items-center justify-between border-b border-line px-4 py-2.5">
            <h2 id={titleId} className="m-0 text-[14px] font-semibold">
              {title}
            </h2>
            <button type="button" className="btn btn-ghost btn-sm !px-1.5" onClick={onClose} aria-label="Close">
              <Icon name="x" size={14} />
            </button>
          </div>
          <div className="scroll-thin min-h-0 flex-1 overflow-auto px-4 py-3">{children}</div>
          {footer && <div className="flex items-center justify-end gap-2 border-t border-line bg-surface2 px-4 py-2.5">{footer}</div>}
        </Wrapper>
      </div>
    </div>
  );
}

export function ConfirmDialog({
  title,
  message,
  confirmLabel,
  danger,
  checkbox,
  onConfirm,
  onClose,
}: {
  title: string;
  message: string;
  confirmLabel: string;
  danger?: boolean;
  checkbox?: string;
  onConfirm: (checked: boolean) => void;
  onClose: () => void;
}) {
  const t = useT();
  const [checked, setChecked] = useState(false);
  const descId = useId();
  return (
    <Dialog
      title={title}
      width={420}
      onClose={onClose}
      onSubmit={() => onConfirm(checked)}
      describedBy={descId}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            {t('common.cancel')}
          </button>
          <button type="submit" data-autofocus className={`btn ${danger ? 'btn-danger-solid' : 'btn-primary'}`}>
            {confirmLabel}
          </button>
        </>
      }
    >
      <p id={descId} className="m-0 mb-3">
        {message}
      </p>
      {checkbox && (
        <label className="flex items-center gap-2">
          <input type="checkbox" checked={checked} onChange={(e) => setChecked(e.target.checked)} />
          {checkbox}
        </label>
      )}
    </Dialog>
  );
}

// ------------------------------------------------------------------ toasts

export function ToastHost() {
  const toasts = useUi((s) => s.toasts);
  const dismiss = useUi((s) => s.dismissToast);
  const tone = { info: 'border-line', success: 'border-ok', error: 'border-err' } as const;
  const icon = { info: 'alert', success: 'check', error: 'alert' } as const;
  const color = { info: 'text-muted', success: 'text-ok', error: 'text-err' } as const;
  return (
    <div className="pointer-events-none fixed bottom-3 right-3 z-50 flex w-[360px] max-w-[calc(100vw-24px)] flex-col gap-2" role="status" aria-live="polite">
      {toasts.map((x) => (
        <div key={x.id} className={`pointer-events-auto flex items-start gap-2 rounded-md border bg-surface px-3 py-2 ${tone[x.kind]}`} style={{ boxShadow: 'var(--shadow)' }}>
          <Icon name={icon[x.kind]} className={`mt-0.5 ${color[x.kind]}`} />
          <div className="selectable min-w-0 flex-1 break-words">{x.text}</div>
          <button className="btn btn-ghost btn-sm !px-1" onClick={() => dismiss(x.id)} aria-label="Close">
            <Icon name="x" size={12} />
          </button>
        </div>
      ))}
    </div>
  );
}

// -------------------------------------------------------------- dir field

/** Text field + native folder picker + dropdown of recent directories. */
export function DirField({
  value,
  onChange,
  recent,
  id,
}: {
  value: string;
  onChange: (v: string) => void;
  recent: string[];
  id?: string;
}) {
  const t = useT();
  const toast = useUi((s) => s.toast);
  const target = useRemote((s) => s.target);
  const hostInfo = useRemote((s) => (s.target ? s.hostInfo[s.target] : undefined));
  const remote = target !== null;
  // another PC: its recent folders (and free text); the folder dialog belongs to this PC's screen only
  if (remote && hostInfo) recent = [...recent, ...[hostInfo.defaultDestDir, ...hostInfo.recentDestDirs].filter((d) => !recent.includes(d))];
  const [menu, setMenu] = useState(false);
  const wrap = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menu) return;
    const close = (e: MouseEvent) => !wrap.current?.contains(e.target as Node) && setMenu(false);
    window.addEventListener('mousedown', close);
    return () => window.removeEventListener('mousedown', close);
  }, [menu]);

  const browse = async () => {
    try {
      const r = await pickFolder(value);
      if (r) onChange(r);
    } catch (e) {
      toast('error', errorMessage(e));
    }
  };

  return (
    <div ref={wrap} className="relative flex min-w-0 gap-1.5">
      <input
        id={id}
        className="input selectable min-w-0 flex-1"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        spellCheck={false}
        placeholder={t('dest.placeholder')}
        autoComplete="off"
      />
      <button
        type="button"
        className="btn !px-2"
        onClick={() => setMenu((m) => !m)}
        disabled={recent.length === 0}
        aria-haspopup="listbox"
        aria-expanded={menu}
        aria-label={t('dest.recent')}
        title={t('dest.recent')}
      >
        <Icon name="chevron" size={13} className="rotate-90" />
      </button>
      <button type="button" className="btn" onClick={browse} disabled={remote} title={remote ? t('remote.denied.browse') : undefined} data-testid="dir-browse">
        <Icon name="folder" size={14} />
        {t('dest.browse')}
      </button>
      {menu && (
        <ul
          role="listbox"
          aria-label={t('dest.recent')}
          className="scroll-thin absolute left-0 right-0 top-full z-10 mt-1 max-h-48 overflow-auto rounded-md border border-line bg-surface py-1"
          style={{ boxShadow: 'var(--shadow)' }}
        >
          {recent.map((d) => (
            <li key={d} role="option" aria-selected={d === value}>
              <button
                type="button"
                className="selectable block w-full truncate px-3 py-1 text-left hover:bg-hover"
                onClick={() => {
                  onChange(d);
                  setMenu(false);
                }}
              >
                {d}
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function Field({ label, htmlFor, children, hint }: { label: string; htmlFor?: string; children: ReactNode; hint?: string }) {
  return (
    <div className="mb-3 grid grid-cols-[128px_minmax(0,1fr)] items-start gap-x-3 gap-y-1">
      <label htmlFor={htmlFor} className="pt-1.5 text-muted">
        {label}
      </label>
      <div className="min-w-0">
        {children}
        {hint && <div className="mt-1 text-[12px] text-muted">{hint}</div>}
      </div>
    </div>
  );
}
