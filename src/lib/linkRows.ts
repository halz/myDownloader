import type { CheckedLink, PageInfo } from './types';
import { derivePackageNameFromLinks } from './names';

/** One row of the add-links dialog. `touched` is set once the user ticked or unticked it by hand. */
export interface Row {
  link: CheckedLink;
  checked: boolean;
  touched: boolean;
}

export const rowId = (l: CheckedLink): string => l.fileId || l.url;

/**
 * Offline links are never selected; existing ones start unselected when
 * `skipExisting` is on, and duplicates of another link in the result (same
 * volume, another service's scan) when `skipDuplicates` is on. Which of a
 * duplicate group is kept is decided by the backend (`duplicateOf`); ticking
 * or unticking one row never changes another.
 */
export function defaultChecked(link: CheckedLink, skipExisting: boolean, skipDuplicates = false): boolean {
  if (link.status === 'offline') return false;
  if (skipExisting && link.existsLocally) return false;
  if (skipDuplicates && link.duplicateOf) return false;
  return true;
}

/** The name of the row `link` duplicates (its `duplicateOf` url), or null. */
export function duplicateOfName(rows: readonly Row[], link: CheckedLink): string | null {
  if (!link.duplicateOf) return null;
  const kept = rows.find((r) => r.link.url === link.duplicateOf);
  return kept ? (kept.link.name ?? kept.link.url) : link.duplicateOf;
}

/** Merges newly checked links into the rows (deduplicated by file id). */
export function mergeRows(rows: Row[], links: CheckedLink[], skipExisting: boolean, skipDuplicates = false): Row[] {
  const seen = new Set(rows.map((r) => rowId(r.link)));
  const added: Row[] = [];
  for (const link of links) {
    const id = rowId(link);
    if (seen.has(id)) continue;
    seen.add(id);
    added.push({ link, checked: defaultChecked(link, skipExisting, skipDuplicates), touched: false });
  }
  return added.length ? [...rows, ...added] : rows;
}

/** Rows that can be asked about with `find_existing` (those with a title key), with their indexes. */
export function existingQuery(rows: Row[]): { index: number; key: NonNullable<CheckedLink['titleKey']> }[] {
  const out: { index: number; key: NonNullable<CheckedLink['titleKey']> }[] = [];
  rows.forEach((r, index) => {
    if (r.link.titleKey) out.push({ index, key: r.link.titleKey });
  });
  return out;
}

/**
 * Applies a `find_existing` answer (`flags[i]` belongs to `query[i]`). Rows the
 * user already toggled by hand keep their selection; others get the default.
 */
export function applyExisting(
  rows: Row[],
  query: { index: number }[],
  flags: boolean[],
  skipExisting: boolean,
  skipDuplicates = false,
): Row[] {
  const next = rows.slice();
  query.forEach((q, i) => {
    const r = next[q.index];
    const flag = flags[i];
    if (!r || flag === undefined || r.link.existsLocally === flag) return;
    const link = { ...r.link, existsLocally: flag };
    next[q.index] = { ...r, link, checked: r.touched ? r.checked : defaultChecked(link, skipExisting, skipDuplicates) };
  });
  return next;
}

/**
 * Package name prefill: with the setting on and every selected link coming
 * from one single readable page, that page's clean title; otherwise the name
 * derived from the first file.
 */
export function suggestPackageName(
  selected: CheckedLink[],
  pages: PageInfo[],
  packageNameFromPageTitle: boolean,
): string {
  if (packageNameFromPageTitle && selected.length > 0) {
    const sources = new Set(selected.map((l) => l.sourceUrl));
    if (sources.size === 1) {
      const [only] = [...sources];
      const page = only ? pages.find((p) => p.url === only) : undefined;
      if (page && !page.error && page.cleanTitle.trim()) return page.cleanTitle.trim();
    }
  }
  return derivePackageNameFromLinks(selected);
}

/** Host part of a URL for compact display; the input itself when it does not parse. */
export function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** Where text handed to the check came from. */
export type CheckSource = 'clipboard' | 'user';

/**
 * Whether `check_links` may fetch the web pages whose URLs are in the text.
 * Only a check the user ran themselves may: text from the clipboard monitor
 * must never make the app request URLs the user did not choose.
 */
export function shouldReadPages(source: CheckSource): boolean {
  return source === 'user';
}

const RG_HOSTS = ['rapidgator.net', 'rg.to', 'rapidgator.asia'];

/**
 * The http(s) URLs in `text` that are not Rapidgator links (what the backend
 * would treat as link-list pages), in order and without duplicates.
 */
export function pageUrlsIn(text: string): string[] {
  const out: string[] = [];
  for (const m of text.matchAll(/https?:\/\/[^\s<>"'[\]()　-〿（）]+/gi)) {
    const u = m[0].replace(/[.,;:!?、。]+$/, '');
    let host: string;
    try {
      host = new URL(u).hostname.toLowerCase().replace(/^www\./, '');
    } catch {
      continue;
    }
    if (RG_HOSTS.includes(host) || out.includes(u)) continue;
    out.push(u);
  }
  return out;
}
