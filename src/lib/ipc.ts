import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { listen as tauriListen } from '@tauri-apps/api/event';
import { REMOTE_DENIED, type Commands, type Events } from './types';

/** True when running inside the Tauri webview. */
export function inTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

type MockModule = typeof import('../mock/backend');
let mockModule: Promise<MockModule> | null = null;
/** The mock backend is only ever loaded outside Tauri (dynamic import, separate chunk). */
export function loadMock(): Promise<MockModule> {
  return (mockModule ??= import('../mock/backend'));
}

/** Backend errors are strings meant to be shown as is; normalise anything else. */
export function errorMessage(e: unknown): string {
  if (typeof e === 'string') return e;
  if (e instanceof Error) return e.message;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

// ------------------------------------------------------------ target routing

/** The PC a screen operates: `null` is this device, otherwise a remote host id. */
export type Target = string | null;

const DENIED = new Set<string>(REMOTE_DENIED);
/** True for commands that always run on this device, never through `remote_invoke`. */
export const isRemoteDenied = (cmd: string): boolean => DENIED.has(cmd);

export type CommandRoute = { kind: 'local' } | { kind: 'remote'; hostId: string };

/** Where a command runs for a target: denied commands stay local whatever the target. */
export function routeCommand(target: Target, cmd: string): CommandRoute {
  return target === null || isRemoteDenied(cmd) ? { kind: 'local' } : { kind: 'remote', hostId: target };
}

/** Events about this device itself (remote setup, the share menu, this PC's clipboard) are never taken from a host. */
export function isLocalEvent(name: string): boolean {
  return name.startsWith('remote:') || name === 'share:received' || name === 'clipboard:links';
}

/**
 * Marks a response that arrived after the target was switched. Callers
 * treat it as "ignore": it is never shown to the user.
 */
export const STALE = 'stale-target';
export const isStale = (e: unknown): boolean => e === STALE;

export interface TransportDeps {
  /** Runs a command on this device (Tauri or the mock). */
  local(cmd: string, args: unknown): Promise<unknown>;
  /** Subscribes to an event of this device. */
  listenLocal(name: string, handler: (payload: unknown) => void): Promise<() => void>;
}

interface Sub {
  name: string;
  handler: (payload: unknown) => void;
  off: (() => void) | null;
  gen: number;
  dead: boolean;
}

/** The routing layer, separate from Tauri so it can be tested with fakes. */
export function createTransport(deps: TransportDeps) {
  let target: Target = null;
  let epoch = 0;
  const subs = new Set<Sub>();

  async function callOn(tgt: Target, cmd: string, args: unknown): Promise<unknown> {
    const route = routeCommand(tgt, cmd);
    try {
      return route.kind === 'local' ? await deps.local(cmd, args) : await deps.local('remote_invoke', { hostId: route.hostId, cmd, args });
    } catch (e) {
      throw errorMessage(e);
    }
  }

  /** Runs on an explicit target (the add dialog's "send to" PC), independent of the current one. */
  function invokeOn(tgt: Target, cmd: string, args: unknown = {}): Promise<unknown> {
    return callOn(tgt, cmd, args);
  }

  /**
   * Runs on the current target. When the target changes while the call is
   * pending, its outcome is dropped (rejects with STALE) so it can never land
   * in the new target's screens. Denied commands are about this device, not
   * the target, and are never dropped.
   */
  async function invoke(cmd: string, args: unknown = {}): Promise<unknown> {
    const ep = epoch;
    const tgt = target;
    const dropIfStale = !isRemoteDenied(cmd);
    let result: unknown;
    try {
      result = await callOn(tgt, cmd, args);
    } catch (e) {
      if (dropIfStale && ep !== epoch) throw STALE;
      throw e;
    }
    if (dropIfStale && ep !== epoch) throw STALE;
    return result;
  }

  async function bind(sub: Sub): Promise<void> {
    const gen = ++sub.gen;
    sub.off?.();
    sub.off = null;
    const hostId = target;
    let off: () => void;
    if (hostId === null || isLocalEvent(sub.name)) {
      off = await deps.listenLocal(sub.name, sub.handler);
    } else {
      off = await deps.listenLocal('remote:event', (p) => {
        const ev = p as { hostId: string; name: string; payload: unknown };
        // re-check at delivery: an event in flight when the target switched must not be delivered
        if (ev.hostId === hostId && ev.hostId === target && ev.name === sub.name) sub.handler(ev.payload);
      });
    }
    if (sub.dead || sub.gen !== gen) off();
    else sub.off = off;
  }

  async function listen(name: string, handler: (payload: unknown) => void): Promise<() => void> {
    const sub: Sub = { name, handler, off: null, gen: 0, dead: false };
    subs.add(sub);
    await bind(sub);
    return () => {
      sub.dead = true;
      subs.delete(sub);
      sub.off?.();
      sub.off = null;
    };
  }

  /** Switches the target, drops pending responses and re-subscribes every listener. Returns the new epoch. */
  async function setTarget(next: Target): Promise<number> {
    if (next === target) return epoch;
    target = next;
    const mine = ++epoch;
    await Promise.all([...subs].map(bind));
    return mine;
  }

  return { invoke, invokeOn, listen, setTarget, getTarget: () => target, epoch: () => epoch };
}

const transport = createTransport({
  async local(cmd, args) {
    if (inTauri()) return tauriInvoke(cmd, args as Record<string, unknown>);
    const m = await loadMock();
    return m.mockInvoke(cmd as keyof Commands, args as never);
  },
  async listenLocal(name, handler) {
    if (inTauri()) return tauriListen(name, (e) => handler(e.payload));
    const m = await loadMock();
    return m.mockListen(name as keyof Events, handler as never);
  },
});

type Args<K extends keyof Commands> = Commands[K]['args'] extends Record<string, never> ? [] : [Commands[K]['args']];

/** Runs a command on the current target (this device or the PC being operated). */
export async function invoke<K extends keyof Commands>(cmd: K, ...args: Args<K>): Promise<Commands[K]['result']> {
  return (await transport.invoke(cmd, args[0] ?? {})) as Commands[K]['result'];
}

/** Runs a command on an explicit target, whatever the current one is. */
export async function invokeOn<K extends keyof Commands>(target: Target, cmd: K, ...args: Args<K>): Promise<Commands[K]['result']> {
  return (await transport.invokeOn(target, cmd, args[0] ?? {})) as Commands[K]['result'];
}

export async function listen<K extends keyof Events>(name: K, handler: (payload: Events[K]) => void): Promise<() => void> {
  return transport.listen(name, handler as (p: unknown) => void);
}

export const setTarget = (t: Target) => transport.setTarget(t);
export const getTarget = (): Target => transport.getTarget();
export const targetEpoch = (): number => transport.epoch();
