/**
 * In-browser mock of the Rust backend. Only loaded (dynamic import) when the
 * page is not running inside Tauri. Query parameters:
 *   ?loggedin=1   start logged in        ?lang=en     start in English
 *   ?speed=20     simulation speed       ?stress=2000 seed N extra items
 *   ?empty=1      no packages   ?apihold=1 start with the API on hold
 *   ?aikey=1      start with a Claude API key already saved
 *   ?watchtimer=N  a new volume appears on a watched page every N seconds (default 40, 0 = never)
 *   ?platform=android  the Android app: no downloads of its own, no PCs paired yet (add ?hosts=1 for three)
 *   ?hosts=0|1    no paired PCs / three paired PCs (desktop default: three)
 *   ?remote=0     remote control starts switched off      ?tailnet=0  this PC has no tailnet address
 *   ?pairttl=N    pairing offers and extension codes live N seconds (default 600)
 * Log in with any e-mail/password; an e-mail containing "2fa" needs code 123456,
 * password "wrong" is rejected. `window.__mock` exposes helpers for tests.
 */
import { REMOTE_ADD_ONLY, REMOTE_DENIED } from '../lib/types';
import { isAbsolutePath, unknownPlaceholder, DEST_PLACEHOLDERS, NAME_PLACEHOLDERS } from '../lib/rules';
import { previewTemplate } from '../lib/template';
import { suggestPackageName } from '../lib/linkRows';
import type {
  AccountState,
  AiKeyStatus,
  AiState,
  BookInfo,
  LinkCheckResult,
  PageInfo,
  TitleKey,
  WatchPage,
  ApiStatus,
  AuthRequiredEvent,
  AddLinksResult,
  AppInfo,
  CheckedLink,
  DeviceRole,
  ExtensionClient,
  HostInfo,
  PairedDevice,
  PairingOffer,
  RemoteConfig,
  RemoteHost,
  RemoteStatus,
  Commands,
  DownloadItem,
  DownloadPackage,
  Events,
  ExtractEvent,
  FolderListing,
  ItemState,
  NewLink,
  RemoteFile,
  RemoteFolder,
  RenameOptions,
  RenameRow,
  Settings,
} from '../lib/types';

type Handler = (payload: unknown) => void;
const listeners = new Map<string, Set<Handler>>();

export function mockListen<K extends keyof Events>(name: K, cb: (p: Events[K]) => void): () => void {
  let set = listeners.get(name);
  if (!set) listeners.set(name, (set = new Set()));
  set.add(cb as Handler);
  return () => set!.delete(cb as Handler);
}

/** While a command runs on a paired PC's state, its events leave as `remote:event` of that PC. */
let activeHost: string | null = null;
/** The PC the screens operate (`remote_attach`); only its events are forwarded. */
let attachedHost: string | null = null;

function emit<K extends keyof Events>(name: K, payload: Events[K]) {
  if (activeHost && !name.startsWith('remote:') && name !== 'share:received') {
    if (activeHost !== attachedHost) return; // only the attached PC's events are forwarded
    const ev = { hostId: activeHost, name, payload: structuredClone(payload) };
    listeners.get('remote:event')?.forEach((h) => h(ev));
    return;
  }
  listeners.get(name)?.forEach((h) => h(payload));
}

const params = new URLSearchParams(typeof location !== 'undefined' ? location.search : '');
const speedMul = Number(params.get('speed')) || 1;
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms / Math.max(1, Math.min(speedMul, 4))));
const now = () => Math.floor(Date.now() / 1000);

// ------------------------------------------------------------------ state

const GB = 1024 ** 3;
const MB = 1024 ** 2;

let account: AccountState = loggedOutState();
let settings: Settings = {
  defaultDestDir: '/home/user/Downloads',
  recentDestDirs: ['/home/user/Downloads', '/mnt/nas/books', '/mnt/nas/backups', '/home/user/Videos/Archive'],
  maxConcurrentDownloads: 3,
  connectionsPerFile: 1,
  speedLimitEnabled: false,
  speedLimitKib: 5120,
  autoStart: true,
  verifyMd5: true,
  clipboardMonitor: true,
  autoExtract: true,
  extractToSubfolder: true,
  deleteArchivesAfterExtract: false,
  extractPasswords: ['rapidgator', 'backup2024'],
  notifyOnComplete: true,
  apiLog: false,
  language: params.get('lang') === 'en' ? 'en' : 'ja',
  skipExisting: true,
  skipDuplicateVolumes: true,
  packageSubfolder: true,
  packageNameFromPageTitle: true,
  groupByWorkTitle: false,
  folderRules: [
    {
      id: 'rule-seed-1',
      name: '図書館シリーズ',
      enabled: true,
      conditions: [{ field: 'workTitle', op: 'contains', value: '図書館' }],
      destDir: '/mnt/nas/books/{title}',
    },
    {
      id: 'rule-seed-2',
      name: 'ダミー書房 (zip)',
      enabled: true,
      conditions: [
        { field: 'publisher', op: 'equals', value: 'ダミー書房' },
        { field: 'extension', op: 'equals', value: 'zip' },
      ],
      destDir: '/mnt/nas/books/{publisher}/{title}',
    },
    {
      id: 'rule-seed-3',
      name: '巻数つきの出所不明',
      enabled: false,
      conditions: [{ field: 'fileName', op: 'regex', value: '^scan_\\d+' }],
      destDir: '/home/user/Books/未分類',
    },
  ],
  ai: {
    enabled: true,
    provider: 'anthropic',
    anthropicModel: 'claude-sonnet-5-5',
    openaiBaseUrl: 'http://localhost:11434/v1',
    openaiModel: 'llava',
    stagingDir: '/home/user/Downloads/AI未処理',
    renameTemplate: '[{publisher}] {title} 第{volume2}巻',
    renameTemplateNoVolume: '[{publisher}] {title}',
  },
};
/** The host the OpenAI-compatible key was saved for (the saved base URL when it was stored). */
let aiKeyHost = '';
const hostOf = (u: string) => {
  try {
    return new URL(u.trim()).host.toLowerCase();
  } catch {
    return '';
  }
};
/** Like the backend: the key is only sent to the host it was saved for; loopback is always allowed. */
function keyHostProblem(): string | null {
  const h = hostOf(settings.ai.openaiBaseUrl);
  if (!aiKeys.openaiCompatible || h === '' || /^(localhost|127\.0\.0\.1|\[::1\])(:\d+)?$/.test(h) || h === aiKeyHost) return null;
  return L(
    `API キーは別の接続先 (${aiKeyHost}) 用に保存されています。${h} では使えません。このキーをもう一度保存してください。`,
    `The API key was saved for another address (${aiKeyHost}) and is not sent to ${h}. Save the key again.`,
  );
}
let aiKeys: AiKeyStatus = { anthropic: params.get('aikey') === '1', openaiCompatible: false };
let packages: DownloadPackage[] = [];
let nextPkg = 100;
let nextItem = 1000;
const runtime = new Map<number, { ticks: number }>();
const completedNotified = new Set<number>();
const opened: { kind: string; path: string }[] = [];
let apiStatus: ApiStatus = { available: true, message: null, retryAt: null };
let pickCounter = 0;

function loggedOutState(): AccountState {
  return {
    loggedIn: false,
    email: null,
    isPremium: false,
    premiumEndTime: null,
    trafficLeft: null,
    trafficTotal: null,
    credentialsSaved: false,
  };
}

function loggedInState(email: string, remember: boolean): AccountState {
  return {
    loggedIn: true,
    email,
    isPremium: true,
    premiumEndTime: now() + 87 * 86400,
    trafficLeft: Math.round(1.84 * 1024 * GB),
    trafficTotal: 3 * 1024 * GB,
    credentialsSaved: remember,
  };
}

const L = (ja: string, en: string) => (settings.language === 'en' ? en : ja);

// ------------------------------------------------------------------- seed

function mkItem(
  pkgId: number,
  name: string,
  size: number,
  state: ItemState,
  opts: { frac?: number; error?: string; dir?: string; unverified?: boolean; ai?: AiState; aiError?: string } = {},
): DownloadItem {
  const id = nextItem++;
  const fileId = (1000000 + id * 7919).toString(36);
  const downloaded = state === 'completed' ? size : Math.floor(size * (opts.frac ?? 0));
  runtime.set(id, { ticks: 2 });
  return {
    id,
    packageId: pkgId,
    fileId,
    url: `https://rapidgator.net/file/${fileId}/${name}.html`,
    name,
    relativeDir: opts.dir ?? '',
    size,
    downloaded,
    state,
    error: opts.error ?? null,
    speed: 0,
    verified: state === 'completed' && !opts.unverified,
    aiState: opts.ai ?? 'none',
    aiError: opts.aiError ?? null,
  };
}

function mkPkg(name: string, dest: string, ageH: number, extra: Partial<DownloadPackage> = {}): DownloadPackage {
  return {
    id: nextPkg++,
    name,
    destDir: dest,
    createdAt: now() - ageH * 3600,
    hasPassword: false,
    extractState: 'none',
    extractProgress: 0,
    extractError: null,
    items: [],
    ...extra,
  };
}

