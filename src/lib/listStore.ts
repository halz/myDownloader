import { create } from 'zustand';
import { applyClick, emptySelection, prune, type ClickMods, type Selection } from './selection';

interface ListState {
  sel: Selection;
  /** Packages whose items are hidden. */
  collapsed: ReadonlySet<number>;
  click: (order: readonly string[], key: string, mods: ClickMods) => void;
  selectOnly: (key: string) => void;
  selectAll: (order: readonly string[]) => void;
  clear: () => void;
  prune: (valid: ReadonlySet<string>) => void;
  toggleCollapsed: (id: number) => void;
}

export const useList = create<ListState>((set) => ({
  sel: emptySelection,
  collapsed: new Set(),
  click: (order, key, mods) => set((s) => ({ sel: applyClick(s.sel, order, key, mods) })),
  selectOnly: (key) => set({ sel: { selected: new Set([key]), anchor: key } }),
  selectAll: (order) => set((s) => ({ sel: { selected: new Set(order), anchor: s.sel.anchor ?? order[0] ?? null } })),
  clear: () => set({ sel: emptySelection }),
  prune: (valid) =>
    set((s) => {
      const next = prune(s.sel, valid);
      return next === s.sel ? s : { sel: next };
    }),
  toggleCollapsed: (id) =>
    set((s) => {
      const next = new Set(s.collapsed);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return { collapsed: next };
    }),
}));
