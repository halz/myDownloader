import { inTauri, loadMock } from './ipc';

/**
 * Native integrations (folder picker, notifications, clipboard). Opening folders
 * goes through backend commands (`reveal_item`, `open_package_dir`), not a plugin.
 * Every call is wrapped so that browser mode never throws.
 *
 * Plugin functions used (for capability grants):
 *  - @tauri-apps/plugin-dialog:            open
 *  - @tauri-apps/plugin-notification:      isPermissionGranted, requestPermission, sendNotification
 *  - @tauri-apps/plugin-clipboard-manager: writeText
 *  - share-intent (Android, the app's own plugin): ready
 */

export async function pickFolder(defaultPath?: string): Promise<string | null> {
  if (inTauri()) {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const r = await open({ directory: true, multiple: false, defaultPath: defaultPath || undefined });
    return typeof r === 'string' ? r : null;
  }
  return (await loadMock()).mockPickFolder();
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

/**
 * Android: tells the share-menu receiver (the Kotlin plugin) that the
 * `share:received` listener exists, so text that started the app is delivered
 * now and not lost. Does nothing on the desktop and in a browser.
 */
export async function shareReady(): Promise<void> {
  if (!inTauri()) return;
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('plugin:share-intent|ready');
  } catch {
    /* no share plugin on this platform */
  }
}
