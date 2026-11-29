import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { listen as tauriListen } from '@tauri-apps/api/event';
import type { Commands, Events } from './types';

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

export async function invoke<K extends keyof Commands>(
  cmd: K,
  ...args: Commands[K]['args'] extends Record<string, never> ? [] : [Commands[K]['args']]
): Promise<Commands[K]['result']> {
  const payload = (args[0] ?? {}) as Commands[K]['args'];
  if (inTauri()) {
    try {
      return await tauriInvoke<Commands[K]['result']>(cmd, payload as Record<string, unknown>);
    } catch (e) {
      throw errorMessage(e);
    }
  }
  const m = await loadMock();
  try {
    return await m.mockInvoke(cmd, payload);
  } catch (e) {
    throw errorMessage(e);
  }
}

export async function listen<K extends keyof Events>(
  name: K,
  handler: (payload: Events[K]) => void,
): Promise<() => void> {
  if (inTauri()) {
    return tauriListen<Events[K]>(name, (e) => handler(e.payload));
  }
  const m = await loadMock();
  return m.mockListen(name, handler);
}
