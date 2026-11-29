import { describe, expect, it } from 'vitest';
import { hostOfBaseUrl, isLoopbackHost, keyBelongsToOtherAddress, savesSettingsBeforeKey } from './aiKey';

describe('hostOfBaseUrl', () => {
  it('returns the lower-case host with port, ignoring path and case', () => {
    expect(hostOfBaseUrl('https://API.OpenAI.com/v1')).toBe('api.openai.com');
    expect(hostOfBaseUrl(' http://localhost:11434/v1 ')).toBe('localhost:11434');
    expect(hostOfBaseUrl('not a url')).toBe('');
  });
});

describe('isLoopbackHost', () => {
  it('recognises loopback hosts only', () => {
    for (const h of ['localhost', 'localhost:1234', '127.0.0.1:11434', '[::1]:80']) expect(isLoopbackHost(h), h).toBe(true);
    for (const h of ['api.openai.com', 'localhost.example.com', '10.0.0.5']) expect(isLoopbackHost(h), h).toBe(false);
  });
});

describe('savesSettingsBeforeKey', () => {
  it('is needed for the OpenAI-compatible provider only', () => {
    expect(savesSettingsBeforeKey('openai_compatible')).toBe(true);
    expect(savesSettingsBeforeKey('anthropic')).toBe(false);
  });
});

describe('keyBelongsToOtherAddress', () => {
  const saved = 'https://api.openai.com/v1';
  it('is false without a stored key', () => {
    expect(keyBelongsToOtherAddress(false, saved, 'https://other.example/v1')).toBe(false);
  });
  it('is false for the same host (path and case do not matter)', () => {
    expect(keyBelongsToOtherAddress(true, saved, 'https://API.openai.com/v2')).toBe(false);
  });
  it('is true for another host or port', () => {
    expect(keyBelongsToOtherAddress(true, saved, 'https://llm.example.test/v1')).toBe(true);
    expect(keyBelongsToOtherAddress(true, 'https://a.test:1/v1', 'https://a.test:2/v1')).toBe(true);
  });
  it('is false for loopback and for an unparsable draft (the backend always allows loopback)', () => {
    expect(keyBelongsToOtherAddress(true, saved, 'http://localhost:11434/v1')).toBe(false);
    expect(keyBelongsToOtherAddress(true, saved, 'https://')).toBe(false);
  });
});
