import type { AppInfo, RemoteHost, RemoteStatus } from './types';
import { REMOTE_ADD_ONLY } from './types';

// ---------------------------------------------------------------- ports

export type PortError = 'range' | 'same';

/** A port is an integer in 1024..65535. */
export function validPort(n: number): boolean {
  return Number.isInteger(n) && n >= 1024 && n <= 65535;
}

/** Validates the two ports of the remote settings the way `set_remote_config` does. */
export function validatePorts(listenPort: number, extensionPort: number): { listen: PortError | null; extension: PortError | null } {
  const listen = validPort(listenPort) ? null : 'range';
  const extension = validPort(extensionPort) ? null : 'range';
  if (!listen && !extension && listenPort === extensionPort) return { listen: 'same', extension: 'same' };
  return { listen, extension };
}

/** Parses a port field; empty or non-numeric input gives NaN (invalid). */
export function parsePort(v: string): number {
  return /^\d{1,5}$/.test(v.trim()) ? Number(v.trim()) : NaN;
}

export const DEVICE_NAME_MAX = 40;
export const deviceNameValid = (s: string): boolean => s.trim().length > 0 && s.trim().length <= DEVICE_NAME_MAX;

// ------------------------------------------------------------ countdown

export interface Countdown {
  /** Whole seconds left, never negative. */
  remaining: number;
  expired: boolean;
  /** m:ss */
  label: string;
}

/** Countdown to a unix-seconds expiry. `nowMs` is injectable for tests. */
export function countdown(expiresAt: number, nowMs: number = Date.now()): Countdown {
  const remaining = Math.max(0, Math.ceil(expiresAt - nowMs / 1000));
  const m = Math.floor(remaining / 60);
  const s = remaining % 60;
  return { remaining, expired: remaining <= 0, label: `${m}:${String(s).padStart(2, '0')}` };
}

// ---------------------------------------------------------------- codes

/** A cheap shape check for a pasted pairing code; the backend does the real validation. */
export function looksLikePairingCode(code: string): boolean {
  const c = code.trim();
  return c.startsWith('mydl1:') && c.length > 'mydl1:'.length + 8 && /^mydl1:[A-Za-z0-9_-]+$/.test(c);
}

/** Pasted text may carry spaces or line breaks from a message app. */
export const cleanPairingCode = (code: string): string => code.replace(/\s+/g, '');

// ---------------------------------------------------------------- hosts

export type HostView = 'online' | 'offline';
export const hostView = (h: Pick<RemoteHost, 'online'>): HostView => (h.online ? 'online' : 'offline');

export function isAddOnly(h: Pick<RemoteHost, 'role'> | null | undefined): boolean {
  return h?.role === 'addOnly';
}

/** What a controller may do on a host, by role. */
export function roleAllows(role: RemoteHost['role'], cmd: string): boolean {
  return role === 'full' || (REMOTE_ADD_ONLY as readonly string[]).includes(cmd);
}

/** The hosts a switcher lists: this PC is only a target when the build can download. */
export function switcherTargets(info: Pick<AppInfo, 'canDownload'> | null, hosts: RemoteHost[]): { local: boolean; hosts: RemoteHost[] } {
  return { local: info?.canDownload !== false, hosts };
}

/** First target at start-up: this PC on desktop; on Android the last used host, else the first one. */
export function initialTarget(canDownload: boolean, hosts: RemoteHost[], lastHostId: string | null): string | null {
  if (canDownload) return null;
  if (lastHostId && hosts.some((h) => h.id === lastHostId)) return lastHostId;
  return hosts[0]?.id ?? null;
}

/** After the host list changed, a target that is gone falls back. */
export function validTarget(target: string | null, canDownload: boolean, hosts: RemoteHost[], lastHostId: string | null): string | null {
  if (target === null) return canDownload ? null : initialTarget(false, hosts, lastHostId);
  return hosts.some((h) => h.id === target) ? target : initialTarget(canDownload, hosts, lastHostId);
}

// --------------------------------------------------------------- status

export type StatusKind = RemoteStatus['state'];

/** Starting a pairing needs a listening PC. Returns why not, or null. */
export function pairingBlockedReason(enabled: boolean, status: RemoteStatus | null): 'off' | 'no_tailnet' | 'error' | 'unknown' | null {
  if (!enabled) return 'off';
  if (!status) return 'unknown';
  if (status.state === 'listening') return null;
  if (status.state === 'off') return 'off';
  return status.state;
}

export const addressWithPort = (addr: string, port: number): string => (addr.includes(':') ? `[${addr}]:${port}` : `${addr}:${port}`);
