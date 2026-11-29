import { describe, expect, it } from 'vitest';
import { applyClick, emptySelection, itemKey, pkgKey, prune, resolveSelection } from './selection';

const order = ['p:1', 'i:10', 'i:11', 'p:2', 'i:20'];
const none = { ctrl: false, shift: false };

describe('applyClick', () => {
  it('plain click selects a single row and sets the anchor', () => {
    const s = applyClick(emptySelection, order, 'i:10', none);
    expect([...s.selected]).toEqual(['i:10']);
    expect(s.anchor).toBe('i:10');
    const s2 = applyClick(s, order, 'i:11', none);
    expect([...s2.selected]).toEqual(['i:11']);
  });
  it('ctrl toggles', () => {
    let s = applyClick(emptySelection, order, 'i:10', none);
    s = applyClick(s, order, 'i:20', { ctrl: true, shift: false });
    expect([...s.selected].sort()).toEqual(['i:10', 'i:20']);
    s = applyClick(s, order, 'i:10', { ctrl: true, shift: false });
    expect([...s.selected]).toEqual(['i:20']);
    expect(s.anchor).toBe('i:10');
  });
  it('shift selects the range from the anchor, in either direction', () => {
    let s = applyClick(emptySelection, order, 'i:10', none);
    s = applyClick(s, order, 'p:2', { ctrl: false, shift: true });
    expect([...s.selected]).toEqual(['i:10', 'i:11', 'p:2']);
    expect(s.anchor).toBe('i:10');
    s = applyClick(s, order, 'p:1', { ctrl: false, shift: true });
    expect([...s.selected]).toEqual(['p:1', 'i:10']);
  });
  it('ctrl+shift adds the range to the existing selection', () => {
    let s = applyClick(emptySelection, order, 'p:1', none);
    s = applyClick(s, order, 'i:20', { ctrl: true, shift: false });
    s = applyClick(s, order, 'i:11', { ctrl: true, shift: true });
    expect([...s.selected].sort()).toEqual(['i:11', 'i:20', 'p:1', 'p:2'].sort());
  });
  it('shift without an anchor behaves like a plain click', () => {
    const s = applyClick(emptySelection, order, 'i:11', { ctrl: false, shift: true });
    expect([...s.selected]).toEqual(['i:11']);
  });
});

describe('prune', () => {
  it('drops invisible keys and keeps identity when nothing changed', () => {
    const s = applyClick(applyClick(emptySelection, order, 'i:10', none), order, 'i:20', { ctrl: true, shift: false });
    expect(prune(s, new Set(order))).toBe(s);
    const p = prune(s, new Set(['i:10']));
    expect([...p.selected]).toEqual(['i:10']);
    expect(p.anchor).toBeNull();
  });
});

describe('resolveSelection', () => {
  const pkgs = [
    { id: 1, itemIds: [10, 11] },
    { id: 2, itemIds: [20] },
  ];
  it('expands selected packages and keeps standalone items', () => {
    const r = resolveSelection(new Set([pkgKey(1), itemKey(20)]), pkgs);
    expect(r.packageIds).toEqual([1]);
    expect(r.standaloneItemIds).toEqual([20]);
    expect(r.allItemIds).toEqual([10, 11, 20]);
  });
  it('does not double count items of a selected package', () => {
    const r = resolveSelection(new Set([pkgKey(1), itemKey(10)]), pkgs);
    expect(r.standaloneItemIds).toEqual([]);
    expect(r.allItemIds).toEqual([10, 11]);
  });
});
