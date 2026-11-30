/**
 * The folder a package's files go to, as shown under the package fields:
 * `<destDir>/<name>` with the package-name folder on, else `destDir`. Folder
 * rules, when one matches, take precedence over this (the backend decides).
 */
export function previewPackageDir(destDir: string, name: string, subfolder: boolean): string {
  const base = destDir.trim();
  const n = name.trim();
  if (!subfolder || base === '' || n === '') return base;
  const sep = base.includes('\\') && !base.includes('/') ? '\\' : '/';
  return base.replace(/[\\/]+$/, '') + sep + n;
}
