// End-to-end flow against the mock backend: login -> add links -> progress -> pause/resume -> complete.
const { chromium } = require('playwright');
const BASE = process.env.BASE_URL || 'http://127.0.0.1:1420/';
const ok = (c, m) => { if (!c) throw new Error('FAIL: ' + m); console.log('ok  ', m); };

(async () => {
  const browser = await chromium.launch();
  const page = await (await browser.newContext({ viewport: { width: 1200, height: 800 } })).newPage();
  const errs = [];
  page.on('pageerror', (e) => errs.push(e.message));
  page.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  await page.goto(`${BASE}?empty=1&speed=25`);

  // login (2FA path)
  const dlg = page.getByRole('dialog');
  await dlg.waitFor();
  ok(await dlg.getByText('Rapidgator にログイン').isVisible(), 'login dialog shown on first launch');
  await page.fill('#login-email', 'user2fa@example.com');
  await page.fill('#login-pw', 'secret');
  await page.keyboard.press('Enter');
  await dlg.getByRole('alert').waitFor();
  ok((await dlg.getByRole('alert').textContent()).includes('2段階認証コード'), 'missing 2FA code error is shown as is');
  await page.fill('#login-code', '123456');
  await page.keyboard.press('Enter');
  await dlg.waitFor({ state: 'detached' });
  ok(await page.getByText('user2fa@example.com').first().isVisible(), 'header shows account after login');
  ok(await page.getByText('プレミアム').first().isVisible(), 'premium badge shown');
  ok(await page.getByText('ダウンロードはありません').isVisible(), 'empty state shown');

  // add links
  await page.getByRole('button', { name: 'リンクを追加' }).first().click();
  await page.fill('#add-text', [
    'https://rapidgator.net/file/aaa111/Trip.Video.part1.rar.html',
    'https://rapidgator.net/file/aaa112/Trip.Video.part2.rar.html',
    'https://rapidgator.net/file/deadfile9/Trip.Video.part3.rar.html',
  ].join('\n'));
  await page.keyboard.press('Control+Enter');
  await page.locator('[role=table] label').first().waitFor();
  const rows = page.locator('[role=table] label');
  ok((await rows.count()) === 3, 'three links checked');
  ok(await rows.nth(2).locator('input').isDisabled() && !(await rows.nth(2).locator('input').isChecked()), 'offline row is unchecked and disabled');
  ok((await page.getByLabel('パッケージ名').inputValue()) === 'Trip.Video', 'package name derived from the first file');
  ok((await page.getByText('2 / 3 件を選択').count()) === 1, 'totals show 2 of 3 selected');
  await page.getByRole('button', { name: 'ダウンロードに追加' }).click();
  await page.getByRole('dialog').waitFor({ state: 'detached' });
  await page.getByText('Trip.Video', { exact: false }).first().waitFor();
  ok(true, 'package added and listed');

  // progress
  const speed = () => page.locator('header').getByTitle('合計ダウンロード速度').textContent();
  await page.waitForFunction(() => /[1-9]/.test(document.querySelector('[title="合計ダウンロード速度"]')?.textContent || ''), null, { timeout: 8000 });
  ok(true, 'header total speed becomes non-zero while downloading: ' + (await speed()).trim());
  const pct = async () => Number((await page.locator('[role=row][aria-expanded] [role=progressbar]').first().getAttribute('aria-valuenow')));
  const p1 = await pct();
  await page.waitForTimeout(1200);
  const p2 = await pct();
  ok(p2 > p1 || p2 === 100, `progress advances (${p1}% -> ${p2}%)`);

  // pause via context menu, then resume
  await page.locator('[role=row][aria-expanded]').first().click({ button: 'right' });
  await page.getByRole('menuitem', { name: '一時停止' }).click();
  await page.waitForFunction(() => document.querySelectorAll('[role=row]').length > 0 && [...document.querySelectorAll('[role=row] .badge')].some((b) => b.textContent === '一時停止'), null, { timeout: 5000 });
  const frozen = await pct();
  await page.waitForTimeout(800);
  ok((await pct()) === frozen, `paused progress is frozen at ${frozen}%`);
  await page.locator('[role=row][aria-expanded]').first().click({ button: 'right' });
  await page.getByRole('menuitem', { name: '開始' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('[role=row] .badge')].some((b) => /ダウンロード中|解決中|待機中/.test(b.textContent)), null, { timeout: 5000 });
  ok(true, 'resumed');

  // completion + toast + extraction
  await page.getByText('のダウンロードが完了しました').waitFor({ timeout: 30000 });
  ok(true, 'completion toast shown');
  await page.waitForFunction(() => [...document.querySelectorAll('[role=row] .badge')].some((b) => /解凍済み/.test(b.textContent)), null, { timeout: 15000 });
  ok(true, 'extraction finished (解凍済み)');

  // clipboard event opens the dialog, second event appends
  await page.evaluate(() => window.__mock.emit('clipboard:links', { text: 'see https://rapidgator.net/file/clip001/Clip.One.zip.html' }));
  await page.locator('[role=table] label').first().waitFor();
  ok((await page.locator('[role=table] label').count()) === 1, 'clipboard:links opens dialog and checks automatically');
  await page.evaluate(() => window.__mock.emit('clipboard:links', { text: 'https://rapidgator.net/file/clip002/Clip.Two.zip.html' }));
  await page.waitForFunction(() => document.querySelectorAll('[role=table] label').length === 2);
  ok(true, 'second clipboard:links appended while open');
  await page.keyboard.press('Escape');
  ok((await page.getByRole('dialog').count()) === 0, 'Escape closes the dialog');

  // clear completed
  await page.getByRole('button', { name: '完了分をクリア' }).click();
  await page.getByText('ダウンロードはありません').waitFor();
  ok(true, 'clear completed empties the list');

  // speed limit toggle + settings + language
  await page.getByRole('switch').click();
  await page.waitForFunction(() => document.querySelector('[role=switch]')?.getAttribute('aria-checked') === 'true');
  ok(true, 'speed limit toggled from the header');
  await page.getByRole('button', { name: '設定', exact: true }).click();
  await page.fill('#s-max', '5');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await page.getByText('設定を保存しました').waitFor();
  ok(true, 'settings saved');
  await page.getByLabel('English').check();
  await page.getByRole('button', { name: 'Downloads' }).waitFor();
  ok(true, 'language switches to English immediately');
  await page.getByRole('button', { name: 'Log out' }).click();
  await page.getByRole('dialog').waitFor();
  ok(true, 'logout reopens the login dialog');

  console.log(errs.length ? 'console errors:\n' + errs.join('\n') : 'no console errors');
  await browser.close();
  if (errs.length) process.exit(1);
})().catch((e) => { console.error(e); process.exit(1); });