function seed() {
  packages = [];
  const p1 = mkPkg('Holiday.Footage.2024', '/home/user/Videos/Archive', 1, { hasPassword: true });
  p1.items = [
    mkItem(p1.id, 'Holiday.Footage.2024.part01.rar', 1.2 * GB, 'downloading', { frac: 0.62 }),
    mkItem(p1.id, 'Holiday.Footage.2024.part02.rar', 1.2 * GB, 'downloading', { frac: 0.18 }),
    mkItem(p1.id, 'Holiday.Footage.2024.part03.rar', 1.2 * GB, 'queued'),
    mkItem(p1.id, 'Holiday.Footage.2024.part04.rar', 740 * MB, 'queued'),
    mkItem(p1.id, 'Holiday.Footage.2024.part05.rar', 1.2 * GB, 'completed', { unverified: true }),
  ];
  const p2 = mkPkg('ProjectBackup_2024-11', '/mnt/nas/backups', 5, { hasPassword: true, extractState: 'extracting', extractProgress: 0.42 });
  p2.items = [
    mkItem(p2.id, 'ProjectBackup_2024-11.7z.001', 2 * GB, 'completed'),
    mkItem(p2.id, 'ProjectBackup_2024-11.7z.002', 2 * GB, 'completed'),
    mkItem(p2.id, 'ProjectBackup_2024-11.7z.003', 388 * MB, 'completed'),
  ];
  completedNotified.add(p2.id);
  const p3 = mkPkg('Music.Collection.FLAC', '/home/user/Downloads', 26);
  p3.items = [
    mkItem(p3.id, '01 - Opening.flac', 38 * MB, 'completed', { dir: 'Disc 1' }),
    mkItem(p3.id, '02 - Interlude.flac', 29 * MB, 'paused', { frac: 0.4, dir: 'Disc 1' }),
    mkItem(p3.id, '03 - Finale.flac', 51 * MB, 'failed', {
      frac: 0.1,
      error: L('ファイルが見つかりません (404)', 'File not found (404)'),
      dir: 'Disc 1',
    }),
    mkItem(p3.id, 'cover.jpg', 2.4 * MB, 'paused'),
  ];
  const p4 = mkPkg('Old.Photos.2019', '/home/user/Pictures', 70, {
    hasPassword: true,
    extractState: 'failed',
    extractError: L('パスワードが違います (3件を試行)', 'Wrong password (3 tried)'),
  });
  p4.items = [
    mkItem(p4.id, 'Old.Photos.2019.part1.rar', 900 * MB, 'completed'),
    mkItem(p4.id, 'Old.Photos.2019.part2.rar', 612 * MB, 'completed'),
  ];
  completedNotified.add(p4.id);
  const p5 = mkPkg('Documents.Scan.Archive', '/home/user/Documents', 120, { extractState: 'done', extractProgress: 1 });
  p5.items = [mkItem(p5.id, 'Documents.Scan.Archive.zip', 214 * MB, 'completed')];
  completedNotified.add(p5.id);
  const p6 = mkPkg('Resolving.Example', '/home/user/Downloads', 0.1);
  p6.items = [mkItem(p6.id, 'Resolving.Example.bin', 0, 'resolving')];
  const p7 = mkPkg('星降る図書館の司書 (スキャン)', '/home/user/Downloads/AI未処理', 0.5);
  p7.items = [
    mkItem(p7.id, '[ダミー書房] 星降る図書館の司書 第01巻.zip', 310 * MB, 'completed', { ai: 'done' }),
    mkItem(p7.id, 'scan_0017.zip', 288 * MB, 'completed', {
      ai: 'failed',
      aiError: L('Claude API が 429 を返しました (リクエスト過多)', 'Claude API returned 429 (rate limited)'),
    }),
    mkItem(p7.id, 'scan_0018.zip', 301 * MB, 'completed', { ai: 'processing' }),
    mkItem(p7.id, 'scan_0019.zip', 295 * MB, 'completed', { ai: 'pending' }),
    mkItem(p7.id, 'scan_0023_unreadable.zip', 270 * MB, 'completed', {
      ai: 'failed',
      aiError: L('表紙を判別できませんでした (信頼度 0.18)', 'The cover could not be identified (confidence 0.18)'),
    }),
  ];
  completedNotified.add(p7.id);
  packages = [p1, p2, p3, p4, p5, p6, p7];

  const stress = Number(params.get('stress')) || 0;
  if (stress > 0) {
    const per = 100;
    for (let k = 0; k < Math.ceil(stress / per); k++) {
      const p = mkPkg(`Stress.Package.${String(k + 1).padStart(2, '0')}`, '/home/user/Downloads/stress', 2 + k);
      const n = Math.min(per, stress - k * per);
      for (let i = 0; i < n; i++) {
        const state: ItemState = i % 3 === 0 ? 'downloading' : i % 7 === 0 ? 'completed' : 'queued';
        p.items.push(
          mkItem(p.id, `stress_${k + 1}_${String(i + 1).padStart(3, '0')}.part.rar`, (200 + i * 3) * MB, state, {
            frac: state === 'downloading' ? (i % 10) / 12 : 0,
          }),
        );
      }
      packages.push(p);
    }
  }
  if (params.get('empty') === '1') packages = [];
}

if (params.get('loggedin') === '1') {
  account = loggedInState('taro.yamada@example.com', true);
}
seed();
if (params.get('apihold') === '1') {
  apiStatus = {
    available: false,
    message: L('Rapidgator APIに接続できません (タイムアウト)', 'Cannot reach the Rapidgator API (timeout)'),
    retryAt: now() + 90,
  };
}

// ----------------------------------------------------------------- engine

function itemBase(id: number): number {
  return 1.6e6 + ((id * 7919) % 3_800_000);
}

function tickState() {
  let structural = false;
  if (!apiStatus.available && apiStatus.retryAt != null && apiStatus.retryAt <= now()) setApi({ available: true, message: null, retryAt: null });
  const changed = new Map<number, DownloadItem>();
  const all = packages.flatMap((p) => p.items);
  let active = all.filter((i) => i.state === 'resolving' || i.state === 'downloading').length;
  const stress = Number(params.get('stress')) || 0;
  const cap = stress > 0 ? 100000 : settings.maxConcurrentDownloads;

  for (const it of all) {
    if (it.state === 'queued' && active < cap && apiStatus.available) {
      it.state = 'resolving';
      runtime.set(it.id, { ticks: 2 });
      active++;
      structural = true;
      changed.set(it.id, it);
    }
  }

  const downloading = all.filter((i) => i.state === 'downloading');
  let scale = 1;
  if (settings.speedLimitEnabled) {
    const raw = downloading.reduce((a, i) => a + itemBase(i.id) * speedMul, 0);
    const limit = settings.speedLimitKib * 1024;
    if (raw > limit) scale = limit / raw;
  }
  let total = 0;
  for (const it of all) {
    const rt = runtime.get(it.id) ?? { ticks: 0 };
    if (it.state === 'resolving') {
      if (--rt.ticks <= 0) {
        it.state = 'downloading';
        if (it.size === 0) it.size = 640 * MB;
        structural = true;
      }
      changed.set(it.id, it);
    } else if (it.state === 'downloading') {
      const sp = itemBase(it.id) * speedMul * scale * (0.85 + Math.random() * 0.3);
      it.downloaded = Math.min(it.size, it.downloaded + sp * 0.25);
      it.speed = sp;
      if (it.downloaded >= it.size) {
        it.speed = 0;
        if (it.aiState === 'pending') aiRt.set(it.id, { ticks: 6 });
        rt.ticks = 4;
        it.state = settings.verifyMd5 ? 'verifying' : 'completed';
        // While verifying, `downloaded` is the progress of the join / MD5 pass.
        if (settings.verifyMd5) it.downloaded = 0;
        it.verified = false;
        structural = true;
      }
      total += it.speed;
      changed.set(it.id, it);
    } else if (it.state === 'verifying') {
      rt.ticks--;
      it.downloaded = Math.round(it.size * Math.max(0, 1 - rt.ticks / 4));
      if (rt.ticks <= 0) {
        it.state = 'completed';
        it.verified = true;
        structural = true;
      }
      changed.set(it.id, it);
    }
    runtime.set(it.id, rt);
  }

  if (stepAi()) structural = true;

  emit('downloads:progress', {
    totalSpeed: total,
    items: [...changed.values()].map((i) => ({ id: i.id, downloaded: i.downloaded, speed: i.speed, state: i.state })),
  });

  for (const p of packages) {
    if (p.items.length > 0 && p.items.every((i) => i.state === 'completed') && !completedNotified.has(p.id)) {
      completedNotified.add(p.id);
      structural = true;
      emit('downloads:package-completed', { packageId: p.id, name: p.name, destDir: p.destDir });
      if (settings.autoExtract && p.items.every((i) => i.aiState === 'none') && p.items.some((i) => /\.(rar|7z|zip|\d{3})$/i.test(i.name))) {
        p.extractState = 'extracting';
        p.extractProgress = 0;
      }
    }
    if (p.extractState === 'extracting') {
      p.extractProgress = Math.min(1, p.extractProgress + 0.06 * speedMul);
      const done = p.extractProgress >= 1;
      if (done) p.extractState = 'done';
      const ev: ExtractEvent = {
        packageId: p.id,
        state: p.extractState,
        progress: p.extractProgress,
        currentFile: done ? null : `${p.name}/data_${Math.ceil(p.extractProgress * 40)}.bin`,
        error: null,
      };
      emit('extract:progress', ev);
    }
  }
  if (structural) emit('downloads:changed', null);
  watchTick();
}

function tick() {
  if (activeHost) return; // a command is running on a paired PC's state
  tickState();
  for (const h of pcs) {
    if (!h.online || h.ctx.packages.every((p) => p.items.every((i) => i.state === 'completed' || i.state === 'paused' || i.state === 'failed'))) continue;
    const saved = enter(h.ctx);
    activeHost = h.id;
    try {
      tickState();
    } finally {
      activeHost = null;
      leave(h.ctx, saved);
    }
  }
}

setInterval(tick, 250);

// ------------------------------------------------------------- link check

const LINK_RE = /https?:\/\/(?:www\.)?(?:rapidgator\.net|rg\.to)\/(file|folder)\/([A-Za-z0-9_-]+)(?:\/([^\s"'<>]+))?/gi;

function hash(s: string): number {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619);
  return h >>> 0;
}

function checkLinks(text: string): CheckedLink[] {
  const out: CheckedLink[] = [];
  const seen = new Set<string>();
  for (const m of text.matchAll(LINK_RE)) {
    const [, kind, id, tail] = m;
    if (!kind || !id) continue;
    if (kind === 'folder') {
      for (let i = 1; i <= 3; i++) {
        const fid = `${id}f${i}`;
        if (seen.has(fid)) continue;
        seen.add(fid);
        const name = `Shared_${id.slice(0, 5)}_${String(i).padStart(2, '0')}.zip`;
        out.push({
          url: `https://rapidgator.net/file/${fid}/${name}.html`,
          fileId: fid,
          name,
          size: (80 + (hash(fid) % 400)) * MB,
          status: 'online',
          relativeDir: `Shared_${id.slice(0, 5)}`,
          error: null,
          sourceUrl: null,
          titleKey: parseKey(name),
          existsLocally: false,
          duplicateOf: null,
        });
      }
      continue;
    }
    if (seen.has(id)) continue;
    seen.add(id);
    const h = hash(id);
    const dead = /dead|gone/i.test(id) || h % 7 === 0;
    const name = tail ? decodeURIComponent(tail.replace(/\.html$/i, '')) : null;
    out.push({
      url: m[0],
      fileId: id,
      name: dead ? name : (name ?? `File_${id.slice(0, 6)}.part01.rar`),
      size: dead ? null : (150 + (h % 1800)) * MB,
      status: dead ? 'offline' : 'online',
      relativeDir: '',
      error: dead ? L('ファイルが見つかりません', 'File not found') : null,
      sourceUrl: null,
      titleKey: name ? parseKey(name) : null,
      existsLocally: false,
      duplicateOf: null,
    });
  }
  return out;
}

// ------------------------------------------------- link-list pages, existing files

/** Parses `[tag] Title 第3巻 Raw.zip` style names into a work title and volume ('' when none). */
export function parseKey(name: string): TitleKey | null {
  // pieces of a split archive: `x.part2.rar`, `x.7z.002`, `x.zip.003`
  let part = '';
  const pm = /\.part(\d+)\.rar$/i.exec(name) ?? /\.(?:7z|zip|rar)\.(\d{3})$/i.exec(name) ?? /\.(\d{3})$/.exec(name);
  if (pm) part = String(Number(pm[1]));
  let n = name.replace(/\.part\d+\.rar$/i, '').replace(/\.(?:7z|zip|rar)\.\d+$/i, '').replace(/\.\d{3}$/, '');
  n = n.replace(/\.(zip|rar|7z|cbz|pdf)$/i, '');
  n = n.replace(/[\[【(（][^\]】)）]*[\]】)）]/g, ' ');
  n = n.replace(/\b(raw|zip|jpg|jpeg|pdf)\b/gi, ' ').replace(/\s+/g, ' ').trim();
  const m = /(?:^|[\s_\-第])(\d+(?:\s*-\s*\d+)?)\s*巻?$/.exec(n);
  let title = n;
  let volume = '';
  if (m) {
    volume = m[1]!.replace(/\s+/g, '').replace(/\b0+(?=\d)/g, '');
    title = n.slice(0, m.index).replace(/第$/, '').trim();
  }
  title = title.replace(/[\s_\-]+$/g, '').replace(/第$/, '').trim();
  return title ? { title, volume, part } : null;
}

