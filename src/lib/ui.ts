import { create } from 'zustand';

export type Route = 'downloads' | 'files' | 'watches' | 'settings';
export type ToastKind = 'info' | 'success' | 'error';
export interface Toast {
  id: number;
  kind: ToastKind;
  text: string;
}

/** Text handed to the add-links dialog (from the clipboard event or a drop). */
export interface IncomingLinks {
  id: number;
  text: string;
  auto: boolean;
}

interface UiState {
  route: Route;
  setRoute: (r: Route) => void;

  login: { open: boolean; message: string | null; email: string | null };
  openLogin: (message?: string | null, email?: string | null) => void;
  closeLogin: () => void;

  /** Add/edit watch dialog. `editId` edits an existing watch; `prefill` seeds a new one. */
  watchDialog: { open: boolean; editId: number | null; prefill: { url: string; destDir: string } | null };
  openWatchDialog: (o?: { editId?: number; prefill?: { url: string; destDir: string } }) => void;
  closeWatchDialog: () => void;

  addLinks: { open: boolean; incoming: IncomingLinks[] };
  openAddLinks: (text?: string, auto?: boolean) => void;
  consumeIncoming: (ids: number[]) => void;
  closeAddLinks: () => void;

  toasts: Toast[];
  toast: (kind: ToastKind, text: string) => void;
  dismissToast: (id: number) => void;
}

let seq = 1;

export const useUi = create<UiState>((set, get) => ({
  route: 'downloads',
  setRoute: (route) => set({ route }),

  login: { open: false, message: null, email: null },
  openLogin: (message = null, email = null) => set({ login: { open: true, message, email } }),
  closeLogin: () => set({ login: { open: false, message: null, email: null } }),

  watchDialog: { open: false, editId: null, prefill: null },
  openWatchDialog: (o = {}) => set({ watchDialog: { open: true, editId: o.editId ?? null, prefill: o.prefill ?? null } }),
  closeWatchDialog: () => set({ watchDialog: { open: false, editId: null, prefill: null } }),

  addLinks: { open: false, incoming: [] },
  openAddLinks: (text, auto = false) =>
    set((s) => ({
      route: 'downloads',
      addLinks: {
        open: true,
        incoming: text ? [...s.addLinks.incoming, { id: seq++, text, auto }] : s.addLinks.incoming,
      },
    })),
  consumeIncoming: (ids) =>
    set((s) => ({ addLinks: { ...s.addLinks, incoming: s.addLinks.incoming.filter((i) => !ids.includes(i.id)) } })),
  closeAddLinks: () => set({ addLinks: { open: false, incoming: [] } }),

  toasts: [],
  toast: (kind, text) => {
    const id = seq++;
    set((s) => ({ toasts: [...s.toasts.slice(-3), { id, kind, text }] }));
    setTimeout(() => get().dismissToast(id), kind === 'error' ? 9000 : 4500);
  },
  dismissToast: (id) => set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })),
}));
