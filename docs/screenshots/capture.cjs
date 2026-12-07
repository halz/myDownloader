// Drives the mock backend in Chromium and writes screenshots.
// usage: node docs/screenshots/capture.cjs <outDir> [matrix|final]
const { chromium } = require('playwright');
const path = require('path');
const fs = require('fs');

const BASE = process.env.BASE_URL || 'http://127.0.0.1:1420/';
const out = process.argv[2];
const mode = process.argv[3] || 'matrix';
fs.mkdirSync(out, { recursive: true });

const LINKS = [
  'https://rapidgator.net/file/a1b2c3d4e5/Holiday.Trip.2024.part1.rar.html',
  'https://rapidgator.net/file/a1b2c3d4e6/Holiday.Trip.2024.part2.rar.html',
  'https://rapidgator.net/file/a1b2c3d4e7/Holiday.Trip.2024.part3.rar.html',
  'https://rapidgator.net/file/deadbeef01/Holiday.Trip.2024.part4.rar.html',
  'https://rapidgator.net/folder/zz99abc/Shared',
].join('\n');

async function openAdd(page, { check = true } = {}) {
  await page.getByRole('button', { name: /リンクを追加|Add links/ }).first().click();
  await page.locator('#add-text').fill(LINKS);
  if (check) {
    await page.locator('#add-text').press('Control+Enter');
    await page.locator('[role=table] label').first().waitFor();
    await page.waitForTimeout(300);
  }
}

const PAGE_TEXT = 'https://scans.example.test/list/hoshifuru\nhttps://scans.example.test/list/twoservices\nhttps://scans.example.test/list/broken';

async function openAddPages(page) {
  await page.getByRole('button', { name: /リンクを追加|Add links/ }).first().click();
  await page.locator('#add-text').fill(PAGE_TEXT);
  await page.locator('#add-text').press('Control+Enter');
  await page.locator('[role=table] label').first().waitFor();
  await page.waitForTimeout(400);
}

/** Opens the rename dialog for the scan package with a pattern that gives mixed statuses. */
async function openRename(page) {
  await page.locator('[role=row][aria-expanded]', { hasText: '星降る図書館の司書 (スキャン)' }).first().click({ button: 'right' });
  await page.getByRole('menuitem', { name: /名前を置換|Replace in names/ }).click();
  await page.getByLabel(/^正規表現$|^Regular expression$/).check();
  await page.locator('#rn-find').fill('\\d\\d$');
  await page.locator('#rn-replace').fill('00');
  await page.locator('[data-testid=rename-preview]').waitFor();
  await page.waitForFunction(() => document.querySelectorAll('[role=row][data-status]').length === 5);
  await page.waitForTimeout(250);
}

/** Scrolls the settings column so that the group with this id starts at the top. */
async function scrollToGroup(page, id) {
  await page.locator('main .scroll-thin').first().evaluate((el, gid) => {
    const g = document.getElementById(gid);
    el.scrollTop += g.getBoundingClientRect().top - el.getBoundingClientRect().top - 8;
  }, id);
  await page.waitForTimeout(250);
}