interface PageDef {
  title: string;
  cleanTitle: string;
  error: string | null;
  links: { id: string; name: string; size: number }[];
}
const SCAN_HOST = 'https://scans.example.test/list/';
const mkLinks = (slug: string, names: string[]) =>
  names.map((name, i) => ({ id: `${slug}${i + 1}x${(hash(slug + name) % 90000) + 10000}`, name, size: (240 + (hash(name) % 160)) * MB }));
const PAGES: Record<string, PageDef> = {
  [`${SCAN_HOST}hoshifuru`]: {
    title: '星降る図書館の司書 全5巻 [zip] | 蔵書スキャン',
    cleanTitle: '星降る図書館の司書',
    error: null,
    links: mkLinks('hosh', [1, 2, 3, 4, 5].map((n) => `星降る図書館の司書 ${String(n).padStart(2, '0')} Raw.zip`)),
  },
  [`${SCAN_HOST}mixed`]: {
    title: '新着スキャン 月影の旅人 / 海辺の天文台 | 蔵書スキャン',
    cleanTitle: '新着スキャン',
    error: null,
    links: mkLinks('mix', ['月影の旅人 1-3巻 合本.zip', '海辺の天文台 第1巻.zip', '海辺の天文台 第2巻.zip']),
  },
  [`${SCAN_HOST}kaihen`]: {
    title: '海辺の天文台 全2巻 | 蔵書スキャン',
    cleanTitle: '海辺の天文台',
    error: null,
    links: mkLinks('kai', ['海辺の天文台 第1巻.zip', '海辺の天文台 第2巻.zip']),
  },
  [`${SCAN_HOST}twoservices`]: {
    title: '夜明けの測量士 全2巻 | 蔵書スキャン',
    cleanTitle: '夜明けの測量士',
    error: null,
    links: mkLinks('two', ['[スキャンA] 夜明けの測量士 第01巻.zip', '[スキャンB] 夜明けの測量士 第01巻.zip', '[スキャンA] 夜明けの測量士 第02巻.zip']),
  },
  // two pages that list the same file (same id) under different names of their own
  [`${SCAN_HOST}sharea`]: {
    title: '星の航海図 前編 | 蔵書スキャン',
    cleanTitle: '星の航海図',
    error: null,
    links: [
      { id: 'shr1x20001', name: '星の航海図 第1巻.zip', size: 301 * MB },
      { id: 'shr2x20002', name: '星の航海図 第2巻.zip', size: 297 * MB },
    ],
  },
  [`${SCAN_HOST}shareb`]: {
    title: '星の航海図 後編 | 蔵書スキャン',
    cleanTitle: '星の航海図',
    error: null,
    links: [
      { id: 'shr2x20002', name: '星の航海図 第2巻.zip', size: 297 * MB },
      { id: 'shr3x20003', name: '星の航海図 第3巻.zip', size: 305 * MB },
    ],
  },
  [`${SCAN_HOST}tsukikage`]: {
    title: '月影の旅人 [zip] | 蔵書スキャン',
    cleanTitle: '月影の旅人',
    error: null,
    links: mkLinks('tsuki', ['月影の旅人 01.zip', '月影の旅人 02.zip', '月影の旅人 03.zip']),
  },
};
const ERR_PAGE = `${SCAN_HOST}broken`;

function fetchPage(url: string): { info: PageInfo; links: CheckedLink[] } {
  const key = url.replace(/[.,;)]+$/, '');
  const def = PAGES[key];
  if (key === ERR_PAGE || (def?.error ?? null) !== null) {
    return {
      info: { url: key, title: '', cleanTitle: '', linkCount: 0, error: def?.error ?? L('ページを取得できませんでした (HTTP 503)', 'The page could not be fetched (HTTP 503)') },
      links: [],
    };
  }
  if (!def) {
    return {
      info: { url: key, title: '', cleanTitle: '', linkCount: 0, error: L('ページを取得できませんでした (HTTP 404)', 'The page could not be fetched (HTTP 404)') },
      links: [],
    };
  }
  const links: CheckedLink[] = def.links.map((l) => ({
    url: `https://rapidgator.net/file/${l.id}/${encodeURIComponent(l.name)}.html`,
    fileId: l.id,
    name: l.name,
    size: l.size,
    status: 'online',
    relativeDir: '',
    error: null,
    sourceUrl: key,
    titleKey: parseKey(l.name),
    existsLocally: false,
    duplicateOf: null,
  }));
  return { info: { url: key, title: def.title, cleanTitle: def.cleanTitle, linkCount: links.length, error: null }, links };
}

/** What each folder already holds: work title + volume per folder. */
const INVENTORY: { dir: string; key: TitleKey }[] = [
  { dir: '/home/user/Downloads/星降る図書館の司書', key: { title: '星降る図書館の司書', volume: '1', part: '' } },
  { dir: '/mnt/nas/books/星降る図書館の司書', key: { title: '星降る図書館の司書', volume: '1', part: '' } },
  { dir: '/mnt/nas/books/星降る図書館の司書', key: { title: '星降る図書館の司書', volume: '2', part: '' } },
  { dir: '/mnt/nas/books/星降る図書館の司書', key: { title: '星降る図書館の司書', volume: '3', part: '' } },
  { dir: '/mnt/nas/books/月影の旅人', key: { title: '月影の旅人', volume: '1-3', part: '' } },
];

const sameKey = (a: TitleKey, b: TitleKey) => a.title === b.title && a.volume === b.volume && a.part === b.part;

/**
 * Only files on disk and finished downloads count (queued, paused or failed
 * ones do not). The pieces of one split archive differ in `part`, so they are
 * never each other's duplicates.
 */
function existsIn(destDir: string, key: TitleKey): boolean {
  const d = destDir.replace(/[\\/]+$/, '');
  const inside = (dir: string) => dir === d || dir.startsWith(d + '/');
  if (INVENTORY.some((e) => inside(e.dir) && sameKey(e.key, key))) return true;
  return packages.some(
    (p) =>
      inside(p.destDir) &&
      p.items.some((it) => {
        if (it.state !== 'completed') return false;
        const k = parseKey(it.name);
        return !!k && sameKey(k, key);
      }),
  );
}

/** Same work + volume (a leading [service] bracket is ignored): only the first online link is kept. */
function dupGroup(k: TitleKey | null): string | null {
  if (!k || k.volume === '' || /^(scan|img|file)\b/i.test(k.title)) return null;
  return `${k.title}|${k.volume}|${k.part}`;
}
function markDuplicates(links: CheckedLink[]) {
  const kept = new Map<string, string>();
  for (const l of links) {
    const g = dupGroup(l.titleKey);
    if (!g || l.status === 'offline') continue;
    const k = kept.get(g);
    if (k) l.duplicateOf = k;
    else kept.set(g, l.url);
  }
}

