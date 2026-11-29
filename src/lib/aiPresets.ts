export interface BaseUrlPreset {
  id: 'openai' | 'ollama' | 'lmstudio' | 'custom';
  url: string;
}
export const BASE_URL_PRESETS: BaseUrlPreset[] = [
  { id: 'openai', url: 'https://api.openai.com/v1' },
  { id: 'ollama', url: 'http://localhost:11434/v1' },
  { id: 'lmstudio', url: 'http://localhost:1234/v1' },
  { id: 'custom', url: '' },
];
export const CLAUDE_MODEL_SUGGESTIONS = ['claude-opus-5-5', 'claude-sonnet-5-5', 'claude-haiku-5-5'];

/** Which preset a base URL corresponds to (trailing slashes ignored); 'custom' when none. */
export function presetFor(url: string): BaseUrlPreset['id'] {
  const u = url.trim().replace(/\/+$/, '');
  return BASE_URL_PRESETS.find((p) => p.id !== 'custom' && p.url === u)?.id ?? 'custom';
}
