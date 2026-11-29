/** Selection keys: `p:<packageId>` for a package row, `i:<itemId>` for an item row. */
export const pkgKey = (id: number) => `p:${id}`;
export const itemKey = (id: number) => `i:${id}`;

export interface Selection {
  selected: ReadonlySet<string>;
  anchor: string | null;
}

export const emptySelection: Selection = { selected: new Set(), anchor: null };

export interface ClickMods {
  ctrl: boolean;
  shift: boolean;
}

/**
 * Applies a click to the selection. `order` is the visible row order, used for
 * shift ranges. Plain click selects only the row; ctrl/cmd toggles; shift
 * selects the range from the anchor (added to the selection when ctrl is held).
 */
export function applyClick(sel: Selection, order: readonly string[], key: string, mods: ClickMods): Selection {
  if (mods.shift && sel.anchor !== null) {
    const a = order.indexOf(sel.anchor);
    const b = order.indexOf(key);
    if (a >= 0 && b >= 0) {
      const [lo, hi] = a < b ? [a, b] : [b, a];
      const range = order.slice(lo, hi + 1);
      const next = new Set(mods.ctrl ? sel.selected : []);
      for (const k of range) next.add(k);
      return { selected: next, anchor: sel.anchor };
    }
  }
  if (mods.ctrl) {
    const next = new Set(sel.selected);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    return { selected: next, anchor: key };
  }
  return { selected: new Set([key]), anchor: key };
}

/** Drops keys that are no longer visible/present. Returns the same object when nothing changed. */
export function prune(sel: Selection, valid: ReadonlySet<string>): Selection {
  let changed = false;
  const next = new Set<string>();
  for (const k of sel.selected) {
    if (valid.has(k)) next.add(k);
    else changed = true;
  }
  const anchor = sel.anchor !== null && valid.has(sel.anchor) ? sel.anchor : null;
  if (!changed && anchor === sel.anchor) return sel;
  return { selected: next, anchor };
}

export interface ResolvedSelection {
  /** Packages that are selected as a whole. */
  packageIds: number[];
  /** Items selected on their own (their package is not selected). */
  standaloneItemIds: number[];
  /** Every affected item: items of selected packages plus standalone items. */
  allItemIds: number[];
}

export function resolveSelection(
  selected: ReadonlySet<string>,
  packages: readonly { id: number; itemIds: readonly number[] }[],
): ResolvedSelection {
  const packageIds: number[] = [];
  const standaloneItemIds: number[] = [];
  const allItemIds: number[] = [];
  for (const p of packages) {
    if (selected.has(pkgKey(p.id))) {
      packageIds.push(p.id);
      for (const id of p.itemIds) allItemIds.push(id);
    } else {
      for (const id of p.itemIds) {
        if (selected.has(itemKey(id))) {
          standaloneItemIds.push(id);
          allItemIds.push(id);
        }
      }
    }
  }
  return { packageIds, standaloneItemIds, allItemIds };
}