const URL_RE = /https?:\/\/[^\s"'<>]+/gi;

async function checkLinksFull(text: string, destDir: string | null, readPages: boolean): Promise<LinkCheckResult> {
  const pageUrls: string[] = [];
  for (const m of readPages ? text.matchAll(URL_RE) : []) {
    if (/^https?:\/\/(?:www\.)?(?:rapidgator\.net|rg\.to)\//i.test(m[0])) continue;
    const u = m[0].replace(/[.,;)]+$/, '');
    if (!pageUrls.includes(u)) pageUrls.push(u);
  }
  const pages: PageInfo[] = [];
  const links: CheckedLink[] = [];
  const seen = new Set<string>();
  for (const u of pageUrls) {
    await sleep(300);
    const r = fetchPage(u);
    pages.push(r.info);
    for (const l of r.links) if (!seen.has(l.fileId)) (seen.add(l.fileId), links.push(l));
  }
  for (const l of checkLinks(text)) if (!seen.has(l.fileId)) (seen.add(l.fileId), links.push(l));
  markDuplicates(links);
  const d = destDir?.trim();
  if (d) for (const l of links) l.existsLocally = !!l.titleKey && existsIn(d, l.titleKey);
  return { links, pages };
}

// ---------------------------------------------------------------- watches

let watches: WatchPage[] = [];
let nextWatch = 1;
/** File ids each watch has already seen. */
const watchSeen = new Map<number, Set<string>>();
/** File ids each watch is holding back because the same book already exists; judged again at every check. */
const watchHeld = new Map<number, Set<string>>();

function seedWatches() {
  const mk = (url: string, dest: string, interval: number, o: Partial<WatchPage>): WatchPage => {
    const def = PAGES[url];
    const w: WatchPage = {
      id: nextWatch++,
      url,
      title: def?.title ?? '',
      intervalMinutes: interval,
      destDir: dest,
      packageName: null,
      packageSubfolder: true,
      password: null,
      enabled: true,
      lastCheckedAt: null,
      lastAddedAt: null,
      lastError: null,
      knownLinks: def?.links.length ?? 0,
      addedLinks: 0,
      skippedLinks: 0,
      ...o,
    };
    watchSeen.set(w.id, new Set((def?.links ?? []).map((l) => l.id)));
    return w;
  };
  watches = [
    mk(`${SCAN_HOST}hoshifuru`, '/mnt/nas/books', 60, { lastCheckedAt: now() - 1500, lastAddedAt: now() - 2 * 86400, addedLinks: 3 }),
    mk(`${SCAN_HOST}kaihen`, '/home/user/Books', 180, {
      lastCheckedAt: now() - 3000,
      lastAddedAt: now() - 6 * 86400,
      addedLinks: 2,
      lastError: L('ページを取得できませんでした (HTTP 503)', 'The page could not be fetched (HTTP 503)'),
    }),
    mk(`${SCAN_HOST}tsukikage`, '/mnt/nas/books', 1440, { enabled: false, lastCheckedAt: now() - 3 * 86400, addedLinks: 3 }),
  ];
  // the first two volumes of the first watch were held back: they already exist in its destination
  const first = watches[0];
  const firstDef = first ? PAGES[first.url] : undefined;
  if (first && firstDef) {
    watchHeld.set(first.id, new Set(firstDef.links.slice(0, 2).map((l) => l.id)));
    first.skippedLinks = 2;
  }
  if (params.get('empty') === '1') watches = [];
}
seedWatches();

/**
 * Reads a watch's page, queues what is new. Returns the number of links queued.
 * `announce` is false for the check `add_watch` does itself: its result carries
 * the counts, so no `watches:added` event is sent for it.
 */
function runWatchCheck(w: WatchPage, announce = true): number {
  w.lastCheckedAt = now();
  const def = PAGES[w.url];
  if (!def) {
    w.lastError = L('ページを取得できませんでした (HTTP 404)', 'The page could not be fetched (HTTP 404)');
    emit('watches:changed', null);
    return 0;
  }
  if (def.error) {
    w.lastError = def.error;
    emit('watches:changed', null);
    return 0;
  }
  w.lastError = null;
  w.title = def.title;
  const seen = watchSeen.get(w.id) ?? new Set<string>();
  watchSeen.set(w.id, seen);
  const fresh = def.links.filter((l) => !seen.has(l.id));
  fresh.forEach((l) => seen.add(l.id));
  w.knownLinks = seen.size;
  let queued = 0;
  // new links plus the ones held back earlier that are still on the page
  const held = watchHeld.get(w.id) ?? new Set<string>();
  const candidates = [...def.links.filter((l) => held.has(l.id)), ...fresh];
  if (candidates.length && w.enabled) {
    // held back: already exists, or (with skipDuplicateVolumes) the same volume as an earlier link of this run
    const takenGroups = new Set<string>();
    const exists = (l: { name: string }) => {
      const k = parseKey(l.name);
      if (settings.skipExisting && !!k && existsIn(w.destDir, k)) return true;
      const g = settings.skipDuplicateVolumes ? dupGroup(k) : null;
      if (g) {
        if (takenGroups.has(g)) return true;
        takenGroups.add(g);
      }
      return false;
    };
    const heldNow = new Set<string>();
    const take = candidates.filter((l) => (exists(l) ? (heldNow.add(l.id), false) : true));
    watchHeld.set(w.id, heldNow);
    w.skippedLinks = heldNow.size;
    if (take.length) {
      addPackage(
        w.packageName ?? (def.cleanTitle || def.title),
        w.destDir,
        w.password,
        take.map((l) => ({
          url: `https://rapidgator.net/file/${l.id}/${encodeURIComponent(l.name)}.html`,
          fileId: l.id,
          name: l.name,
          size: l.size,
          relativeDir: '',
          sourceUrl: w.url,
        })),
        true,
        w.packageSubfolder,
      );
      queued = take.length;
      w.addedLinks += queued;
      w.lastAddedAt = now();
      if (announce) emit('watches:added', { watchId: w.id, title: def.cleanTitle || def.title, count: queued, skipped: w.skippedLinks });
    }
  }
  emit('watches:changed', null);
  return queued;
}

let simulated = 0;
/** A new volume shows up on the first watched, readable page. */
function appearNewVolume(urlOrId?: number, n = 1) {
  const w = (urlOrId != null ? watches.find((x) => x.id === urlOrId) : watches.find((x) => x.enabled && !x.lastError)) ?? null;
  const def = w ? PAGES[w.url] : null;
  if (!w || !def) return null;
  for (let i = 0; i < n; i++) {
    const vol = def.links.length + 1;
    const name = `${def.cleanTitle === '新着スキャン' ? '星降る図書館の司書' : def.cleanTitle} ${String(vol).padStart(2, '0')} Raw.zip`;
    def.links.push({ id: `${w.id}new${vol}x${hash(name) % 90000}`, name, size: (260 + (hash(name) % 90)) * MB });
  }
  return w;
}
const watchTimerSec = params.get('watchtimer') === null ? 40 : Number(params.get('watchtimer'));
let lastSim = Date.now();
function watchTick() {
  const nowMs = Date.now();
  if (watchTimerSec > 0 && simulated < 3 && nowMs - lastSim >= (watchTimerSec * 1000) / Math.max(1, speedMul)) {
    lastSim = nowMs;
    const w = appearNewVolume();
    if (w) {
      simulated++;
      runWatchCheck(w);
    }
  }
  for (const w of watches) {
    if (w.enabled && w.lastCheckedAt != null && w.lastCheckedAt + w.intervalMinutes * 60 <= now()) runWatchCheck(w);
  }
}

function checkInterval(m: number) {
  if (!Number.isInteger(m) || m < 15 || m > 527040)
    throw L('確認間隔は 15 分から 366 日 (527040 分) の間にしてください', 'The check interval must be between 15 minutes and 366 days (527040 minutes)');
}

// ----------------------------------------------------------- batch rename

/** Splits a name into the part that is searched and the suffix that is kept (`.zip`, `.part2.rar`, `.7z.001`). */
function splitSuffix(name: string): [string, string] {
  const m = /(\.part\d+)?\.(zip|cbz|rar|cbr|7z|cb7|pdf|epub|[a-z0-9]{1,4})(\.\d{3})?$/i.exec(name) ?? /\.\d{3}$/.exec(name);
  return m ? [name.slice(0, m.index), name.slice(m.index)] : [name, ''];
}

/** What `preview_rename` / `rename_items` answer; the pattern is interpreted here like the backend (Rust regex) would. */
function renameRows(ids: number[], o: RenameOptions, apply: boolean): RenameRow[] {
  const all = packages.flatMap((p) => p.items.map((it) => ({ p, it })));
  const rows: RenameRow[] = [];
  let re: RegExp | null = null;
  let patternError: string | null = null;
  if (o.find !== '') {
    const why = o.regex ? rustRegexError(o.find) : null;
    if (why) patternError = `invalid regular expression: ${why}`;
    else {
      try {
        const src = o.regex ? o.find.replace(/\(\?[a-zA-Z-]+\)/g, '') : o.find.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
        re = new RegExp(src, o.caseSensitive ? 'g' : 'gi');
      } catch {
        patternError = 'invalid regular expression';
      }
    }
  }
  const taken = new Map<number, Set<string>>(); // package id -> names in use (lower case)
  for (const { p, it } of all) {
    if (!taken.has(p.id)) taken.set(p.id, new Set());
    if (!ids.includes(it.id)) taken.get(p.id)!.add(it.name.toLowerCase());
  }
  const fileOnDisk = (name: string) => /^_?existing_/i.test(name); // a pretend file already on disk
  for (const id of ids) {
    const f = all.find((x) => x.it.id === id);
    if (!f) {
      rows.push({ id, oldName: '', newName: '', status: 'failed', error: 'This item no longer exists' });
      continue;
    }
    const { p, it } = f;
    const [base, suffix] = splitSuffix(it.name);
    const row = (status: RenameRow['status'], newName: string, error: string | null = null): RenameRow => ({ id, oldName: it.name, newName, status, error });
    if (patternError) {
      rows.push(row('invalid', it.name, patternError));
      continue;
    }
    if (!re) {
      rows.push(row('unchanged', it.name));
      continue;
    }
    const newBase = o.regex ? base.replace(re, o.replace) : base.replace(re, () => o.replace);
    const newName = newBase + suffix;
    const busy = it.state === 'downloading' || it.state === 'verifying' || it.state === 'resolving' || it.aiState === 'processing';
    if (newName === it.name) rows.push(row('unchanged', it.name));
    else if (busy) rows.push(row('busy', newName, L('ダウンロード中・検証中・AI 処理中のファイルは、名前を変えられません', 'Files that are downloading, being verified or in the AI step cannot be renamed')));
    else if (newBase.trim() === '' || /[\\/:*?"<>|]/.test(newBase)) rows.push(row('invalid', newName, L('ファイル名として使えない名前になります', 'The new name cannot be used as a file name')));
    else if (taken.get(p.id)!.has(newName.toLowerCase()) || fileOnDisk(newName)) rows.push(row('conflict', newName, L('同じ名前のファイルがすでにあります (上書きしません)', 'A file with that name already exists (nothing is overwritten)')));
    else {
      taken.get(p.id)!.add(newName.toLowerCase());
      if (apply) it.name = newName;
      rows.push(row('ok', newName));
    }
  }
  return rows;
}

// ------------------------------------------------------------------- AI

/**
 * What Rust's `regex` crate says about a pattern, approximately: it rejects
 * lookaround and backreferences that JavaScript accepts, and accepts inline
 * flags such as `(?i)` that JavaScript rejects. null when the pattern is fine.
 */
export function rustRegexError(pattern: string): string | null {
  const p = pattern.normalize('NFKC');
  const bare = p.replace(/\\\\/g, '');
  if (/\(\?<?[=!]/.test(bare)) return 'error: look-around, including look-ahead and look-behind, is not supported';
  if (/\\[1-9]|\\k[<{']/.test(bare)) return 'error: backreferences are not supported';
  const js = p.replace(/\(\?[a-zA-Z-]+\)/g, '').replace(/\(\?[a-zA-Z-]+:/g, '(?:');
  try {
    new RegExp(js, 'u');
  } catch {
    return 'error: invalid regular expression syntax (unclosed group or other syntax error)';
  }
  return null;
}

const aiRt = new Map<number, { ticks: number }>();
const aiFailedOnce = new Set<number>();

function aiBookFor(name: string): BookInfo {
  const k = parseKey(name);
  const generic = !k || /^(scan|img|file)\b/i.test(k.title);
  return {
    title: generic ? '星降る図書館の司書' : k.title,
    volume: generic ? '4' : k.volume,
    author: '架空 太郎',
    publisher: 'ダミー書房',
    confidence: 0.93,
  };
}

function aiFileName(info: BookInfo, oldName: string): string {
  const ext = /\.[A-Za-z0-9]+$/.exec(oldName)?.[0] ?? '';
  const tpl = info.volume ? settings.ai.renameTemplate : settings.ai.renameTemplateNoVolume;
  return previewTemplate(tpl, info) + ext;
}

function hasKey(): boolean {
  return settings.ai.provider === 'anthropic' ? aiKeys.anthropic : aiKeys.openaiCompatible || /localhost|127\./.test(settings.ai.openaiBaseUrl);
}

/** Advances the AI step of items that finished downloading. Returns true when anything changed. */
function stepAi(): boolean {
  let changed = false;
  for (const p of packages)
    for (const it of p.items) {
      const rt = aiRt.get(it.id);
      if (!rt || it.state !== 'completed') continue;
      rt.ticks--;
      if (rt.ticks > 3) continue;
      if (it.aiState === 'pending') {
        it.aiState = 'processing';
        changed = true;
      } else if (rt.ticks <= 0) {
        aiRt.delete(it.id);
        const transient = /blur|ぼやけ/i.test(it.name) && !aiFailedOnce.has(it.id);
        const kp = settings.ai.provider === 'openai_compatible' ? keyHostProblem() : null;
        if (kp) {
          it.aiState = 'failed';
          it.aiError = kp;
        } else if (!hasKey()) {
          it.aiState = 'failed';
          it.aiError = L('API キーが設定されていません', 'No API key is set');
        } else if (/unreadable/i.test(it.name)) {
          it.aiState = 'failed';
          it.aiError = L('表紙を判別できませんでした (信頼度 0.18)', 'The cover could not be identified (confidence 0.18)');
        } else if (transient) {
          aiFailedOnce.add(it.id);
          it.aiState = 'failed';
          it.aiError = L('Claude API が 429 を返しました (リクエスト過多)', 'Claude API returned 429 (rate limited)');
        } else {
          it.aiState = 'done';
          it.aiError = null;
          it.name = aiFileName(aiBookFor(it.name), it.name);
        }
        changed = true;
      }
    }
  return changed;
}

function isImageArchive(name: string): boolean {
  return /\.(zip|cbz|rar|7z)$/i.test(name) && !/\.part\d+\.rar$/i.test(name);
}

// ----------------------------------------------------------------- my files

interface FolderDef {
  id: string;
  name: string;
  parent: string | null;
  files: number;
}
const FOLDERS: FolderDef[] = [
  { id: 'root', name: '/', parent: null, files: 4 },
  { id: 'f1', name: 'Backups', parent: 'root', files: 5 },
  { id: 'f11', name: '2023', parent: 'f1', files: 6 },
  { id: 'f12', name: '2024', parent: 'f1', files: 9 },
  { id: 'f2', name: 'Photos 2024', parent: 'root', files: 12 },
  { id: 'f3', name: 'Documents', parent: 'root', files: 7 },
  { id: 'f4', name: 'Videos', parent: 'root', files: 63 },
  { id: 'f5', name: 'Misc', parent: 'root', files: 0 },
];

function filesOf(def: FolderDef): RemoteFile[] {
  const out: RemoteFile[] = [];
  const exts = ['part01.rar', 'part02.rar', 'zip', '7z', 'mkv', 'pdf'];
  for (let i = 0; i < def.files; i++) {
    const h = hash(def.id + i);
    const stem = def.name === '/' ? 'Archive' : def.name.replace(/\s+/g, '_');
    const name = `${stem}_${String(i + 1).padStart(3, '0')}.${exts[h % exts.length]}`;
    const id = `${def.id}x${i}`;
    out.push({
      fileId: id,
      name,
      size: (20 + (h % 3000)) * MB,
      created: now() - ((h % 400) + 1) * 86400,
      url: `https://rapidgator.net/file/${id}/${name}.html`,
      hash: h.toString(16).padStart(8, '0').repeat(4),
    });
  }
  return out;
}

function folderMeta(def: FolderDef): RemoteFolder {
  const files = filesOf(def);
  return {
    folderId: def.id,
    parentFolderId: def.parent,
    name: def.name,
    nbFolders: FOLDERS.filter((f) => f.parent === def.id).length,
    nbFiles: files.length,
    sizeFiles: files.reduce((a, f) => a + f.size, 0),
    created: now() - (hash(def.id) % 500) * 86400,
  };
}

const PAGE_SIZE = 25;

function browse(a: Commands['browse_folder']['args']): FolderListing {
  const def = FOLDERS.find((f) => f.id === (a.folderId ?? 'root'));
  if (!def) throw L('フォルダが見つかりません', 'Folder not found');
  const dir = a.sortDirection === 'ASC' ? 1 : -1;
  const cmp = <T extends { name: string }>(x: T, y: T, vx: number, vy: number) =>
    a.sortColumn === 'name' ? dir * x.name.localeCompare(y.name, 'ja') : dir * (vx - vy);
  const folders = FOLDERS.filter((f) => f.parent === def.id)
    .map(folderMeta)
    .sort((x, y) => cmp(x, y, a.sortColumn === 'size' ? x.sizeFiles : x.created, a.sortColumn === 'size' ? y.sizeFiles : y.created));
  const files = filesOf(def).sort((x, y) => cmp(x, y, a.sortColumn === 'size' ? x.size : x.created, a.sortColumn === 'size' ? y.size : y.created));
  const totalPages = Math.max(1, Math.ceil(files.length / PAGE_SIZE));
  const page = Math.min(Math.max(1, a.page), totalPages);
  return {
    folder: folderMeta(def),
    folders: page === 1 ? folders : [],
    files: files.slice((page - 1) * PAGE_SIZE, page * PAGE_SIZE),
    page,
    totalPages,
  };
}

// ------------------------------------------------------------------ commands

function requireLogin() {
  if (!account.loggedIn) throw L('ログインしていません', 'Not logged in');
}

function pushRecent(dir: string) {
  settings = { ...settings, recentDestDirs: [dir, ...settings.recentDestDirs.filter((d) => d !== dir)].slice(0, 10) };
}

function addPackage(name: string, destDir: string, password: string | null, links: NewLink[], autoStart: boolean, subfolder: boolean) {
  // with the package-name folder on, the files go to <destDir>/<name>
  const where = subfolder && name.trim() ? `${destDir.replace(/[\\/]+$/, '')}/${name.trim()}` : destDir;
  const p = mkPkg(name, where, 0, { hasPassword: !!password });
  p.items = links.map((l) => {
    const nm = l.name ?? `${l.fileId}.bin`;
    return mkItem(p.id, nm, l.size ?? 0, autoStart ? 'queued' : 'paused', {
      dir: l.relativeDir,
      ai: settings.ai.enabled && isImageArchive(nm) ? 'pending' : 'none',
    });
  });
  packages.unshift(p);
  pushRecent(destDir);
  emit('downloads:changed', null);
  return p.id;
}

function setApi(next: ApiStatus) {
  apiStatus = next;
  emit('api:status', clone(apiStatus));
}

function setState(ids: number[], from: ItemState[], to: ItemState) {
  for (const p of packages)
    for (const it of p.items)
      if (ids.includes(it.id) && from.includes(it.state)) {
        it.state = to;
        it.speed = 0;
        if (to === 'queued') it.error = null;
        if (to !== 'completed') it.verified = false;
      }
  for (const p of packages) {
    if (p.items.some((i) => i.state !== 'completed')) completedNotified.delete(p.id);
  }
  emit('downloads:changed', null);
}

function clone<T>(v: T): T {
  return structuredClone(v);
}

// --------------------------------------------------------- remote control

const android = params.get('platform') === 'android';
/** What the Android build serves (keep in step with `ANDROID_COMMANDS` in src-tauri/src/android.rs). */
const ANDROID_COMMANDS = new Set([
  'get_app_info',
  'get_remote_config',
  'set_remote_config',
  'get_remote_status',
  'list_hosts',
  'inspect_pairing_code',
  'pair_with_host',
  'forget_host',
  'remote_attach',
  'dismiss_pending_error',
  'remote_invoke',
]);
const pairTtl = Number(params.get('pairttl')) || 600;
const tailnetUp = params.get('tailnet') !== '0';
const DENIED = new Set<string>(REMOTE_DENIED);
const ADD_ONLY = new Set<string>(REMOTE_ADD_ONLY);
const ADDRESSES = ['100.101.102.103', 'fd7a:115c:a1e0::5601:6667'];

let selfName = android ? 'わたしのスマートフォン' : '書斎のデスクトップ';

/** The part of the mock's state a command works on; swapped in while a command runs for a paired PC. */
interface Ctx {
  packages: DownloadPackage[];
  watches: WatchPage[];
  settings: Settings;
  account: AccountState;
  apiStatus: ApiStatus;
  aiKeys: AiKeyStatus;
  selfName: string;
}
function enter(ctx: Ctx): Ctx {
  const saved: Ctx = { packages, watches, settings, account, apiStatus, aiKeys, selfName };
  ({ packages, watches, settings, account, apiStatus, aiKeys, selfName } = ctx);
  return saved;
}
/** Writes the paired PC's (possibly replaced) state back into its context and restores this device's. */
function leave(ctx: Ctx, saved: Ctx) {
  Object.assign(ctx, { packages, watches, settings, account, apiStatus, aiKeys, selfName });
  ({ packages, watches, settings, account, apiStatus, aiKeys, selfName } = saved);
}

interface QueuedLinks {
  args: Commands['add_links_text']['args'];
}
interface PairedPc {
  id: string;
  name: string;
  role: DeviceRole;
  online: boolean;
  lastSeenAt: number | null;
  queued: QueuedLinks[];
  pendingError: string | null;
  ctx: Ctx;
}

function hostSettings(dest: string, recent: string[]): Settings {
  return {
    ...clone(settings),
    defaultDestDir: dest,
    recentDestDirs: recent,
    language: 'en', // proves that a PC's own language never changes this screen's
    folderRules: [],
    extractPasswords: [],
    ai: { ...clone(settings.ai), enabled: false, stagingDir: '' },
  };
}

function hostCtx(email: string, dest: string, recent: string[], build?: (add: (p: DownloadPackage) => void) => void): Ctx {
  const list: DownloadPackage[] = [];
  build?.((p) => list.push(p));
  return {
    packages: list,
    watches: [],
    settings: hostSettings(dest, recent),
    account: loggedInState(email, true),
    apiStatus: { available: true, message: null, retryAt: null },
    aiKeys: { anthropic: false, openaiCompatible: false },
    selfName: '',
  };
}

function seedPcs(): PairedPc[] {
  if (params.get('hosts') === '0' || (android && params.get('hosts') !== '1')) return [];
  const study = hostCtx('reader@example.com', '/srv/books', ['/srv/books', '/srv/books/新刊', '/mnt/storage/archive'], (add) => {
    const a = mkPkg('白紙の航海日誌 全3巻', '/srv/books/白紙の航海日誌', 0.4);
    a.items = [
      mkItem(a.id, '白紙の航海日誌 第01巻.zip', 410 * MB, 'downloading', { frac: 0.55 }),
      mkItem(a.id, '白紙の航海日誌 第02巻.zip', 395 * MB, 'downloading', { frac: 0.1 }),
      mkItem(a.id, '白紙の航海日誌 第03巻.zip', 402 * MB, 'queued'),
    ];
    const b = mkPkg('月灯りの郵便局 短編集', '/srv/books/月灯りの郵便局', 3);
    b.items = [mkItem(b.id, '月灯りの郵便局 短編集.zip', 180 * MB, 'completed')];
    completedNotified.add(b.id);
    const c = mkPkg('みなと町の気象台', '/srv/books/みなと町の気象台', 8);
    c.items = [
      mkItem(c.id, 'みなと町の気象台 第01巻.zip', 300 * MB, 'completed'),
      mkItem(c.id, 'みなと町の気象台 第02巻.zip', 296 * MB, 'failed', { frac: 0.3, error: 'File not found (404)' }),
    ];
    add(a);
    add(b);
    add(c);
  });
  study.selfName = '書斎のデスクトップ';
  const living = hostCtx('reader@example.com', '/mnt/storage/books', ['/mnt/storage/books'], () => {});
  living.selfName = 'リビングのミニ PC';
  const parents = hostCtx('reader@example.com', '/home/shared/books', ['/home/shared/books'], () => {});
  parents.selfName = '実家のノート PC';
  return [
    { id: 'k3m7q2xw5t4bnv6dpc2fhr7jya', name: '書斎のデスクトップ', role: 'full', online: true, lastSeenAt: now(), queued: [], pendingError: null, ctx: study },
    { id: 'p6d2rzh4v7ycw3nfq5mjb2ktxa', name: 'リビングのミニ PC', role: 'full', online: false, lastSeenAt: now() - 26 * 3600, queued: [{ args: { text: 'https://rapidgator.net/file/lv1aa11/Sample.Book.01.zip.html', destDir: null, packageName: null, sourceUrl: null } }, { args: { text: 'https://rapidgator.net/file/lv1aa12/Sample.Book.02.zip.html', destDir: null, packageName: null, sourceUrl: null } }], pendingError: L('2 件のリンクを 7 日以内に届けられなかったため破棄しました', '2 links were dropped because they could not be delivered within 7 days'), ctx: living },
    { id: 'w5n3tyc7jh2mvq6xb4kdp2fzra', name: '実家のノート PC', role: 'addOnly', online: true, lastSeenAt: now() - 40, queued: [], pendingError: null, ctx: parents },
  ];
}
const pcs: PairedPc[] = seedPcs();

const pcById = (id: string): PairedPc => {
  const h = pcs.find((x) => x.id === id);
  if (!h) throw 'Unknown PC';
  return h;
};
const asHost = (h: PairedPc): RemoteHost => ({ id: h.id, name: h.name, role: h.role, online: h.online && remoteCfg.enabled, lastSeenAt: h.lastSeenAt, pendingLinks: h.queued.length, pendingError: h.pendingError });

let remoteCfg: RemoteConfig = {
  enabled: params.get('remote') !== '0' && (android || pcs.length > 0),
  listenPort: 47822,
  deviceName: selfName,
  deviceId: 'h4q2znvt7kd3bwx5ycp6mfjra7',
  extensionEnabled: false,
  extensionPort: 47821,
};
let devices: PairedDevice[] = android
  ? []
  : [
      { id: 'c2v5hq7xk3mw4nzt6bjd2pfyra', name: '妻のスマートフォン', kind: 'android', role: 'addOnly', pairedAt: now() - 12 * 86400, lastSeenAt: now() - 3600, connected: true },
      { id: 'q7j3dm5xw2ncr6vh4tkb2fpzya', name: '出先のノート PC', kind: 'desktop', role: 'full', pairedAt: now() - 40 * 86400, lastSeenAt: now() - 5 * 86400, connected: false },
    ];
let offer: (PairingOffer & { token: string }) | null = null;
const usedTokens = new Set<string>();
let extClients: ExtensionClient[] = [];
let extCode: { code: string; expiresAt: number } | null = null;

function remoteStatus(): RemoteStatus {
  if (!remoteCfg.enabled) return { state: 'off', error: null, addresses: [], port: remoteCfg.listenPort };
  if (android) return { state: 'listening', error: null, addresses: [], port: remoteCfg.listenPort };
  if (!tailnetUp) return { state: 'no_tailnet', error: null, addresses: [], port: remoteCfg.listenPort };
  return { state: 'listening', error: null, addresses: ADDRESSES, port: remoteCfg.listenPort };
}
const emitStatus = () => emit('remote:status', remoteStatus());

const b64url = (bytes: Uint8Array) => btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
const rand = (n: number) => crypto.getRandomValues(new Uint8Array(n));
const fromB64url = (s: string) => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));

/** A fake but well-formed offer: `mydl1:` + base64url(JSON) as in docs/remote-protocol.md. */
export function fakeOffer(role: DeviceRole, hostName: string, ttl = pairTtl): PairingOffer & { token: string } {
  const exp = now() + ttl;
  const token = b64url(rand(32));
  const json = JSON.stringify({
    v: 1,
    host: remoteCfg.deviceId,
    hostKey: b64url(rand(32)),
    hostName,
    addresses: ADDRESSES,
    port: remoteCfg.listenPort,
    token,
    psk: b64url(rand(32)),
    role,
    exp,
  });
  return { code: 'mydl1:' + b64url(new TextEncoder().encode(json)), role, expiresAt: exp, token };
}

function dropOffer() {
  offer = null;
}
setInterval(() => {
  if (offer && offer.expiresAt <= now()) dropOffer();
  if (extCode && extCode.expiresAt <= now()) extCode = null;
}, 1000);

function hostError(h: PairedPc): string {
  return L(`${h.name} に接続できません。電源が入っていないか、Tailscale が動いていない可能性があります。`, `Cannot reach ${h.name}. It may be turned off or Tailscale may not be running.`);
}

let hostChain: Promise<unknown> = Promise.resolve();
/** Runs a command on a paired PC's state, one at a time; its events leave as `remote:event`. */
function runOnPc(h: PairedPc, cmd: string, args: unknown): Promise<unknown> {
  const job = hostChain.then(async () => {
    const fn = (impl as Record<string, (a: unknown) => unknown>)[cmd];
    if (!fn) throw `unknown command ${cmd}`;
    const saved = enter(h.ctx);
    activeHost = h.id;
    try {
      return await fn(args);
    } finally {
      activeHost = null;
      leave(h.ctx, saved);
    }
  });
  hostChain = job.catch(() => {});
  return job;
}

/** add_links_text on the state that is currently swapped in: checks like the real PC does, then adds one package. */
async function addLinksText(a: Commands['add_links_text']['args']): Promise<AddLinksResult> {
  requireLogin();
  await sleep(250);
  const res = await checkLinksFull(a.text, a.destDir, true);
  if (res.links.length === 0 && res.pages.length === 0) throw 'No Rapidgator links or link-list pages found in the text';
  const dest = a.destDir?.trim() || settings.defaultDestDir;
  for (const l of res.links) l.existsLocally = !!l.titleKey && existsIn(dest, l.titleKey);
  const take = res.links.filter((l) => l.status !== 'offline' && !(settings.skipExisting && l.existsLocally) && !(settings.skipDuplicateVolumes && l.duplicateOf));
  const skipped = res.links.length - take.length;
  if (take.length > 0) {
    const name = a.packageName?.trim() || suggestPackageName(take, res.pages, settings.packageNameFromPageTitle) || 'Links';
    const links: NewLink[] = take.map((l) => ({ url: l.url, fileId: l.fileId, name: l.name, size: l.size, relativeDir: l.relativeDir, sourceUrl: l.sourceUrl }));
    addPackage(name, dest, null, links, settings.autoStart, settings.packageSubfolder);
  }
  return { queued: take.length, skipped, deferred: false };
}

function flushQueued(h: PairedPc) {
  const jobs = h.queued.splice(0);
  for (const j of jobs) void runOnPc(h, 'add_links_text', j.args).catch(() => {});
  emit('remote:hosts', null);
}

interface Offer {
  host: string;
  hostName: string;
  addresses: string[];
  port: number;
  token: string;
  role: DeviceRole;
  exp: number;
}
/** Reads a mock offer; rejects garbage and expired codes with the PC's wording. Never returns more than needed. */
function parseOffer(code: string): Offer {
  let o: Partial<Offer> & { v?: number };
  try {
    if (!code.startsWith('mydl1:')) throw new Error('scheme');
    o = JSON.parse(new TextDecoder().decode(fromB64url(code.slice(6))));
  } catch {
    throw 'The pairing code is not valid';
  }
  if (o.v !== 1 || !o.host || !o.token || !o.hostName || !Array.isArray(o.addresses) || o.addresses.length === 0 || (o.role !== 'full' && o.role !== 'addOnly'))
    throw 'The pairing code is not valid';
  if (typeof o.exp !== 'number' || o.exp <= now()) throw 'This pairing code has expired. Make a new one on the PC.';
  return o as Offer;
}

const remoteImpl = {
  dismiss_pending_error: ({ hostId }: { hostId: string }) => {
    pcById(hostId).pendingError = null;
    emit('remote:hosts', null);
    return null;
  },
  inspect_pairing_code: ({ code }: { code: string }) => {
    const o = parseOffer(code);
    return { hostName: o.hostName, hostId: o.host, role: o.role, addresses: [...o.addresses], port: o.port ?? 0, expiresAt: o.exp };
  },
  remote_attach: ({ hostId }: { hostId: string | null }) => {
    if (hostId !== null) pcById(hostId);
    attachedHost = hostId;
    return null;
  },
  get_app_info: (): AppInfo => ({ version: '0.3.0', platform: android ? 'android' : 'desktop', canDownload: !android }),
  get_remote_config: (): RemoteConfig => ({ ...remoteCfg }),
  set_remote_config: ({ config }: { config: RemoteConfig }): RemoteConfig => {
    const okPort = (n: number) => Number.isInteger(n) && n >= 1024 && n <= 65535;
    if (!okPort(config.listenPort)) throw 'The listen port must be between 1024 and 65535';
    if (!okPort(config.extensionPort)) throw 'The extension port must be between 1024 and 65535';
    if (config.listenPort === config.extensionPort) throw 'The listen port and the extension port must differ';
    if (!config.deviceName.trim()) throw 'The device name is empty';
    if (!config.enabled) dropOffer();
    remoteCfg = { ...config, deviceName: config.deviceName.trim(), deviceId: remoteCfg.deviceId };
    if (!remoteCfg.extensionEnabled) {
      extCode = null;
    }
    emitStatus();
    emit('remote:hosts', null);
    return { ...remoteCfg };
  },
  get_remote_status: (): RemoteStatus => remoteStatus(),

  start_pairing: ({ role }: { role: DeviceRole }): PairingOffer => {
    const st = remoteStatus();
    if (!remoteCfg.enabled) throw 'Remote control is off';
    if (st.state === 'no_tailnet') throw 'This PC is not listening on a tailnet address (Tailscale is not running or not logged in)';
    if (st.state !== 'listening') throw 'This PC is not listening';
    offer = fakeOffer(role, remoteCfg.deviceName);
    return { code: offer.code, role: offer.role, expiresAt: offer.expiresAt };
  },
  cancel_pairing: () => {
    dropOffer();
    return null;
  },
  list_devices: (): PairedDevice[] => clone(devices),
  update_device: ({ id, name, role }: { id: string; name: string; role: DeviceRole }): PairedDevice => {
    const d = devices.find((x) => x.id === id);
    if (!d) throw 'Unknown device';
    if (!name.trim()) throw 'The device name is empty';
    Object.assign(d, { name: name.trim(), role });
    emit('remote:devices', null);
    return clone(d);
  },
  revoke_device: ({ id }: { id: string }) => {
    if (!devices.some((x) => x.id === id)) throw 'Unknown device';
    devices = devices.filter((x) => x.id !== id);
    emit('remote:devices', null);
    return null;
  },

  list_hosts: (): RemoteHost[] => pcs.map(asHost),
  pair_with_host: async ({ code, name }: { code: string; name: string }): Promise<RemoteHost> => {
    await sleep(600);
    if (!name.trim()) throw 'The device name is empty';
    const o = parseOffer(code);
    if (usedTokens.has(o.token)) throw 'This pairing code was already used. Make a new one on the PC.';
    if (/unreachable/i.test(o.hostName)) throw `Could not reach the PC at ${o.addresses[0]}:${o.port ?? 0}. Check that Tailscale is running on both devices.`;
    usedTokens.add(o.token);
    pcs.splice(
      pcs.findIndex((x) => x.id === o.host),
      pcs.some((x) => x.id === o.host) ? 1 : 0,
    );
    const ctx = hostCtx('reader@example.com', '/srv/new-pc', ['/srv/new-pc']);
    ctx.selfName = o.hostName;
    const h: PairedPc = { id: o.host, name: o.hostName, role: o.role, online: true, lastSeenAt: now(), queued: [], pendingError: null, ctx };
    pcs.push(h);
    emit('remote:hosts', null);
    return asHost(h);
  },
  forget_host: ({ hostId }: { hostId: string }) => {
    pcById(hostId);
    pcs.splice(
      pcs.findIndex((x) => x.id === hostId),
      1,
    );
    emit('remote:hosts', null);
    return null;
  },
  remote_invoke: async ({ hostId, cmd, args }: { hostId: string; cmd: string; args: unknown }): Promise<unknown> => {
    const h = pcById(hostId);
    if (!remoteCfg.enabled) throw 'Remote control is off on this device';
    // the host decides, whatever the controller's screen allows
    if (DENIED.has(cmd)) throw 'This operation is not allowed from a remote device';
    if (h.role === 'addOnly' && !ADD_ONLY.has(cmd)) throw 'This device may only add links';
    if (!h.online) {
      if (cmd === 'add_links_text') {
        h.queued.push({ args: clone(args as Commands['add_links_text']['args']) });
        emit('remote:hosts', null);
        return { queued: 0, skipped: 0, deferred: true } satisfies AddLinksResult;
      }
      throw hostError(h);
    }
    await sleep(120);
    h.lastSeenAt = now();
    return runOnPc(h, cmd, args);
  },

  add_links_text: (a: Commands['add_links_text']['args']) => addLinksText(a),
  get_host_info: (): HostInfo => ({ name: selfName || remoteCfg.deviceName, defaultDestDir: settings.defaultDestDir, recentDestDirs: [...settings.recentDestDirs] }),

  start_extension_pairing: (): { code: string; expiresAt: number } => {
    if (!remoteCfg.extensionEnabled) throw 'The browser extension endpoint is off';
    const alphabet = 'ABCDEFGHJKMNPQRSTUVWXYZ23456789';
    const code = Array.from(rand(8), (b) => alphabet[b % alphabet.length]).join('');
    extCode = { code, expiresAt: now() + pairTtl };
    return { ...extCode };
  },
  list_extensions: (): ExtensionClient[] => clone(extClients),
  revoke_extension: ({ id }: { id: string }) => {
    if (!extClients.some((x) => x.id === id)) throw 'Unknown extension';
    extClients = extClients.filter((x) => x.id !== id);
    return null;
  },
};

if (android) {
  // the phone has no downloads of its own
  packages = [];
}

type Impl = { [K in keyof Commands]: (a: Commands[K]['args']) => Commands[K]['result'] | Promise<Commands[K]['result']> };

const impl: Impl = {
  get_account: () => clone(account),
  refresh_account: () => clone(account),
  login: async ({ email, password, code, remember }) => {
    await sleep(700);
    if (!email.trim() || !password) throw L('メールアドレスとパスワードを入力してください', 'Enter your e-mail and password');
    if (password === 'wrong') throw L('メールアドレスまたはパスワードが正しくありません', 'Wrong e-mail or password');
    if (/2fa/i.test(email)) {
      if (!code) throw L('2段階認証コードが必要です。認証アプリの6桁のコードを入力してください。', 'A two-factor code is required. Enter the 6-digit code from your authenticator app.');
      if (code !== '123456') throw L('認証コードが正しくありません', 'The verification code is incorrect');
    }
    account = loggedInState(email.trim(), remember);
    emit('account:changed', clone(account));
    return clone(account);
  },
  logout: () => {
    account = loggedOutState();
    emit('account:changed', clone(account));
    return null;
  },

  check_links: async ({ text, destDir, readPages }) => {
    await sleep(800);
    requireLogin();
    return checkLinksFull(text, destDir, readPages);
  },
  find_existing: ({ destDir, keys }) => keys.map((k) => existsIn(destDir, k)),

  list_watches: () => clone(watches),
  add_watch: async ({ url, destDir, intervalMinutes, downloadExisting, packageName, packageSubfolder, password, seenLinks }) => {
    requireLogin();
    if (rejectWatch) {
      const m = rejectWatch;
      rejectWatch = null;
      throw m;
    }
    checkInterval(intervalMinutes);
    if (!/^https?:\/\//i.test(url)) throw L('http(s) の URL を指定してください', 'Enter an http(s) URL');
    if (!isAbsolutePath(destDir)) throw L('保存先は絶対パスで指定してください', 'The destination must be an absolute path');
    if (watches.some((w) => w.url === url)) throw L('このページはすでに監視しています', 'This page is already being watched');
    await sleep(300);
    const def = PAGES[url];
    // like the real backend: a page that cannot be read is rejected and nothing is created
    const read = fetchPage(url);
    if (read.info.error || !def) throw read.info.error ?? L('ページを取得できませんでした (HTTP 404)', 'The page could not be fetched (HTTP 404)');
    const w: WatchPage = {
      id: nextWatch++,
      url,
      title: def?.title ?? '',
      intervalMinutes,
      destDir,
      packageName: packageName?.trim() || null,
      packageSubfolder,
      password: password?.trim() || null,
      enabled: true,
      lastCheckedAt: now(),
      lastAddedAt: null,
      lastError: null,
      knownLinks: def.links.length,
      addedLinks: 0,
      skippedLinks: 0,
    };
    watches.push(w);
    // links already on the page: remembered, or queued now when asked
    if (seenLinks) {
      // the links the dialog showed are dealt with and never downloaded by the watch;
      // any other link on the page is new and queued by the first check
      // links are keyed by file id: a URL of any source (pasted, another page) marks the same file as seen
      const seenIds = new Set(seenLinks.map((u) => /\/file\/([A-Za-z0-9_-]+)/.exec(u)?.[1]).filter((x): x is string => !!x));
      watchSeen.set(w.id, new Set(def.links.filter((l) => seenIds.has(l.id)).map((l) => l.id)));
    } else watchSeen.set(w.id, new Set(downloadExisting ? [] : def.links.map((l) => l.id)));
    pushRecent(destDir);
    if (seenLinks || downloadExisting) runWatchCheck(w, false);
    emit('watches:changed', null);
    return clone(w);
  },
  update_watch: ({ id, destDir, intervalMinutes, enabled, packageName, packageSubfolder, password }) => {
    const w = watches.find((x) => x.id === id);
    if (!w) throw L('監視が見つかりません', 'Watch not found');
    checkInterval(intervalMinutes);
    if (!isAbsolutePath(destDir)) throw L('保存先は絶対パスで指定してください', 'The destination must be an absolute path');
    Object.assign(w, { destDir, intervalMinutes, enabled, packageName: packageName?.trim() || null, packageSubfolder, password: password?.trim() || null });
    emit('watches:changed', null);
    return clone(w);
  },
  remove_watch: ({ id }) => {
    watches = watches.filter((w) => w.id !== id);
    watchSeen.delete(id);
    watchHeld.delete(id);
    emit('watches:changed', null);
    return null;
  },
  check_watch_now: async ({ id }) => {
    const w = watches.find((x) => x.id === id);
    if (!w) throw L('監視が見つかりません', 'Watch not found');
    // the real backend rejects a check of a switched-off watch
    if (!w.enabled) throw L('オフの監視は確認できません', 'A switched-off watch cannot be checked');
    await sleep(500);
    runWatchCheck(w);
    return clone(w);
  },

  get_ai_key_status: () => ({ ...aiKeys }),
  set_ai_key: ({ provider, key }) => {
    if (provider === 'anthropic') aiKeys = { ...aiKeys, anthropic: key.trim() !== '' };
    else {
      aiKeys = { ...aiKeys, openaiCompatible: key.trim() !== '' };
      aiKeyHost = key.trim() !== '' ? hostOf(settings.ai.openaiBaseUrl) : '';
    }
    return { ...aiKeys };
  },
  test_ai: async () => {
    await sleep(900);
    const a = settings.ai;
    if (a.provider === 'anthropic') {
      if (!aiKeys.anthropic) throw L('Claude API: 401 認証エラー (API キーが設定されていません)', 'Claude API: 401 authentication_error (no API key is set)');
      if (!/^claude-/.test(a.anthropicModel)) throw L(`Claude API: 404 モデル「${a.anthropicModel}」が見つかりません`, `Claude API: 404 model "${a.anthropicModel}" not found`);
      return null;
    }
    if (!a.openaiBaseUrl.trim()) throw L('ベース URL が空です', 'The base URL is empty');
    if (/bad|unreachable/i.test(a.openaiBaseUrl)) throw L(`${a.openaiBaseUrl} に接続できません (connection refused)`, `Cannot connect to ${a.openaiBaseUrl} (connection refused)`);
    const kp = keyHostProblem();
    if (kp) throw kp;
    if (/api\.openai\.com/.test(a.openaiBaseUrl) && !aiKeys.openaiCompatible) throw L('OpenAI: 401 Incorrect API key provided', 'OpenAI: 401 Incorrect API key provided');
    if (!a.openaiModel.trim()) throw L('モデル名が空です', 'The model name is empty');
    return null;
  },
  ai_retry_items: ({ ids }) => {
    for (const p of packages)
      for (const it of p.items)
        if (ids.includes(it.id) && it.aiState === 'failed') {
          it.aiState = 'pending';
          it.aiError = null;
          aiRt.set(it.id, { ticks: 6 });
        }
    emit('downloads:changed', null);
    return null;
  },
  ai_resolve_item: ({ id, info }) => {
    for (const p of packages)
      for (const it of p.items)
        if (it.id === id) {
          if (!info.title.trim()) throw L('作品名が空です', 'The title is empty');
          it.aiState = 'done';
          it.aiError = null;
          it.name = aiFileName(info, it.name);
          aiRt.delete(id);
          emit('downloads:changed', null);
          return null;
        }
    throw L('ファイルが見つかりません', 'Item not found');
  },
  add_package: ({ name, destDir, password, links, autoStart, packageSubfolder }) => {
    requireLogin();
    return addPackage(name, destDir, password, links, autoStart, packageSubfolder);
  },

  list_packages: () => clone(packages),
  start_items: ({ ids }) => (setState(ids, ['paused', 'failed'], 'queued'), null),
  pause_items: ({ ids }) => (setState(ids, ['queued', 'downloading', 'resolving', 'verifying'], 'paused'), null),
  retry_items: ({ ids }) => (setState(ids, ['failed'], 'queued'), null),
  remove_items: ({ ids }) => {
    for (const p of packages) p.items = p.items.filter((i) => !ids.includes(i.id));
    packages = packages.filter((p) => p.items.length > 0);
    emit('downloads:changed', null);
    return null;
  },
  remove_packages: ({ ids }) => {
    packages = packages.filter((p) => !ids.includes(p.id));
    emit('downloads:changed', null);
    return null;
  },
  start_all: () => {
    // like the real backend, this also lifts an API hold
    if (!apiStatus.available) setApi({ available: true, message: null, retryAt: null });
    setState(packages.flatMap((p) => p.items.map((i) => i.id)), ['paused', 'failed'], 'queued');
    return null;
  },
  pause_all: () => {
    setState(packages.flatMap((p) => p.items.map((i) => i.id)), ['queued', 'downloading', 'resolving', 'verifying'], 'paused');
    return null;
  },
  clear_completed: () => {
    packages = packages.filter((p) => !(p.items.length > 0 && p.items.every((i) => i.state === 'completed') && p.extractState !== 'extracting'));
    emit('downloads:changed', null);
    return null;
  },
  extract_package: ({ packageId }) => {
    const p = packages.find((x) => x.id === packageId);
    if (!p) throw L('パッケージが見つかりません', 'Package not found');
    p.extractState = 'extracting';
    p.extractProgress = 0;
    p.extractError = null;
    emit('downloads:changed', null);
    return null;
  },

  reveal_item: ({ id }) => {
    const p = packages.find((x) => x.items.some((i) => i.id === id));
    const it = p?.items.find((i) => i.id === id);
    if (!p || !it) throw L('ファイルが見つかりません', 'Item not found');
    const file = it.state === 'completed' ? it.name : `${it.name}.part`;
    opened.push({ kind: 'reveal', path: [p.destDir, it.relativeDir, file].filter(Boolean).join('/') });
    return null;
  },
  open_package_dir: ({ packageId }) => {
    const p = packages.find((x) => x.id === packageId);
    if (!p) throw L('パッケージが見つかりません', 'Package not found');
    opened.push({ kind: 'open', path: p.destDir });
    return null;
  },
  get_api_status: () => clone(apiStatus),
  resume_api: () => {
    setApi({ available: true, message: null, retryAt: null });
    return clone(apiStatus);
  },

  browse_folder: async (a) => {
    await sleep(450);
    requireLogin();
    if (params.get('fail') === 'browse') throw L('Rapidgator APIに接続できません (タイムアウト)', 'Cannot reach the Rapidgator API (timeout)');
    return browse(a);
  },
  add_remote: ({ name, destDir, password, files, folderIds, autoStart, packageSubfolder }) => {
    requireLogin();
    const links: NewLink[] = files.map((f) => ({ url: f.url, fileId: f.fileId, name: f.name, size: f.size, relativeDir: '', sourceUrl: null }));
    for (const fid of folderIds) {
      const def = FOLDERS.find((f) => f.id === fid);
      if (!def) continue;
      for (const f of filesOf({ ...def, files: Math.min(def.files, 4) }))
        links.push({ url: f.url, fileId: f.fileId, name: f.name, size: f.size, relativeDir: def.name, sourceUrl: null });
    }
    return addPackage(name, destDir, password, links, autoStart, packageSubfolder);
  },

  preview_rename: ({ ids, options }) => renameRows(ids, options, false),
  rename_items: ({ ids, options }) => {
    const rows = renameRows(ids, options, true);
    emit('downloads:changed', null);
    return rows;
  },

  get_settings: () => clone(settings),
  set_settings: ({ settings: s }) => {
    if (rejectSave) {
      const m = rejectSave;
      rejectSave = null;
      throw m;
    }
    // The real backend words these in English and names the rule: Folder rule "<name>": ... (or Folder rule <n>: ...)
    s.folderRules.forEach((r, n) => {
      const label = r.name.trim() === '' ? `Folder rule ${n + 1}` : `Folder rule "${r.name.trim()}"`;
      for (const c of r.conditions) {
        if (c.value.trim() === '') throw `${label}: a condition value is empty`;
        if (c.op === 'regex') {
          const why = rustRegexError(c.value);
          if (why) throw `${label}: invalid regular expression: ${why}`;
        }
      }
      const bad = unknownPlaceholder(r.destDir, DEST_PLACEHOLDERS);
      if (bad) throw `${label}: unknown placeholder ${bad} (use {title} {volume} {author} {publisher})`;
      if (!isAbsolutePath(r.destDir)) throw `${label}: The folder must be a full path`;
    });
    if (s.ai.stagingDir.trim() !== '' && !isAbsolutePath(s.ai.stagingDir))
      throw L(`AI 未処理フォルダが絶対パスではありません (${s.ai.stagingDir})`, `The AI unprocessed folder is not an absolute path (${s.ai.stagingDir})`);
    for (const t of [s.ai.renameTemplate, s.ai.renameTemplateNoVolume]) {
      const bad = unknownPlaceholder(t, NAME_PLACEHOLDERS);
      if (bad) throw L(`AI のファイル名テンプレートに不明なプレースホルダ ${bad} があります`, `The AI file name template has an unknown placeholder ${bad}`);
    }
    // switching the AI step off releases the files still waiting for it; failed ones stay in the AI folder
    if (settings.ai.enabled && !s.ai.enabled) {
      for (const p of packages)
        for (const it of p.items)
          if (it.aiState === 'pending') {
            it.aiState = 'none';
            aiRt.delete(it.id);
          }
      emit('downloads:changed', null);
    }
    settings = clone(s);
    return clone(settings);
  },
  open_log_dir: () => {
    opened.push({ kind: 'logdir', path: '(log dir)' });
    return null;
  },
  ...remoteImpl,
};

const calls: Record<string, number> = {};
/** The arguments of every command call, oldest first (for tests). */
const callLog: { cmd: string; args: unknown }[] = [];
let rejectSave: string | null = null;
let rejectWatch: string | null = null;

export async function mockInvoke<K extends keyof Commands>(cmd: K, args: Commands[K]['args']): Promise<Commands[K]['result']> {
  await sleep(40);
  // a command is running on a paired PC's state: this device's state is not in place until it is done
  while (activeHost && cmd !== ('remote_invoke' as K)) await hostChain;
  calls[cmd] = (calls[cmd] ?? 0) + 1;
  callLog.push({ cmd: String(cmd), args: clone(args) });
  if (callLog.length > 200) callLog.shift();
  // Like the real Android build (src-tauri/src/android.rs): the phone serves
  // only what a remote control needs; anything else is not found.
  if (android && !ANDROID_COMMANDS.has(String(cmd))) throw `Command ${String(cmd)} not found`;
  const fn = impl[cmd] as (a: Commands[K]['args']) => Commands[K]['result'] | Promise<Commands[K]['result']>;
  if (!fn) throw `unknown command ${String(cmd)}`;
  return fn(args);
}

export function mockPickFolder(): string {
  const dirs = ['/home/user/Downloads/Movies', '/mnt/nas/backups/rapidgator', 'D:\\Downloads\\Rapidgator'];
  return dirs[pickCounter++ % dirs.length]!;
}

declare global {
  interface Window {
    __mock?: {
      emit: <K extends keyof Events>(name: K, payload: Events[K]) => void;
      opened: typeof opened;
      packages: () => DownloadPackage[];
      authRequired: (e: AuthRequiredEvent) => void;
      /** Puts the queue on API hold (default: 90 s, localised message). */
      apiHold: (opts?: { message?: string; seconds?: number | null }) => void;
      apiClear: () => void;
      /** A new volume appears on a watched page and the watch checks it now. */
      watchFound: (watchId?: number, n?: number) => number;
      watches: () => WatchPage[];
      /** Number of times each command was invoked. */
      calls: Record<string, number>;
      /** The arguments of each command call, oldest first. */
      callLog: { cmd: string; args: unknown }[];
      /** The links of a mock link-list page (for tests that paste one of them). */
      pageLinks: (url: string) => { id: string; name: string; url: string }[];
      /** The next `add_watch` rejects with this text (nothing is created). */
      rejectNextWatch: (message: string) => void;
      /** The next `set_settings` rejects with this text (nothing is saved). */
      rejectNextSave: (message: string) => void;
      /** A new volume appears on a watched page without the watch checking it yet. */
      pageGrow: (watchId: number, n?: number) => void;
      /** Runs a command directly (for tests, e.g. a denied one through `remote_invoke`). */
      invoke: (cmd: string, args?: unknown) => Promise<unknown>;
      /** A controller completes the open pairing offer: the device appears in the host's list. */
      pairDevice: (name?: string) => boolean;
      /** A browser extension completes the open extension code. */
      pairExtension: (name?: string) => boolean;
      /** A paired PC goes online (its kept links are sent) or offline. */
      hostOnline: (hostId: string, online: boolean) => void;
      /** Links arrived at this PC from another device (the `remote:links-added` toast). */
      linksArrived: (from: string, queued: number, skipped: number) => void;
      /** The open pairing offer, for tests that need its code. */
      offer: () => PairingOffer | null;
      /** The PC whose events are forwarded now (`remote_attach`). */
      attached: () => string | null;
      /** Ids of the paired PCs, in list order. */
      hostIds: () => string[];
      /** Forces an item's AI state (for tests). */
      aiSet: (id: number, state: AiState, error?: string | null) => void;
    };
  }
}
if (typeof window !== 'undefined') {
  window.__mock = {
    emit,
    opened,
    packages: () => packages,
    authRequired: (e) => emit('auth:required', e),
    apiHold: (o = {}) =>
      setApi({
        available: false,
        message: o.message ?? L('Rapidgator APIに接続できません (タイムアウト)', 'Cannot reach the Rapidgator API (timeout)'),
        retryAt: o.seconds === null ? null : now() + (o.seconds ?? 90),
      }),
    apiClear: () => setApi({ available: true, message: null, retryAt: null }),
    watchFound: (id, n = 1) => {
      const w = appearNewVolume(id, n);
      return w ? runWatchCheck(w) : 0;
    },
    watches: () => watches,
    calls,
    callLog,
    rejectNextSave: (m) => {
      rejectSave = m;
    },
    pageLinks: (url) => (PAGES[url]?.links ?? []).map((l) => ({ ...l, url: `https://rapidgator.net/file/${l.id}/${encodeURIComponent(l.name)}.html` })),
    rejectNextWatch: (m) => {
      rejectWatch = m;
    },
    pageGrow: (id, n = 1) => void appearNewVolume(id, n),
    invoke: (cmd, args = {}) => mockInvoke(cmd as keyof Commands, args as never),
    pairDevice: (name = 'タブレット (居間)') => {
      if (!offer) return false;
      devices = [...devices, { id: b64url(rand(16)).toLowerCase().replace(/[^a-z2-7]/g, 'a').slice(0, 26).padEnd(26, 'a'), name, kind: 'android', role: offer.role, pairedAt: now(), lastSeenAt: now(), connected: true }];
      dropOffer();
      emit('remote:devices', null);
      return true;
    },
    pairExtension: (name = 'Chrome') => {
      if (!extCode) return false;
      extCode = null;
      extClients = [...extClients, { id: b64url(rand(8)), name, origin: 'chrome-extension://abcdefghijklmnopabcdefghijklmnop', pairedAt: now(), lastUsedAt: null }];
      return true;
    },
    hostOnline: (id, online) => {
      const h = pcById(id);
      h.online = online;
      h.lastSeenAt = now();
      if (online) flushQueued(h);
      else emit('remote:hosts', null);
      emit('remote:hosts', null);
    },
    linksArrived: (from, queued, skipped) => emit('remote:links-added', { from, queued, skipped }),
    offer: () => (offer ? { code: offer.code, role: offer.role, expiresAt: offer.expiresAt } : null),
    hostIds: () => pcs.map((h) => h.id),
    attached: () => attachedHost,
    aiSet: (id, state, error = null) => {
      for (const p of packages) for (const it of p.items) if (it.id === id) ((it.aiState = state), (it.aiError = error));
      emit('downloads:changed', null);
    },
  };
}
