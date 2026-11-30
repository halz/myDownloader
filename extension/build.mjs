// Builds extension/dist/chrome and extension/dist/firefox from one source tree.
//   node build.mjs
import { build } from 'esbuild';
import { cpSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { deflateSync } from 'node:zlib';

const here = dirname(fileURLToPath(import.meta.url));
const src = join(here, 'src');
const version = JSON.parse(readFileSync(join(here, 'package.json'), 'utf8')).version;

/** Permissions: contextMenus (the menu), storage (port, token, default target), notifications (the result).
 *  Host access: the loopback endpoint of the app, nothing else. */
function manifest(browser) {
  const m = {
    manifest_version: 3,
    name: '__MSG_extName__',
    description: '__MSG_extDescription__',
    version,
    default_locale: 'ja',
    icons: { 16: 'icons/icon16.png', 32: 'icons/icon32.png', 48: 'icons/icon48.png', 128: 'icons/icon128.png' },
    permissions: ['contextMenus', 'storage', 'notifications'],
    host_permissions: ['http://127.0.0.1/*'],
    action: { default_title: '__MSG_actionTitle__', default_popup: 'options.html' },
    options_ui: { page: 'options.html', open_in_tab: true },
    content_security_policy: { extension_pages: "script-src 'self'; object-src 'self'" },
  };
  if (browser === 'chrome') {
    m.background = { service_worker: 'background.js' };
    m.minimum_chrome_version = '110';
  } else {
    m.background = { scripts: ['background.js'] };
    m.browser_specific_settings = {
      gecko: {
        id: 'mydownloader@halz.github.io',
        strict_min_version: '140.0',
        data_collection_permissions: { required: ['none'] },
      },
    };
  }
  return m;
}

// --- icons: a blue rounded square with a white down arrow, written as PNG without any dependency
function crc32(buf) {
  let c, crc = ~0;
  for (const b of buf) {
    c = (crc ^ b) & 0xff;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    crc = (crc >>> 8) ^ c;
  }
  return ~crc >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}
function icon(size) {
  const px = Buffer.alloc(size * size * 4);
  const r = size * 0.22;
  const inside = (x, y) => {
    const cx = Math.min(Math.max(x, r), size - r), cy = Math.min(Math.max(y, r), size - r);
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r;
  };
  const arrow = (x, y) => {
    const u = x / size, v = y / size;
    const shaft = Math.abs(u - 0.5) <= 0.09 && v >= 0.2 && v <= 0.55;
    const head = v >= 0.5 && v <= 0.78 && Math.abs(u - 0.5) <= (0.78 - v) * 0.9 + 0.001;
    const base = v >= 0.82 && v <= 0.88 && u >= 0.22 && u <= 0.78;
    return shaft || head || base;
  };
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const i = (y * size + x) * 4;
      if (!inside(x + 0.5, y + 0.5)) continue;
      const a = arrow((x + 0.5), (y + 0.5));
      px.set(a ? [255, 255, 255, 255] : [37, 99, 235, 255], i);
    }
  }
  const raw = Buffer.alloc((size * 4 + 1) * size);
  for (let y = 0; y < size; y++) px.copy(raw, y * (size * 4 + 1) + 1, y * size * 4, (y + 1) * size * 4);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr.set([8, 6, 0, 0, 0], 8);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(raw)),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

rmSync(join(here, 'dist'), { recursive: true, force: true });
for (const browser of ['chrome', 'firefox']) {
  const out = join(here, 'dist', browser);
  mkdirSync(join(out, 'icons'), { recursive: true });
  await build({
    entryPoints: { background: join(src, 'background.js'), options: join(src, 'options.js') },
    outdir: out,
    bundle: true,
    format: 'iife', // classic scripts: works as a service worker and as a Firefox event page
    target: ['chrome110', 'firefox140'],
    minify: false,
    sourcemap: false,
    legalComments: 'none',
    logLevel: 'warning',
  });
  cpSync(join(src, 'ui', 'options.html'), join(out, 'options.html'));
  cpSync(join(src, 'ui', 'options.css'), join(out, 'options.css'));
  cpSync(join(src, '_locales'), join(out, '_locales'), { recursive: true });
  for (const s of [16, 32, 48, 128]) writeFileSync(join(out, 'icons', `icon${s}.png`), icon(s));
  writeFileSync(join(out, 'manifest.json'), JSON.stringify(manifest(browser), null, 2) + '\n');
  console.log(`built ${browser}: ${out}`);
}
