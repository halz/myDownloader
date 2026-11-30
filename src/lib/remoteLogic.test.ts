import { describe, expect, it } from 'vitest';
import {
  addressWithPort,
  cleanPairingCode,
  countdown,
  initialTarget,
  looksLikePairingCode,
  pairingBlockedReason,
  parsePort,
  roleAllows,
  validatePorts,
  validTarget,
} from './remoteLogic';
import type { RemoteHost } from './types';

const host = (id: string, role: RemoteHost['role'] = 'full'): RemoteHost => ({ id, name: id, role, online: true, lastSeenAt: null, pendingLinks: 0, pendingError: null });

describe('port validation', () => {
  it('accepts 1024..65535 and rejects the rest', () => {
    expect(validatePorts(47822, 47821)).toEqual({ listen: null, extension: null });
    expect(validatePorts(1023, 47821).listen).toBe('range');
    expect(validatePorts(47822, 65536).extension).toBe('range');
    expect(validatePorts(NaN, 47821).listen).toBe('range');
    expect(validatePorts(1024.5, 47821).listen).toBe('range');
    expect(validatePorts(1024, 65535)).toEqual({ listen: null, extension: null });
  });
  it('rejects equal ports', () => {
    expect(validatePorts(5000, 5000)).toEqual({ listen: 'same', extension: 'same' });
  });
  it('parses port text strictly', () => {
    expect(parsePort(' 47822 ')).toBe(47822);
    expect(Number.isNaN(parsePort(''))).toBe(true);
    expect(Number.isNaN(parsePort('12a'))).toBe(true);
    expect(Number.isNaN(parsePort('-5'))).toBe(true);
  });
});

describe('countdown', () => {
  it('counts down to the expiry and stops at zero', () => {
    const t0 = 1_000_000_000_000;
    expect(countdown(1_000_000_600, t0)).toMatchObject({ remaining: 600, expired: false, label: '10:00' });
    expect(countdown(1_000_000_600, t0 + 541_000).label).toBe('0:59');
    expect(countdown(1_000_000_600, t0 + 600_000)).toMatchObject({ remaining: 0, expired: true, label: '0:00' });
    expect(countdown(1_000_000_600, t0 + 900_000).remaining).toBe(0);
  });
  it('rounds a partial second up so the dialog does not close early', () => {
    expect(countdown(100, 99_200).remaining).toBe(1);
  });
});

describe('pairing code', () => {
  it('checks the shape only', () => {
    expect(looksLikePairingCode('mydl1:eyJ2IjoxfQabcdefgh')).toBe(true);
    expect(looksLikePairingCode('hello')).toBe(false);
    expect(looksLikePairingCode('mydl1:')).toBe(false);
    expect(looksLikePairingCode('mydl1:abc def ghijklm')).toBe(false);
  });
  it('removes whitespace from pasted text', () => {
    expect(cleanPairingCode(' mydl1:abc\n def ')).toBe('mydl1:abcdef');
  });
});

describe('targets', () => {
  const hosts = [host('a'), host('b')];
  it('starts on this PC on desktop and on the last host on Android', () => {
    expect(initialTarget(true, hosts, 'b')).toBeNull();
    expect(initialTarget(false, hosts, 'b')).toBe('b');
    expect(initialTarget(false, hosts, 'zzz')).toBe('a');
    expect(initialTarget(false, [], null)).toBeNull();
  });
  it('falls back when the target host was forgotten', () => {
    expect(validTarget('b', true, hosts, null)).toBe('b');
    expect(validTarget('gone', true, hosts, null)).toBeNull();
    expect(validTarget('gone', false, hosts, null)).toBe('a');
  });
});

describe('roles and status', () => {
  it('addOnly may only add links and read host info', () => {
    expect(roleAllows('addOnly', 'add_links_text')).toBe(true);
    expect(roleAllows('addOnly', 'list_packages')).toBe(false);
    expect(roleAllows('full', 'list_packages')).toBe(true);
  });
  it('pairing needs a listening PC', () => {
    const st = (state: 'off' | 'listening' | 'no_tailnet' | 'error') => ({ state, error: null, addresses: [], port: 1 });
    expect(pairingBlockedReason(false, st('listening'))).toBe('off');
    expect(pairingBlockedReason(true, st('listening'))).toBeNull();
    expect(pairingBlockedReason(true, st('no_tailnet'))).toBe('no_tailnet');
    expect(pairingBlockedReason(true, st('error'))).toBe('error');
    expect(pairingBlockedReason(true, null)).toBe('unknown');
  });
  it('brackets IPv6 addresses', () => {
    expect(addressWithPort('100.1.2.3', 47822)).toBe('100.1.2.3:47822');
    expect(addressWithPort('fd7a:115c:a1e0::1', 47822)).toBe('[fd7a:115c:a1e0::1]:47822');
  });
});
