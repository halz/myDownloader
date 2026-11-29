import { inTauri, loadMock } from './ipc';
import { joinPath } from './names';

/**
 * Native integrations (folder picker, opener, notifications, clipboard).
 * Every call is wrapped so that browser mode never throws.
 *
 * Plugin functions used (for capability grants):
 *  - @tauri-apps/plugin-dialog:            open
 *  - @tauri-apps/plugin-opener:            openPath, revealItemInDir
 *  - @tauri-apps/plugin-notification:      isPermissionGranted, requestPermission, sendNotification
 *  - @tauri-apps/plugin-clipboard-manager: writeText
 */

export async function pickFolder(defaultPath?: string): Promise<string | null> {
  if (inTauri()) {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const r = await open({ directory: true, multiple: false, defaultPath: defaultPath || undefined });
    return typeof r === 'string' ? r : null;
  }
  return (await loadMock()).mockPickFolder();
}

export async function openPath(path: string): Promise<void> {
  if (inTauri()) {
    const { openPath } = await import('@tauri-apps/plugin-opener');
    await openPath(path);
    return;
  }
  (await loadMock()).mockOpened('open', path);
}

export async function revealPath(path: string): Promise<void> {
  if (inTauri()) {
    const { revealItemInDir } = await import('@tauri-apps/plugin-opener');
    await revealItemInDir(path);
    return;
  }
  (await loadMock()).mockOpened('reveal', path);
}

/** Full path of a file below a package destination. */
export function itemPath(destDir: string, relativeDir: string, name: string): string {
  return joinPath(destDir, relativeDir, name);
}

export async function copyText(text: string): Promise<void> {
  if (inTauri()) {
    const { writeText } = await import('@tauri-apps/plugin-clipboard-manager');
    await writeText(text);
    return;
  }
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    /* clipboard may be unavailable in a plain browser */
  }
}

export async function notify(title: string, body: string): Promise<void> {
  if (!inTauri()) return;
  try {
    const n = await import('@tauri-apps/plugin-notification');
    let granted = await n.isPermissionGranted();
    if (!granted) granted = (await n.requestPermission()) === 'granted';
    if (granted) n.sendNotification({ title, body });
  } catch {
    /* notifications are best effort */
  }
}
