import { create } from 'zustand';
import type { AppInfo, HostInfo, RemoteHost, RemoteStatus } from './types';
import { getTarget } from './ipc';

interface RemoteState {
  info: AppInfo | null;
  /** The PCs this device can operate; null until loaded. */
  hosts: RemoteHost[] | null;
  /** Mirror of the transport's target, so components re-render on a switch. */
  target: string | null;
  /** Bumped on every switch; screens are keyed by it so their local state resets. */
  epoch: number;
  /** This device's own relay-free status (listening on the tailnet), from `remote:status`. */
  status: RemoteStatus | null;
  /** `get_host_info` of the PCs seen so far (memory only). */
  hostInfo: Record<string, HostInfo>;
}

export const useRemote = create<RemoteState>(() => ({ info: null, hosts: null, target: null, epoch: 0, status: null, hostInfo: {} }));

export const isAndroid = (): boolean => useRemote.getState().info?.platform === 'android';

export function currentHost(): RemoteHost | null {
  const { hosts, target } = useRemote.getState();
  return (target !== null && hosts?.find((h) => h.id === target)) || null;
}

/** The PC being operated, or null for this PC. */
export function useTargetHost(): RemoteHost | null {
  return useRemote((s) => (s.target !== null && s.hosts?.find((h) => h.id === s.target)) || null);
}

/** True while screens operate another PC (controls that need this PC's own screen are unavailable). */
export function useIsRemote(): boolean {
  return useRemote((s) => s.target !== null);
}

export const targetNow = getTarget;

// last used host: not a secret, only an id
const LAST_KEY = 'mydl.lastHost';
export function loadLastHost(): string | null {
  try {
    return localStorage.getItem(LAST_KEY);
  } catch {
    return null;
  }
}
export function saveLastHost(id: string): void {
  try {
    localStorage.setItem(LAST_KEY, id);
  } catch {
    /* storage may be blocked */
  }
}
