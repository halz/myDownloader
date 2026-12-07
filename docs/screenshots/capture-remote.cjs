// Screenshots of the remote control UI against the mock backend.
// usage: node docs/screenshots/capture-remote.cjs <outDir> [final]
//   matrix (default): light and dark of every view into <outDir>
//   final: light only, written as remote.png, remote-settings.png, remote-pairing.png and android.png
const { chromium } = require('playwright');
const path = require('path');
const fs = require('fs');

const BASE = process.env.BASE_URL || 'http://127.0.0.1:1420/';
const out = process.argv[2];
const final = process.argv[3] === 'final';
fs.mkdirSync(out, { recursive: true });
const STUDY = 'k3m7q2xw5t4bnv6dpc2fhr7jya';

async function desktop(browser, theme) {
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 800 }, colorScheme: theme, deviceScaleFactor: final ? 2 : 1 });
  const page = await ctx.newPage();
  const errs = [];
  page.on('pageerror', (e) => errs.push(e.message));
  page.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  page.on('request', (r) => { if (!r.url().startsWith(BASE) && !r.url().startsWith('data:')) errs.push('external request: ' + r.url()); });
  const name = (n) => path.join(out, final ? n : `${theme}-${n}`);
  await page.goto(`${BASE}?loggedin=1&speed=0.5&watchtimer=0`);
  await page.getByTestId('target-switcher').waitFor();
  await page.waitForTimeout(600);

  // operating a remote PC, switcher open
  await page.getByTestId('target-switcher').click();
  await page.getByTestId(`host-${STUDY}`).click();
  await page.getByTestId('remote-banner').waitFor();
  await page.getByText('白紙の航海日誌 全3巻').first().waitFor();
  await page.waitForTimeout(700);
  await page.getByTestId('target-switcher').click();
  await page.waitForTimeout(200);
  await page.screenshot({ path: name('remote.png') });
  await page.keyboard.press('Escape');
  await page.mouse.click(700, 600);

  // settings of the remote PC: denied controls
  await page.getByRole('button', { name: '設定', exact: true }).click();
  await page.waitForTimeout(300);
  await page.screenshot({ path: name('remote-denied.png') });

  // this PC's settings: the remote control group
  await page.getByTestId('target-switcher').click();
  await page.getByRole('menuitemradio', { name: /この PC/ }).click();
  await page.locator('#remote').waitFor();
  await page.locator('main .scroll-thin').first().evaluate((el) => {
    const g = document.getElementById('remote');
    el.scrollTop += g.getBoundingClientRect().top - el.getBoundingClientRect().top - 8;
  });
  await page.waitForTimeout(300);
  await page.screenshot({ path: name('remote-settings.png') });
  await page.locator('main .scroll-thin').first().evaluate((el) => {
    const g = document.getElementById('remote-devices');
    el.scrollTop += g.getBoundingClientRect().top - el.getBoundingClientRect().top - 8;
  });
  await page.waitForTimeout(200);
  await page.screenshot({ path: name('remote-devices.png') });

  // pairing dialog
  await page.getByTestId('add-device').click();
  await page.getByTestId('pair-qr').locator('svg').waitFor();
  await page.waitForTimeout(1100);
  await page.screenshot({ path: name('remote-pairing.png') });
  await page.evaluate(() => window.__mock.pairDevice('タブレット (居間)'));
  await page.getByRole('dialog').waitFor({ state: 'detached' });
  await page.waitForTimeout(300);
  await page.screenshot({ path: name('remote-paired.png') });

  // offline PC, add-only PC, add dialog with destination PC
  await page.getByRole('button', { name: 'ダウンロード', exact: true }).click();
  await page.getByTestId('target-switcher').click();
  await page.getByTestId('host-p6d2rzh4v7ycw3nfq5mjb2ktxa').click();
  await page.getByTestId('offline-panel').waitFor();
  await page.waitForTimeout(300);
  await page.screenshot({ path: name('remote-offline.png') });
  await page.getByTestId('target-switcher').click();
  await page.getByTestId('host-w5n3tyc7jh2mvq6xb4kdp2fzra').click();
  await page.getByTestId('addonly-view').waitFor();
  await page.waitForTimeout(300);
  await page.screenshot({ path: name('remote-addonly.png') });
  await page.getByTestId('target-switcher').click();
  await page.getByRole('menuitemradio', { name: /この PC/ }).click();
  await page.getByRole('button', { name: 'リンクを追加' }).first().click();
  await page.getByTestId('dest-pc').selectOption(STUDY);
  await page.getByTestId('simple-text').fill('https://rapidgator.net/file/rm01abc/Moon.Ledger.Vol1.zip.html');
  await page.waitForTimeout(400);
  await page.screenshot({ path: name('remote-add-dest.png') });
  await ctx.close();
  return errs;
}

async function mobile(browser, theme) {
  const ctx = await browser.newContext({ viewport: { width: 412, height: 915 }, colorScheme: theme, deviceScaleFactor: final ? 2 : 1, isMobile: true, hasTouch: true });
  const page = await ctx.newPage();
  const errs = [];
  page.on('pageerror', (e) => errs.push(e.message));
  page.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  const name = (n) => path.join(out, final ? n : `${theme}-${n}`);
  await page.goto(`${BASE}?platform=android&lang=ja&speed=0.5&watchtimer=0`);
  await page.getByTestId('first-run').waitFor();
  await page.waitForTimeout(300);
  await page.screenshot({ path: name('android-first-run.png') });
  await ctx.close();

  const ctx2 = await browser.newContext({ viewport: { width: 412, height: 915 }, colorScheme: theme, deviceScaleFactor: final ? 2 : 1, isMobile: true, hasTouch: true });
  const p = await ctx2.newPage();
  p.on('pageerror', (e) => errs.push(e.message));
  p.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  await p.goto(`${BASE}?platform=android&hosts=1&lang=ja&speed=0.5&watchtimer=0`);
  await p.getByTestId('m-fab').waitFor();
  await p.getByText('白紙の航海日誌 全3巻').waitFor();
  await p.waitForTimeout(800);
  await p.screenshot({ path: name('android.png') });
  await p.getByTestId('target-switcher').click();
  await p.waitForTimeout(200);
  await p.screenshot({ path: name('android-switcher.png') });
  await p.keyboard.press('Escape');
  await p.mouse.click(300, 700);
  await p.evaluate(() => window.__mock.emit('share:received', { text: '読みたい本 https://rapidgator.net/file/sh01abc/Shared.Story.zip.html' }));
  await p.getByTestId('simple-text').waitFor();
  await p.waitForTimeout(400);
  await p.screenshot({ path: name('android-share.png') });
  await p.keyboard.press('Escape');
  await p.getByRole('button', { name: '設定' }).click();
  await p.waitForTimeout(400);
  await p.screenshot({ path: name('android-settings.png') });
  await ctx2.close();
  return errs;
}

(async () => {
  const browser = await chromium.launch();
  const errs = [];
  for (const theme of final ? ['light'] : ['light', 'dark']) {
    errs.push(...(await desktop(browser, theme)));
    errs.push(...(await mobile(browser, theme)));
  }
  await browser.close();
  console.log(errs.length ? 'errors:\n' + errs.join('\n') : 'no errors');
  if (errs.length) process.exit(1);
})().catch((e) => { console.error(e); process.exit(1); });