async function run(theme, lang, vp, tag, which) {
  const browser = await chromium.launch();
  const ctx = await browser.newContext({
    viewport: vp,
    colorScheme: theme,
    deviceScaleFactor: which === 'final' ? 2 : 1,
  });
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push('pageerror: ' + e.message));
  page.on('console', (m) => m.type() === 'error' && errors.push('console: ' + m.text()));
  page.on('request', (r) => { if (!r.url().startsWith(BASE) && !r.url().startsWith('data:')) errors.push('external request: ' + r.url()); });
  const shot = (n) => page.screenshot({ path: path.join(out, `${tag}-${n}.png`) });
  await page.goto(`${BASE}?loggedin=1&lang=${lang}&speed=0.5&watchtimer=0${which === 'final' ? '&aikey=1' : ''}`);
  await page.waitForSelector('[role=row]');
  await page.waitForTimeout(900);

  if (which === 'final') {
    await shot('placeholder').catch(() => {});
    fs.rmSync(path.join(out, `${tag}-placeholder.png`), { force: true });
    await page.locator('[role=row][aria-selected]').nth(1).click();
    await page.locator('[role=grid]').evaluate((el) => (el.scrollTop = el.scrollHeight));
    await page.waitForTimeout(400);
    await page.screenshot({ path: path.join(out, 'downloads.png') });
    await page.locator('[role=grid]').evaluate((el) => (el.scrollTop = 0));
    await openAddPages(page);
    await page.getByTestId('page-watch-tick').first().check();
    await page.locator('#add-watch-int').waitFor();
    await page.locator('#add-watch-int').scrollIntoViewIfNeeded();
    await page.waitForTimeout(200);
    await page.screenshot({ path: path.join(out, 'add-links.png') });
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: /^監視$|^Watches$/ }).click();
    await page.getByTestId('watch-card').first().waitFor();
    await page.waitForTimeout(300);
    await page.screenshot({ path: path.join(out, 'watches.png') });
    await page.getByRole('button', { name: /^ダウンロード$|^Downloads$/ }).click();
    await page.locator('[role=grid]').evaluate((el) => (el.scrollTop = el.scrollHeight));
    await openRename(page);
    await page.screenshot({ path: path.join(out, 'rename.png') });
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: /^監視$|^Watches$/ }).click();
    await page.getByRole('button', { name: /^設定$|^Settings$/ }).click();
    await page.waitForTimeout(300);
    await scrollToGroup(page, 'rules');
    await page.screenshot({ path: path.join(out, 'rules.png') });
    await scrollToGroup(page, 'ai');
    await page.getByRole('button', { name: /接続テスト|Test connection/ }).click();
    await page.getByTestId('ai-test-result').getByText(/接続できました|Connection works/).waitFor();
    await page.screenshot({ path: path.join(out, 'ai.png') });
    await page.getByRole('button', { name: /マイファイル|My Files/ }).click();
    await page.getByText(/^Backups$/).waitFor();
    await page.waitForTimeout(300);
    await page.screenshot({ path: path.join(out, 'my-files.png') });
    await page.getByRole('button', { name: /^設定$|^Settings$/ }).click();
    await page.waitForTimeout(300);
    await page.locator('main .scroll-thin').first().evaluate((el) => (el.scrollTop = 0));
    await page.screenshot({ path: path.join(out, 'settings.png') });
    await browser.close();
    return errors;
  }

  await shot('downloads');
  // context menu
  await page.locator('[role=row][aria-selected]').nth(2).click({ button: 'right' });
  await page.waitForSelector('[role=menu]');
  await shot('context-menu');
  await page.keyboard.press('Escape');
  // delete confirm
  await page.locator('[role=row][aria-selected]').nth(1).click();
  await page.keyboard.press('Delete');
  await page.waitForSelector('[role=dialog]');
  await shot('delete-confirm');
  await page.keyboard.press('Escape');
  // add dialog: input, results
  await page.getByRole('button', { name: /リンクを追加|Add links/ }).first().click();
  await shot('add-empty');
  await page.keyboard.press('Escape');
  await openAdd(page);
  await shot('add-results');
  await page.keyboard.press('Escape');
  // add dialog with link-list pages (existing marks, page error), destination change, watch dialog
  await openAddPages(page);
  await shot('add-pages');
  await page.locator('input[id$="-dir"]').fill('/mnt/nas/books');
  await page.waitForTimeout(700);
  await shot('add-pages-existing');
  await page.locator('input[id$="-dir"]').fill('/home/user/Downloads');
  await page.getByTestId('page-watch-tick').first().check();
  await page.locator('#add-watch-int').scrollIntoViewIfNeeded();
  await page.waitForTimeout(250);
  await shot('add-pages-watch-tick');
  await page.keyboard.press('Escape');
  // downloads: rename dialog with mixed statuses
  await page.locator('[role=grid]').evaluate((el) => (el.scrollTop = el.scrollHeight));
  await page.waitForTimeout(300);
  await openRename(page);
  await shot('rename');
  await page.keyboard.press('Escape');
  // downloads: AI states, menu, manual form
  await page.locator('main .scroll-thin, [role=grid]').first().evaluate((el) => (el.scrollTop = el.scrollHeight));
  await page.waitForTimeout(300);
  await shot('downloads-ai');
  await page.locator('[role=row]', { hasText: 'scan_0023_unreadable.zip' }).click({ button: 'right' });
  await page.waitForSelector('[role=menu]');
  await shot('ai-menu');
  await page.getByRole('menuitem', { name: /手動で確定|Resolve by hand/ }).click();
  await page.waitForSelector('[role=dialog]');
  await shot('ai-resolve');
  await page.keyboard.press('Escape');
  // watches
  await page.getByRole('button', { name: /^監視$|^Watches$/ }).click();
  await page.getByTestId('watch-card').first().waitFor();
  await shot('watches');
  await page.getByRole('button', { name: /監視を追加|Add watch/ }).first().click();
  await page.locator('#w-url').fill('https://scans.example.test/list/mixed');
  await page.locator('#w-int').fill('10');
  await shot('watch-dialog');
  await page.keyboard.press('Escape');
  // my files
  await page.getByRole('button', { name: /マイファイル|My Files/ }).click();
  await page.getByText(/^Backups$/).waitFor();
  await shot('files');
  await page.getByText(/^Videos$/).click();
  await page.waitForTimeout(900);
  await shot('files-paged');
  await page.locator('input[type=checkbox]').nth(2).check();
  await page.locator('input[type=checkbox]').nth(3).check();
  await page.getByRole('button', { name: /選択をダウンロード|Download selected/ }).click();
  await shot('files-dialog');
  await page.keyboard.press('Escape');
  // settings
  await page.getByRole('button', { name: /^設定$|^Settings$/ }).click();
  await page.waitForTimeout(200);
  await shot('settings');
  await page.locator('main .scroll-thin').first().evaluate((el) => (el.scrollTop = el.scrollHeight));
  await shot('settings-bottom');
  await scrollToGroup(page, 'existing');
  await shot('settings-existing');
  await scrollToGroup(page, 'rules');
  await shot('rules');
  // an invalid rule: inline validation
  await page.getByRole('button', { name: /ルールを追加|Add rule/ }).click();
  await page.locator('[data-testid=rule]').last().scrollIntoViewIfNeeded();
  await page.locator('[data-testid=rule]').last().locator('input[id^="rule-dest-"]').fill('books');
  await page.waitForTimeout(200);
  await shot('rules-invalid');
  await scrollToGroup(page, 'ai');
  await shot('ai');
  await page.getByRole('radio', { name: /OpenAI/ }).check();
  await scrollToGroup(page, 'ai');
  await shot('ai-openai');
  // login dialog via auth:required
  await page.evaluate(() => window.__mock.authRequired({ reason: 'session_expired', message: 'セッションの有効期限が切れました。もう一度ログインしてください。' }));
  await page.waitForSelector('[role=dialog]');
  await shot('login-expired');
  await browser.close();
  return errors;
}

(async () => {
  const all = [];
  if (mode === 'final') {
    all.push(...(await run('light', 'ja', { width: 1400, height: 900 }, 'final', 'final')));
  } else {
    for (const theme of ['light', 'dark'])
      for (const lang of ['ja', 'en'])
        for (const vp of [{ width: 900, height: 600 }, { width: 1400, height: 900 }]) {
          const tag = `${theme}-${lang}-${vp.width}`;
          const e = await run(theme, lang, vp, tag, 'matrix');
          if (e.length) console.log(tag, e);
          all.push(...e);
        }
  }
  console.log(all.length ? 'ERRORS:\n' + all.join('\n') : 'no console/page errors, no external requests');
})();
