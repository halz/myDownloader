// The loopback endpoint client. `fetchImpl` is injectable for tests.
// The token only ever goes in the Authorization header of a request to 127.0.0.1.
import { EndpointError, baseUrl, mapFailure, normalizeTargets } from './core.js';

const TIMEOUT_MS = 10_000;
const LINKS_TIMEOUT_MS = 40_000; // the app may be waiting for another PC

async function call(fetchImpl, where, port, path, { method = 'GET', token, body, timeout = TIMEOUT_MS }) {
  const headers = {};
  if (token) headers.Authorization = `Bearer ${token}`;
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  let res;
  try {
    res = await fetchImpl(baseUrl(port) + path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: 'omit',
      cache: 'no-store',
      redirect: 'error',
      signal: AbortSignal.timeout(timeout),
    });
  } catch {
    throw new EndpointError(mapFailure(where, 0));
  }
  let json = null;
  try {
    const text = await res.text();
    json = text ? JSON.parse(text) : null;
  } catch {
    json = null;
  }
  if (!res.ok) throw new EndpointError(mapFailure(where, res.status, json));
  return json;
}

/** POST /v1/pair -> { id, token } */
export async function pair(fetchImpl, port, code, name) {
  const r = await call(fetchImpl, 'pair', port, '/v1/pair', { method: 'POST', body: { code, name } });
  if (!r || typeof r.token !== 'string' || !r.token || typeof r.id !== 'string') {
    throw new EndpointError({ code: 'server', detail: 'pair' });
  }
  return { id: r.id, token: r.token };
}

/** POST /v1/targets (body `{}`) -> targets. A POST because Chrome sends no Origin on an extension's GET. */
export async function getTargets(fetchImpl, port, token) {
  const r = await call(fetchImpl, 'api', port, '/v1/targets', { method: 'POST', token, body: {} });
  return normalizeTargets(r);
}

/** POST /v1/links -> AddLinksResult */
export async function sendLinks(fetchImpl, port, token, { target, text, sourceUrl }) {
  return call(fetchImpl, 'api', port, '/v1/links', {
    method: 'POST',
    token,
    body: { target, text, sourceUrl: sourceUrl ?? null },
    timeout: LINKS_TIMEOUT_MS,
  });
}
