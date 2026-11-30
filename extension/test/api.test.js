import { describe, expect, it } from 'vitest';
import { getTargets, pair, sendLinks } from '../src/lib/api.js';

/** A fetch that records the call and answers with `status`/`body`, or fails like a refused connection. */
function fakeFetch(status, body, calls = []) {
  const f = async (url, init) => {
    calls.push({ url, init });
    if (status === 0) throw new TypeError('Failed to fetch');
    return { ok: status >= 200 && status < 300, status, text: async () => (body === undefined ? '' : JSON.stringify(body)) };
  };
  f.calls = calls;
  return f;
}

describe('endpoint client', () => {
  it('pairs with a JSON body and no token', async () => {
    const f = fakeFetch(200, { id: 'abc', token: 'tok' });
    expect(await pair(f, 47821, 'ABCD2345', 'Chrome')).toEqual({ id: 'abc', token: 'tok' });
    const { url, init } = f.calls[0];
    expect(url).toBe('http://127.0.0.1:47821/v1/pair');
    expect(init.method).toBe('POST');
    expect(init.headers).toEqual({ 'Content-Type': 'application/json' });
    expect(JSON.parse(init.body)).toEqual({ code: 'ABCD2345', name: 'Chrome' });
    expect(init.credentials).toBe('omit');
    expect(init.redirect).toBe('error');
  });
  it('sends the token only as a bearer header, never in the URL', async () => {
    const f = fakeFetch(200, [{ id: 'local', name: 'PC', online: true }]);
    expect(await getTargets(f, 47821, 'SECRET')).toEqual([{ id: 'local', name: 'PC', online: true }]);
    expect(f.calls[0].url).toBe('http://127.0.0.1:47821/v1/targets');
    expect(f.calls[0].init.method).toBe('POST');
    expect(f.calls[0].init.headers.Authorization).toBe('Bearer SECRET');
    expect(f.calls[0].init.headers['Content-Type']).toBe('application/json');
    expect(f.calls[0].url).not.toContain('SECRET');
    expect(f.calls[0].init.body).toBe('{}');
  });
  it('posts links as the endpoint documents', async () => {
    const f = fakeFetch(200, { queued: 1, skipped: 0, deferred: false });
    const r = await sendLinks(f, 47821, 'T', { target: 'local', text: 'https://x/y', sourceUrl: undefined });
    expect(r.queued).toBe(1);
    expect(JSON.parse(f.calls[0].init.body)).toEqual({ target: 'local', text: 'https://x/y', sourceUrl: null });
    expect(f.calls[0].init.headers['Content-Type']).toBe('application/json');
  });
  it('maps a refused connection to unreachable', async () => {
    await expect(getTargets(fakeFetch(0), 47821, 'T')).rejects.toMatchObject({ code: 'unreachable' });
  });
  it('maps 403 by where it happened', async () => {
    await expect(pair(fakeFetch(403), 47821, 'ABCD2345', 'x')).rejects.toMatchObject({ code: 'badCode' });
    await expect(getTargets(fakeFetch(403), 47821, 'T')).rejects.toMatchObject({ code: 'unauthorized' });
  });
  it('carries the app\'s own reason for 400 and maps 404', async () => {
    await expect(sendLinks(fakeFetch(400, { error: 'nope' }), 47821, 'T', { target: 'local', text: 'x' })).rejects.toMatchObject({ code: 'rejected', detail: 'nope' });
    await expect(sendLinks(fakeFetch(404, { error: 'Unknown target' }), 47821, 'T', { target: 'gone', text: 'x' })).rejects.toMatchObject({ code: 'unknownTarget' });
  });
  it('treats a pairing answer without a token as a server problem', async () => {
    await expect(pair(fakeFetch(200, {}), 47821, 'ABCD2345', 'x')).rejects.toMatchObject({ code: 'server' });
  });
  it('refuses a bad port before any request', async () => {
    const f = fakeFetch(200, []);
    await expect(getTargets(f, 'evil.example', 'T')).rejects.toThrow();
    expect(f.calls).toHaveLength(0);
  });
});
