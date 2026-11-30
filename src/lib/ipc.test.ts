import { describe, expect, it } from 'vitest';
import { STALE, createTransport, isLocalEvent, routeCommand } from './ipc';
import { REMOTE_DENIED } from './types';

function fakes() {
  const calls: { cmd: string; args: unknown }[] = [];
  const pending: { resolve: (v: unknown) => void; reject: (e: unknown) => void; cmd: string }[] = [];
  const handlers = new Map<string, Set<(p: unknown) => void>>();
  const transport = createTransport({
    local: (cmd, args) => {
      calls.push({ cmd, args });
      return new Promise((resolve, reject) => pending.push({ resolve, reject, cmd }));
    },
    listenLocal: async (name, h) => {
      let s = handlers.get(name);
      if (!s) handlers.set(name, (s = new Set()));
      s.add(h);
      return () => s!.delete(h);
    },
  });
  const emit = (name: string, p: unknown) => handlers.get(name)?.forEach((h) => h(p));
  const count = (name: string) => handlers.get(name)?.size ?? 0;
  return { transport, calls, pending, emit, count };
}

describe('routeCommand', () => {
  it('runs everything locally for this device', () => {
    expect(routeCommand(null, 'list_packages')).toEqual({ kind: 'local' });
  });
  it('sends allowed commands to the host and keeps every denied one local', () => {
    expect(routeCommand('h1', 'list_packages')).toEqual({ kind: 'remote', hostId: 'h1' });
    for (const cmd of REMOTE_DENIED) expect(routeCommand('h1', cmd), cmd).toEqual({ kind: 'local' });
  });
});

describe('transport', () => {
  it('wraps a command for a remote target in remote_invoke', async () => {
    const f = fakes();
    await f.transport.setTarget('h1');
    const p = f.transport.invoke('start_items', { ids: [1] });
    expect(f.calls[0]).toEqual({ cmd: 'remote_invoke', args: { hostId: 'h1', cmd: 'start_items', args: { ids: [1] } } });
    f.pending[0]!.resolve(null);
    await p;
  });
  it('runs a denied command locally even for a remote target', async () => {
    const f = fakes();
    await f.transport.setTarget('h1');
    void f.transport.invoke('open_log_dir', {});
    expect(f.calls[0]).toEqual({ cmd: 'open_log_dir', args: {} });
  });
  it('invokeOn ignores the current target', () => {
    const f = fakes();
    void f.transport.invokeOn('h2', 'get_host_info', {});
    expect(f.calls[0]).toEqual({ cmd: 'remote_invoke', args: { hostId: 'h2', cmd: 'get_host_info', args: {} } });
  });
  it('drops a response that arrives after the target was switched', async () => {
    const f = fakes();
    await f.transport.setTarget('h1');
    const p = f.transport.invoke('list_packages', {});
    await f.transport.setTarget(null);
    f.pending[0]!.resolve([{ id: 1 }]);
    await expect(p).rejects.toBe(STALE);
  });
  it('drops a late error the same way, but keeps the result of a denied command', async () => {
    const f = fakes();
    await f.transport.setTarget('h1');
    const p = f.transport.invoke('list_packages', {});
    const q = f.transport.invoke('list_hosts', {});
    await f.transport.setTarget('h2');
    f.pending[0]!.reject('boom');
    f.pending[1]!.resolve([]);
    await expect(p).rejects.toBe(STALE);
    await expect(q).resolves.toEqual([]);
  });
  it('delivers a response when the target did not change', async () => {
    const f = fakes();
    const p = f.transport.invoke('list_packages', {});
    f.pending[0]!.resolve([]);
    await expect(p).resolves.toEqual([]);
  });
  it('subscribes to remote:event for a remote target, filtered by host and name', async () => {
    const f = fakes();
    const got: unknown[] = [];
    await f.transport.listen('downloads:progress', (p) => got.push(p));
    expect(f.count('downloads:progress')).toBe(1);
    await f.transport.setTarget('h1');
    expect(f.count('downloads:progress')).toBe(0);
    expect(f.count('remote:event')).toBe(1);
    f.emit('remote:event', { hostId: 'h1', name: 'downloads:progress', payload: 1 });
    f.emit('remote:event', { hostId: 'h2', name: 'downloads:progress', payload: 2 });
    f.emit('remote:event', { hostId: 'h1', name: 'downloads:changed', payload: 3 });
    expect(got).toEqual([1]);
    await f.transport.setTarget('h2');
    f.emit('remote:event', { hostId: 'h1', name: 'downloads:progress', payload: 4 });
    f.emit('remote:event', { hostId: 'h2', name: 'downloads:progress', payload: 5 });
    expect(got).toEqual([1, 5]);
    expect(f.count('remote:event')).toBe(1);
    await f.transport.setTarget(null);
    expect(f.count('remote:event')).toBe(0);
    expect(f.count('downloads:progress')).toBe(1);
  });
  it('keeps local-only events local while operating a host', async () => {
    const f = fakes();
    expect(isLocalEvent('remote:status')).toBe(true);
    expect(isLocalEvent('share:received')).toBe(true);
    expect(isLocalEvent('downloads:changed')).toBe(false);
    const got: unknown[] = [];
    await f.transport.setTarget('h1');
    await f.transport.listen('remote:status', (p) => got.push(p));
    f.emit('remote:status', 'x');
    expect(got).toEqual(['x']);
  });
  it('stops delivering after unsubscribe', async () => {
    const f = fakes();
    const got: unknown[] = [];
    const off = await f.transport.listen('downloads:changed', (p) => got.push(p));
    off();
    f.emit('downloads:changed', null);
    expect(got).toEqual([]);
    await f.transport.setTarget('h1');
    expect(f.count('remote:event')).toBe(0);
  });
});
