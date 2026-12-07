/**
 * The backend binds an OpenAI-compatible API key to the service host that is
 * saved in the settings when the key is stored, and refuses to send it to any
 * other host (loopback is always allowed). The UI cannot read that host, so it
 * remembers the address it last knew the key was stored for.
 */

/** Lower-case `host[:port]` of an http(s) URL, '' when it does not parse. */
export function hostOfBaseUrl(url: string): string {
  try {
    return new URL(url.trim()).host.toLowerCase();
  } catch {
    return '';
  }
}

export function isLoopbackHost(host: string): boolean {
  const h = host.replace(/:\d+$/, '').replace(/^\[|\]$/g, '');
  return h === 'localhost' || h === '127.0.0.1' || h === '::1';
}

/** Saving a key for this provider must save the settings draft first (the key binds to the saved address). */
export const savesSettingsBeforeKey = (provider: 'anthropic' | 'openai_compatible'): boolean => provider === 'openai_compatible';

/**
 * True when a stored OpenAI-compatible key belongs to another address than
 * the one now in the draft, so it has to be entered again. Loopback addresses
 * are always allowed, so they never need it.
 */
export function keyBelongsToOtherAddress(hasKey: boolean, keyBaseUrl: string, draftBaseUrl: string): boolean {
  if (!hasKey) return false;
  const draft = hostOfBaseUrl(draftBaseUrl);
  if (draft === '' || isLoopbackHost(draft)) return false;
  return draft !== hostOfBaseUrl(keyBaseUrl);
}
