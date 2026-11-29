import type { ReactNode } from 'react';

export function Group({ title, children, id }: { title: string; children: ReactNode; id?: string }) {
  return (
    <section id={id} className="mb-4 rounded-lg border border-line bg-surface">
      <h3 className="m-0 border-b border-line px-4 py-2 text-[13px] font-semibold">{title}</h3>
      <div className="px-4 py-2">{children}</div>
    </section>
  );
}

export function Row({ label, hint, children, htmlFor }: { label: string; hint?: string; children: ReactNode; htmlFor?: string }) {
  return (
    <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,340px)] items-center gap-x-6 gap-y-0.5 border-b border-line/60 py-2 last:border-b-0 max-[1000px]:grid-cols-1">
      <div className="min-w-0">
        <label htmlFor={htmlFor} className="block">
          {label}
        </label>
        {hint && <div className="text-[12px] text-muted">{hint}</div>}
      </div>
      <div className="min-w-0">{children}</div>
    </div>
  );
}

/** Full-width variant: label and hint on top, the control below. */
export function WideRow({ label, hint, children, htmlFor }: { label: string; hint?: ReactNode; children: ReactNode; htmlFor?: string }) {
  return (
    <div className="border-b border-line/60 py-2 last:border-b-0">
      <label htmlFor={htmlFor} className="block">
        {label}
      </label>
      {hint && <div className="mb-1 text-[12px] text-muted">{hint}</div>}
      <div className="mt-1 min-w-0">{children}</div>
    </div>
  );
}

export function FieldError({ children }: { children: ReactNode }) {
  return (
    <div role="alert" className="mt-0.5 flex items-center gap-1 text-[12px] text-err">
      <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className="shrink-0">
        <path d="M12 4 3 20h18zM12 10v4m0 3v.01" />
      </svg>
      {children}
    </div>
  );
}
