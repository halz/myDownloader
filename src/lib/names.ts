const ARCHIVE_EXT = /\.(7z|zip|rar|tar|gz|bz2|xz|iso)$/i;
const SIMPLE_EXT = /\.(?=[A-Za-z0-9]*[A-Za-z])[A-Za-z0-9]{1,5}$/;
const NUMERIC_PART = /\.(\d{2,4}|r\d{2}|z\d{2})$/i;
const PART_SUFFIX = /[._\- ]?part\d+$/i;

/**
 * Derives a package name from a file name: drops the extension and a split
 * archive suffix (`.part01.rar`, `.7z.001`, `.r00`), keeping dots in the base.
 */
export function derivePackageName(fileName: string | null | undefined): string {
  let n = (fileName ?? '').trim();
  if (!n) return '';
  if (NUMERIC_PART.test(n) && NUMERIC_PART.exec(n)![0] !== n) {
    n = n.replace(NUMERIC_PART, '');
    n = n.replace(ARCHIVE_EXT, '');
  } else {
    n = n.replace(SIMPLE_EXT, '');
  }
  n = n.replace(PART_SUFFIX, '');
  n = n.replace(/[. _-]+$/, '').trim();
  return n || (fileName ?? '').trim();
}

/** First usable file name wins; falls back to `fallback`. */
export function derivePackageNameFromLinks(
  links: { name: string | null; fileId?: string }[],
  fallback = '',
): string {
  for (const l of links) {
    const n = derivePackageName(l.name);
    if (n) return n;
  }
  return fallback;
}

/** Joins path segments using the separator style of `base`. */
export function joinPath(base: string, ...parts: string[]): string {
  const sep = base.includes('\\') && !base.includes('/') ? '\\' : '/';
  let out = base.replace(/[\\/]+$/, '');
  for (const p of parts) {
    const clean = p.replace(/^[\\/]+|[\\/]+$/g, '');
    if (clean) out += sep + clean.replace(/[\\/]/g, sep);
  }
  return out || base;
}
