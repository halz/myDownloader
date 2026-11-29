export interface SampleValues {
  title: string;
  volume: string;
  author: string;
  publisher: string;
  /** The package name, for `{package}` in a rule destination. */
  package?: string;
}

/** Characters not allowed in a file or folder name on Windows, macOS or Linux. */
const ILLEGAL = /[\\/:*?"<>|\u0000-\u001f]/g;

export function sanitizeName(s: string): string {
  return s.replace(ILLEGAL, '_').replace(/\s+/g, ' ').trim().replace(/[. ]+$/, '');
}

/** '3' -> '03', '1-10' -> '01-10'; '' stays ''. */
export function pad2(volume: string): string {
  return volume.replace(/\d+/g, (d) => d.padStart(2, '0'));
}

function fill(tpl: string, values: Record<string, string>, empty: string): string {
  return tpl.replace(/\{(\w+)\}/g, (m, k: string) => (k in values ? values[k]! || empty : m));
}

/**
 * Live preview of a rename template (file name without extension). Unknown
 * placeholders are kept as written so the mistake is visible; values are
 * made safe for a file name.
 */
export function previewTemplate(tpl: string, v: SampleValues): string {
  const safe = {
    title: sanitizeName(v.title),
    volume: sanitizeName(v.volume),
    volume2: sanitizeName(pad2(v.volume)),
    author: sanitizeName(v.author),
    publisher: sanitizeName(v.publisher),
  };
  return fill(tpl, safe, '_');
}

/** Preview of a folder rule destination; placeholders without a value become '_'. */
export function previewDestDir(tpl: string, v: SampleValues): string {
  return fill(tpl, { title: sanitizeName(v.title), volume: sanitizeName(v.volume), author: sanitizeName(v.author), publisher: sanitizeName(v.publisher), package: sanitizeName(v.package ?? '') }, '_');
}
