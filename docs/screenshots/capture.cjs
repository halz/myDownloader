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
  await page.goto(`${BASE}?loggedin=1&lang=${lang}&speed=0.5`);
  await page.waitForSelector('[role=row]');
  await page.waitForTimeout(900);

  if (which === 'final') {
    await shot('placeholder').catch(() => {});
    fs.rmSync(path.join(out, `${tag}-placeholder.png`), { force: true });
    await page.locator('[role=row][aria-selected]').nth(1).click();
    await page.waitForTimeout(300);
    await page.screenshot({ path: path.join(out, 'downloads.png') });
    await openAdd(page);
    await page.screenshot({ path: path.join(out, 'add-links.png') });
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: /マイファイル|My Files/ }).click();
    await page.getByText(/^Backups$/).waitFor();
    await page.waitForTimeout(300);
    await page.screenshot({ path: path.join(out, 'my-files.png') });
    await page.getByRole('button', { name: /^設定$|^Settings$/ }).click();
    await page.waitForTimeout(300);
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
