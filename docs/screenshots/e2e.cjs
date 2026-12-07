// End-to-end flow against the mock backend: login -> add links -> progress -> pause/resume -> complete,
// then remote control: switching PCs, denied controls, offline/addOnly PCs, pairing, revoke, extension, Android layout.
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
  ok((await page.getByLabel('パッケージ名', { exact: true }).inputValue()) === 'Trip.Video', 'package name derived from the first file');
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
  ok((await page.evaluate(() => window.__mock.callLog.filter((c) => c.cmd === 'check_links').pop().args.readPages)) === false, 'clipboard text is checked with readPages: false');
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

  // ---- second session: seeded data (API hold, failed -> start, unverified mark, opening folders)
  const page2 = await (await browser.newContext({ viewport: { width: 1200, height: 800 } })).newPage();
  page2.on('pageerror', (e) => errs.push(e.message));
  page2.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  await page2.goto(`${BASE}?loggedin=1&speed=1`);
  await page2.waitForSelector('[role=row]');
  const row = (name) => page2.locator('[role=row]', { hasText: name }).first();

  // unverified mark: text, tooltip; a verified file has none
  const unv = row('Holiday.Footage.2024.part05.rar');
  await unv.getByText('未検証').waitFor({ timeout: 5000 });
  ok(await unv.getByText('未検証').isVisible(), '未検証 mark shown on a completed file that was not verified');
  ok((await unv.getByText('未検証').getAttribute('title')).includes('MD5'), '未検証 tooltip explains the MD5 check');
  ok((await row('01 - Opening.flac').getByText('未検証').count()) === 0, 'a verified file has no 未検証 mark');
  ok(await row('01 - Opening.flac').locator('[title*="MD5"]').count() === 1, 'a verified file shows a quiet check with a tooltip');

  // 開始 on a failed item re-queues it
  const failed = row('03 - Finale.flac');
  ok(await failed.getByText('失敗', { exact: true }).isVisible(), 'seed has a failed item');
  await failed.click({ button: 'right' });
  const startItem = page2.getByRole('menuitem', { name: '開始' });
  ok(await startItem.isEnabled(), '開始 is enabled for a failed item');
  ok(await page2.getByRole('menuitem', { name: '再試行' }).isEnabled(), '再試行 is still offered for a failed item');
  await startItem.click();
  await page2.waitForFunction(() => {
    const r = [...document.querySelectorAll('[role=row]')].find((x) => x.textContent.includes('03 - Finale.flac'));
    return r && !r.textContent.includes('失敗');
  }, null, { timeout: 5000 });
  ok(true, '開始 re-queued the failed item (no longer 失敗)');
  await row('01 - Opening.flac').click({ button: 'right' });
  ok(!(await page2.getByRole('menuitem', { name: '開始' }).isEnabled()), '開始 is disabled for a completed item');
  await page2.keyboard.press('Escape');

  // opening folders goes through the backend commands
  await row('Holiday.Footage.2024.part01.rar').click({ button: 'right' });
  await page2.getByRole('menuitem', { name: 'フォルダを開く' }).click();
  await page2.waitForFunction(() => window.__mock.opened.length > 0);
  const op = await page2.evaluate(() => window.__mock.opened.slice());
  ok(op[0].kind === 'reveal' && op[0].path.endsWith('part01.rar.part'), 'reveal_item used for an item: ' + op[0].path);
  await row('Music.Collection.FLAC').click({ button: 'right' });
  await page2.getByRole('menuitem', { name: 'フォルダを開く' }).click();
  await page2.waitForFunction(() => window.__mock.opened.length > 1);
  ok((await page2.evaluate(() => window.__mock.opened[1].kind)) === 'open', 'open_package_dir used for a package');

  // API hold banner
  const banner = page2.getByTestId('api-hold');
  ok((await banner.count()) === 0, 'no banner while the API is available');
  await page2.evaluate(() => window.__mock.apiHold({ seconds: 60 }));
  await banner.waitFor();
  ok((await banner.textContent()).includes('タイムアウト'), 'banner shows the error text');
  const next = page2.getByTestId('api-hold-next');
  const t1 = await next.textContent();
  await page2.waitForTimeout(2300);
  const t2 = await next.textContent();
  ok(t1 !== t2 && /あと \d+:\d\d/.test(t2), `countdown runs (${t1.trim()} -> ${t2.trim()})`);
  await banner.getByRole('button', { name: '今すぐ再試行' }).click();
  await banner.waitFor({ state: 'detached' });
  ok(true, '今すぐ再試行 clears the banner');
  await page2.evaluate(() => window.__mock.apiHold({ seconds: 2 }));
  await banner.waitFor();
  await banner.waitFor({ state: 'detached', timeout: 6000 });
  ok(true, 'banner clears by itself when the hold ends');
  await page2.evaluate(() => window.__mock.apiHold({ seconds: null }));
  await banner.waitFor();
  ok((await banner.textContent()).includes('自動再試行の予定はありません'), 'banner copes with no scheduled retry');
  await page2.getByRole('button', { name: 'すべて開始' }).click();
  await banner.waitFor({ state: 'detached' });
  ok(true, 'すべて開始 lifts the hold');
  await page2.goto(`${BASE}?loggedin=1&lang=en&apihold=1`);
  await banner.waitFor();
  ok((await banner.textContent()).includes('Retry now') && (await banner.textContent()).includes('Next automatic attempt'), 'banner is localised in English and loaded at startup');


  // ======================================================================
  // New features: AI settings, folder rules, watches, add-links with pages, AI states
  // ======================================================================
  const page3 = await (await browser.newContext({ viewport: { width: 1200, height: 1500 } })).newPage();
  page3.on('pageerror', (e) => errs.push(e.message));
  page3.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  await page3.goto(`${BASE}?loggedin=1&speed=25&watchtimer=0`);
  await page3.waitForSelector('[role=row]');
  const toastText = () => page3.locator('[role=status][aria-live=polite]').first().textContent();
  const save3 = async () => {
    await page3.getByRole('button', { name: '保存', exact: true }).click();
    await page3.getByText('設定を保存しました').waitFor();
  };

  // ---- AI settings: key status, connection test (failure / success), template preview
  await page3.getByRole('button', { name: '設定', exact: true }).click();
  const keyStatus = page3.getByTestId('ai-key-status');
  await keyStatus.getByText('未設定').waitFor();
  ok(true, 'AI key shows 未設定 at first');
  const testBtn = page3.getByRole('button', { name: '接続テスト' });
  const result = page3.getByTestId('ai-test-result');
  await testBtn.click();
  await result.getByText('401', { exact: false }).waitFor();
  ok((await result.textContent()).includes('失敗'), '接続テスト without a key shows the provider error: ' + (await result.textContent()).trim());
  await page3.getByPlaceholder('API キーを貼り付け').fill('sk-ant-secret-123');
  await page3.getByRole('button', { name: 'キーを保存' }).click();
  await keyStatus.getByText('保存済み').waitFor();
  ok((await page3.getByPlaceholder('置き換えるキーを貼り付け').inputValue()) === '', 'key input is cleared after saving');
  ok(!(await page3.content()).includes('sk-ant-secret-123'), 'the saved key is nowhere in the page');
  await testBtn.click();
  await result.getByText('接続できました').waitFor();
  ok(true, '接続テスト succeeds with a key');
  // test uses the saved settings: a changed model is saved first, then tested
  await page3.getByLabel('Claude のモデル').fill('gpt-not-claude');
  ok((await page3.getByTestId('settings-status').textContent()).includes('未保存'), 'edit shows unsaved changes');
  await testBtn.click();
  await result.getByText('404', { exact: false }).waitFor();
  ok((await page3.getByTestId('settings-status').textContent()).trim() === '', '接続テスト saved the draft before testing');
  await page3.getByRole('button', { name: 'claude-haiku-5-5' }).click();
  await testBtn.click();
  await result.getByText('接続できました').waitFor();
  ok(true, 'model suggestion button fills the model and the test passes');
  await page3.getByRole('button', { name: 'claude-sonnet-5-5' }).click();
  // OpenAI-compatible presets
  await page3.getByRole('radio', { name: 'OpenAI 互換' }).check();
  await page3.getByLabel('接続先のプリセット').selectOption({ label: 'LM Studio (ローカル)' });
  ok((await page3.getByLabel('ベース URL').inputValue()) === 'http://localhost:1234/v1', 'LM Studio preset fills the base URL');
  await page3.getByLabel('接続先のプリセット').selectOption({ label: 'Ollama (ローカル)' });
  ok((await page3.getByLabel('ベース URL').inputValue()) === 'http://localhost:11434/v1', 'Ollama preset fills the base URL');
  await page3.getByLabel('ベース URL').fill('http://bad.example/v1');
  ok((await page3.getByLabel('接続先のプリセット').inputValue()) === 'custom', 'typing a custom URL switches the preset to カスタム');
  await testBtn.click();
  await result.getByText('connection refused', { exact: false }).waitFor();
  ok(true, '接続テスト failure shows the endpoint error');
  ok(await keyStatus.getByText('未設定').isVisible(), 'the OpenAI-compatible key is tracked separately (未設定)');
  await page3.getByLabel('接続先のプリセット').selectOption({ label: 'Ollama (ローカル)' });
  await page3.getByRole('radio', { name: 'Claude API' }).check();
  // template preview
  const tpl = page3.getByLabel('ファイル名のテンプレート');
  await tpl.fill('{title}_{volume2}');
  ok((await page3.getByTestId('ai-preview-vol').textContent()).trim() === '星降る図書館の司書_03.zip', 'template preview with volume: ' + (await page3.getByTestId('ai-preview-vol').textContent()).trim());
  await page3.getByLabel('巻なしのテンプレート').fill('{title} ({author})');
  ok((await page3.getByTestId('ai-preview-novol').textContent()).trim() === '星降る図書館の司書 (架空 太郎).zip', 'template preview without volume');
  await tpl.fill('{title} {oops}');
  await page3.getByText('不明なプレースホルダ {oops}').waitFor();
  ok(await page3.getByRole('button', { name: '保存', exact: true }).isDisabled(), 'unknown placeholder blocks saving');
  await page3.locator('input[id$="-stage"]').fill('relative/dir');
  await page3.getByText('絶対パスか ~/ で始まるパスで指定してください').first().waitFor();
  await page3.locator('input[id$="-stage"]').fill('~/Downloads/AI未処理');
  ok((await page3.getByText('絶対パスか ~/ で始まるパスで指定してください').count()) === 0, 'a ~/ staging folder is accepted');
  await page3.locator('input[id$="-stage"]').fill('/home/user/Downloads/AI未処理');
  await tpl.fill('[{publisher}] {title} 第{volume2}巻');
  await page3.getByLabel('巻なしのテンプレート').fill('[{publisher}] {title}');
  ok(!(await page3.getByTestId('settings-status').textContent()).includes('誤り') && (await page3.getByRole('button', { name: '保存', exact: true }).isEnabled()), 'fixing the entries clears the errors and re-enables 保存');

  // ---- folder rules: build a two-condition rule, validate, reorder, save, backend rejection
  const rules = page3.getByTestId('rule');
  ok((await rules.count()) === 3, 'seeded rules listed');
  await page3.getByRole('button', { name: 'ルールを追加' }).click();
  ok((await rules.count()) === 4, 'rule added');
  const r4 = rules.nth(3);
  await page3.getByText('ルール名を入力してください').waitFor();
  await page3.getByLabel('ルール名 4').fill('新着 (月影)');
  await page3.getByText('値を入力してください').waitFor();
  ok(await page3.getByRole('button', { name: '保存', exact: true }).isDisabled(), 'empty condition value blocks saving');
  await page3.getByLabel('値 4.1').fill('月影');
  await r4.getByRole('button', { name: '条件を追加' }).click();
  await page3.getByLabel('項目 4.2').selectOption('extension');
  await page3.getByLabel('比較 4.2').selectOption('regex');
  await page3.getByLabel('値 4.2').fill('(?i)^(zip|cbz)$');
  ok((await r4.textContent()).includes('先読み・後読み・後方参照は使えません'), 'the supported-syntax note is shown for a regex condition');
  ok(!(await r4.textContent()).includes('正規表現が正しくありません') && (await page3.getByLabel('値 4.2').getAttribute('aria-invalid')) === 'false', 'a (?i) pattern is accepted by the UI');
  await page3.getByLabel('値 4.2').fill('(zip');
  ok((await page3.getByLabel('値 4.2').getAttribute('aria-invalid')) === 'false' && (await page3.getByRole('button', { name: '保存', exact: true }).isDisabled()) === true, 'the UI does not judge regex syntax (blocked only by the other empty fields)');
  await page3.getByLabel('値 4.2').fill('^(?=zip)(zip|cbz)$');
  await r4.locator('input[id^="rule-dest-"]').fill('books/{title}');
  await page3.getByText('絶対パスか ~/ で始まるパスで指定してください (相対パスは使えません)').waitFor();
  await r4.locator('input[id^="rule-dest-"]').fill('~/books/{title}');
  ok((await r4.getByText('絶対パスか ~/').count()) === 0, 'a ~/ rule destination is accepted');
  await r4.locator('input[id^="rule-dest-"]').fill('/mnt/nas/books/{titel}');
  await page3.getByText('不明なプレースホルダ {titel}').waitFor();
  await r4.locator('input[id^="rule-dest-"]').fill('/mnt/nas/books/{title}/新着');
  ok(await page3.getByRole('button', { name: '保存', exact: true }).isEnabled(), 'a complete two-condition rule can be saved');
  ok((await r4.getByTestId('condition').count()) === 2, 'rule has two conditions');
  await page3.getByLabel('項目 4.1').selectOption('author');
  ok((await r4.textContent()).includes('AI の処理後でないと分からない'), 'AI-only field shows the "after AI" note');
  await page3.getByLabel('項目 4.1').selectOption('workTitle');
  // a lookahead passes the UI but the backend rejects it: shown next to the rule it names
  await page3.getByRole('button', { name: '保存', exact: true }).click();
  const be = r4.getByTestId('rule-backend-error');
  await be.waitFor();
  ok((await be.textContent()).includes('look-around'), 'the backend rejection of a lookahead is shown next to rule 4: ' + (await be.textContent()).trim());
  ok((await rules.getByTestId('rule-backend-error').count()) === 1, 'and only next to that rule');
  await page3.getByLabel('値 4.2').fill('(?i)^(zip|cbz)$');
  ok((await rules.getByTestId('rule-backend-error').count()) === 0, 'editing the rules clears the stale rejection text');
  // reorder
  const names = async () => rules.evaluateAll((els) => els.map((e) => e.querySelector('input[type=text], input:not([type])').value));
  await page3.getByRole('button', { name: '上へ 4' }).click();
  ok(JSON.stringify(await names()) === JSON.stringify(['図書館シリーズ', 'ダミー書房 (zip)', '新着 (月影)', '巻数つきの出所不明']), 'rule moved up by one: ' + (await names()).join(' | '));
  await page3.getByRole('button', { name: '上へ 3' }).click();
  ok(JSON.stringify(await names()) === JSON.stringify(['図書館シリーズ', '新着 (月影)', 'ダミー書房 (zip)', '巻数つきの出所不明']), 'and up again: ' + (await names()).join(' | '));
  await page3.getByRole('button', { name: '下へ 1' }).click();
  ok((await names())[0] === '新着 (月影)' && (await names())[1] === '図書館シリーズ', 'moving the first rule down swaps it with the second');
  await page3.getByRole('button', { name: '上へ 2' }).click();
  await page3.getByLabel('有効 2').uncheck();
  // backend rejection is shown as is, nothing saved
  await page3.evaluate(() => window.__mock.rejectNextSave('Folder rule "新着 (月影)": cannot create the folder'));
  await page3.getByRole('button', { name: '保存', exact: true }).click();
  await page3.getByTestId('settings-status').getByText('保存できませんでした', { exact: false }).waitFor();
  ok((await page3.getByTestId('settings-status').textContent()).includes('cannot create the folder'), 'set_settings rejection text is shown inline');
  ok((await rules.filter({ has: page3.getByTestId('rule-backend-error') }).count()) === 1, 'and next to the rule it names');
  ok(await page3.getByRole('button', { name: '保存', exact: true }).isEnabled(), 'draft is kept after a rejection');
  await save3();
  await page3.getByRole('button', { name: 'ダウンロード', exact: true }).click();
  await page3.getByRole('button', { name: '設定', exact: true }).click();
  ok((await names())[0] === '図書館シリーズ' && (await names())[1] === '新着 (月影)' && !(await page3.getByLabel('有効 2').isChecked()), 'rules persisted in order with their enabled flag');

  // ---- watches
  await page3.getByRole('button', { name: '監視', exact: true }).click();
  const cards = page3.getByTestId('watch-card');
  await cards.first().waitFor();
  ok((await cards.count()) === 3, 'three seeded watches listed');
  ok((await cards.nth(1).getByRole('alert').textContent()).includes('HTTP 503'), 'erroring watch shows its error text');
  ok(await cards.nth(1).getByText('エラー', { exact: true }).isVisible(), 'error state is a text badge, not just colour');
  ok(await cards.nth(2).getByText('無効', { exact: true }).isVisible(), 'disabled watch is labelled 無効');
  const checkBtn = (i) => cards.nth(i).getByRole('button', { name: '今すぐ確認' });
  ok(await cards.nth(2).getByRole('button', { name: /今すぐ確認/ }).isDisabled(), '今すぐ確認 is disabled for a switched-off watch');
  ok((await cards.nth(2).locator('span[title]:has(button)').getAttribute('title')).includes('オフの監視は確認できません'), 'with a tooltip explaining why');
  const checksBeforeDisabled = await page3.evaluate(() => window.__mock.calls.check_watch_now ?? 0);
  await cards.nth(2).getByRole('button', { name: /今すぐ確認/ }).click({ force: true, trial: false }).catch(() => {});
  ok((await page3.evaluate(() => window.__mock.calls.check_watch_now ?? 0)) === checksBeforeDisabled, 'clicking it does not call check_watch_now');
  ok(await checkBtn(0).isEnabled(), '今すぐ確認 stays enabled for a switched-on watch');
  ok((await cards.nth(0).getByTestId('watch-skipped').textContent()).includes('2 件') && (await cards.nth(0).getByTestId('watch-skipped').textContent()).includes('判定し直'), 'the skipped count (2) is shown with its explanation');
  ok((await cards.nth(0).getByTestId('watch-counts').textContent()).includes('見送り 2'), 'and in the counts');
  ok((await cards.nth(1).getByTestId('watch-skipped').count()) === 0, 'a watch with nothing held back shows no note');
  await cards.nth(2).getByRole('switch').check();
  await cards.nth(2).getByText('監視中').waitFor();
  ok(await checkBtn(2).isEnabled(), 'enabling a watch enables 今すぐ確認');
  ok(true, 'enabling a watch updates its status');
  await page3.getByRole('button', { name: '監視を追加' }).first().click();
  const wdlg = page3.getByRole('dialog');
  // a page that cannot be read: the backend rejects, the dialog stays open with the error, nothing is added
  await wdlg.locator('#w-url').fill('https://scans.example.test/list/broken');
  await wdlg.getByRole('button', { name: '追加', exact: true }).click();
  await wdlg.getByRole('alert').getByText('HTTP 503', { exact: false }).waitFor();
  ok((await page3.getByRole('dialog').count()) === 1 && (await cards.count()) === 3, 'add_watch on an unreadable page shows the error, keeps the dialog open and adds nothing');
  ok((await page3.evaluate(() => window.__mock.watches().length)) === 3, 'the backend created no watch');
  await wdlg.locator('#w-url').fill('https://scans.example.test/list/mixed');
  await wdlg.locator('#w-int-unit').selectOption('min');
  await wdlg.locator('#w-int').fill('10');
  await wdlg.getByText('15 分以上にしてください').waitFor();
  ok((await wdlg.getByText('15 分〜366 日').count()) === 1, 'the 15 minute to 366 day range is explained');
  await wdlg.getByRole('button', { name: '追加', exact: true }).click();
  ok((await page3.getByRole('dialog').count()) === 1, 'interval below the minimum does not submit');
  await wdlg.locator('#w-int').fill('30');
  await wdlg.getByLabel('既にあるリンクもダウンロード').check();
  await wdlg.getByRole('button', { name: '追加', exact: true }).click();
  await page3.getByRole('dialog').waitFor({ state: 'detached' });
  await page3.getByText('監視を追加しました。3 件をダウンロードに追加しました').first().waitFor();
  ok((await page3.getByText('に新しいリンク 3 件を追加しました').count()) === 0, 'adding a watch toasts once: no watches:added event for its own first check');
  ok(true, 'adding a watch with 既にあるリンクもダウンロード queues the links and toasts');
  ok((await cards.count()) === 4 && (await cards.nth(3).textContent()).includes('30 分ごと'), 'new watch listed with its interval');
  // edit
  await cards.nth(3).getByRole('button', { name: '編集' }).click();
  ok((await wdlg.locator('#w-url').getAttribute('readonly')) !== null, 'URL is read-only when editing');
  ok((await wdlg.locator('#w-int-unit').inputValue()) === 'min', 'editing a 30 minute watch opens with the unit 分');
  await wdlg.locator('#w-int').fill('5');
  await wdlg.getByText('15 分以上にしてください').waitFor();
  await wdlg.locator('#w-int').fill('120');
  await wdlg.getByRole('button', { name: '保存', exact: true }).click();
  await page3.getByRole('dialog').waitFor({ state: 'detached' });
  await cards.nth(3).getByText('2 時間ごと').waitFor();
  ok(true, 'editing a watch changes its interval');
  // check now, and a watch that finds additions by itself
  await page3.evaluate(() => window.__mock.pageGrow(4));
  await cards.nth(3).getByRole('button', { name: '今すぐ確認' }).click();
  await cards.nth(3).getByText('掲載 4 / 追加 4').waitFor();
  ok(true, '今すぐ確認 finds the new link (掲載 4 / 追加 4)');
  await page3.evaluate(() => window.__mock.watchFound(4, 1));
  await cards.nth(3).getByText('掲載 5 / 追加 5').waitFor();
  ok(true, 'watches:changed refreshes the card when a watch finds an addition');
  // delete with confirmation
  await cards.nth(3).getByRole('button', { name: '削除' }).click();
  const cdlg = page3.getByRole('dialog');
  ok((await cdlg.textContent()).includes('すでにダウンロードに追加されたファイルは残ります'), 'removal confirmation says queued downloads are kept');
  await page3.keyboard.press('Escape');
  ok((await cards.count()) === 4, 'Escape cancels the removal');
  await cards.nth(3).getByRole('button', { name: '削除' }).click();
  await cdlg.getByRole('button', { name: '削除' }).click();
  await page3.waitForFunction(() => document.querySelectorAll('[data-testid=watch-card]').length === 3);
  ok((await page3.evaluate(() => window.__mock.packages().some((p) => p.name === '新着スキャン'))) === true, 'removing the watch keeps its queued downloads');

  // ---- add-links dialog with page URLs
  await page3.getByRole('button', { name: 'ダウンロード', exact: true }).click();
  await page3.getByRole('button', { name: 'リンクを追加' }).first().click();
  await page3.fill('#add-text', 'https://scans.example.test/list/hoshifuru\nhttps://scans.example.test/list/broken');
  await page3.keyboard.press('Control+Enter');
  await page3.locator('[role=table] label').first().waitFor();
  const adlg = page3.getByRole('dialog');
  const addRows = page3.locator('[role=table] label');
  const totals = () => adlg.locator('span.mr-auto.tnum').textContent();
  const destInput = adlg.locator('input[id$="-dir"]');
  const marks = () => page3.locator('[role=table] .badge', { hasText: '既存' }).count();
  const pagesList = page3.getByRole('list', { name: '読み込んだページ' });
  ok((await pagesList.locator('li').count()) === 2, 'both pages are listed above the table');
  ok((await pagesList.textContent()).includes('5 件のリンク'), 'page shows its link count');
  ok((await pagesList.getByText('HTTP 503', { exact: false }).count()) === 1, 'erroring page shows its error text');
  ok((await addRows.count()) === 5, 'five links from the readable page');
  ok((await addRows.first().textContent()).includes('既存'), 'the link that exists locally carries the 既存 mark');
  ok(!(await addRows.first().locator('input').isChecked()), 'existing row starts unchecked (skipExisting)');
  ok((await totals()).includes('4 / 5'), 'totals: 4 of 5 selected: ' + (await totals()).trim());
  ok((await page3.getByLabel('パッケージ名', { exact: true }).inputValue()) === '星降る図書館の司書', 'package name prefilled from the page clean title');
  ok((await addRows.first().textContent()).includes('星降る図書館の司書'), 'rows show where the link came from');
  const checksBefore = await page3.evaluate(() => window.__mock.calls.check_links);
  await destInput.fill('/mnt/nas/books');
  await page3.waitForFunction(() => document.querySelectorAll('[role=table] .badge').length > 0 && [...document.querySelectorAll('[role=table] .badge')].filter((b) => b.textContent.includes('既存')).length === 3);
  ok((await totals()).includes('2 / 5'), 'new destination: three existing, 2 of 5 selected');
  ok((await page3.evaluate(() => window.__mock.calls.check_links)) === checksBefore, 'changing the destination did not call check_links');
  ok((await page3.evaluate(() => window.__mock.calls.find_existing)) >= 1, 'it called find_existing instead');
  await destInput.fill('/home/user/Videos/Archive');
  await page3.waitForFunction(() => [...document.querySelectorAll('[role=table] .badge')].filter((b) => b.textContent.includes('既存')).length === 0);
  ok((await totals()).includes('5 / 5'), 'a folder with nothing: marks cleared and rows selected again');
  await destInput.fill('/home/user/Downloads');
  await page3.waitForFunction(() => [...document.querySelectorAll('[role=table] .badge')].filter((b) => b.textContent.includes('既存')).length === 1);
  ok((await totals()).includes('4 / 5'), 'back to the default folder: one existing again');
  await addRows.first().locator('input').check();
  ok((await totals()).includes('5 / 5'), 'an existing row can be ticked by hand');
  await destInput.fill('/mnt/nas/books');
  await page3.waitForFunction(() => [...document.querySelectorAll('[role=table] .badge')].filter((b) => b.textContent.includes('既存')).length === 3);
  ok((await addRows.first().locator('input').isChecked()) && (await totals()).includes('3 / 5'), 'a hand-made choice survives a destination change');
  await destInput.fill('/home/user/Downloads');
  await page3.waitForFunction(() => [...document.querySelectorAll('[role=table] .badge')].filter((b) => b.textContent.includes('既存')).length === 1);
  await addRows.first().locator('input').uncheck();
  // page cards: a checkbox instead of the old button; an already watched page says so
  ok((await pagesList.getByRole('button', { name: 'このページを監視' }).count()) === 0, 'the page cards have no "このページを監視" button any more');
  ok((await pagesList.getByTestId('page-watching').count()) >= 1, 'a page that is already watched shows 監視中 instead of the checkbox');
  // add
  await page3.getByRole('button', { name: 'ダウンロードに追加' }).click();
  await page3.getByRole('dialog').waitFor({ state: 'detached' });
  const pkgRow = page3.locator('[role=row][aria-expanded]', { hasText: '星降る図書館の司書(4)' });
  await pkgRow.first().waitFor();
  ok(true, 'only the four selected links were added (package of 4)');

  // ---- AI states on the downloads screen
  const sawStates = new Set();
  // the first new item is seen waiting, then working, then finished (renamed)
  const first = page3.locator('[role=row]', { hasText: '星降る図書館の司書 02 Raw.zip' });
  await first.locator('[data-ai-state=pending]').waitFor({ timeout: 15000 });
  ok(true, 'a new item shows AI 待ち while it downloads');
  await page3.waitForFunction(() => document.querySelector('[data-ai-state=processing]') !== null, null, { timeout: 40000, polling: 30 });
  ok(true, 'AI 処理中 is shown while the cover is read');
  await page3.waitForFunction(() => document.body.textContent.includes('第02巻.zip') && document.body.textContent.includes('第03巻.zip'), null, { timeout: 60000, polling: 100 });
  ok(true, 'new image archives went through the AI step to AI 済み and were renamed');
  const newNames = await page3.locator('[role=row]', { hasText: '第0' }).allTextContents();
  ok(newNames.some((n) => n.includes('[ダミー書房] 星降る図書館の司書 第02巻.zip') && n.includes('AI 済み')), 'files were renamed from the cover info');
  ok((await page3.locator('[role=row]', { hasText: 'scan_0019.zip' }).getByText('AI 待ち').count()) === 1, 'AI 待ち shown');
  ok((await page3.locator('[role=row]', { hasText: 'scan_0018.zip' }).getByText('AI 処理中').count()) === 1, 'AI 処理中 shown');
  const fail = page3.locator('[role=row]', { hasText: 'scan_0023_unreadable.zip' });
  const failBadge = fail.locator('[data-ai-state=failed]');
  ok((await failBadge.getAttribute('title')).includes('信頼度 0.18'), 'AI 失敗 carries aiError in its tooltip');
  ok((await fail.textContent()).includes('信頼度 0.18'), 'and in place in the row');
  // retry a failed one
  const failed17 = page3.locator('[role=row]', { hasText: 'scan_0017.zip' });
  await failed17.click({ button: 'right' });
  ok(await page3.getByRole('menuitem', { name: 'AI を再試行' }).isEnabled(), 'AI を再試行 enabled for a failed item');
  ok(await page3.getByRole('menuitem', { name: '手動で確定…' }).isEnabled(), '手動で確定 enabled for a failed item');
  await page3.getByRole('menuitem', { name: 'AI を再試行' }).click();
  await page3.waitForFunction(() => !document.body.textContent.includes('scan_0017.zip'), null, { timeout: 15000 });
  ok(true, 'retry ran the AI step again and the file was renamed (no longer scan_0017.zip)');
  // resolve by hand
  await fail.click({ button: 'right' });
  await page3.getByRole('menuitem', { name: '手動で確定…' }).click();
  const bdlg = page3.getByRole('dialog');
  ok((await bdlg.locator('#bi-title').inputValue()) === 'scan_0023_unreadable', 'form opens with a title guess');
  await bdlg.locator('#bi-title').fill('');
  await page3.keyboard.press('Enter');
  await bdlg.getByRole('alert').waitFor();
  await bdlg.locator('#bi-title').fill('月影の旅人');
  await bdlg.locator('#bi-volume').fill('2');
  await bdlg.locator('#bi-author').fill('架空 花子');
  await bdlg.locator('#bi-publisher').fill('ダミー書房');
  await page3.keyboard.press('Enter');
  await bdlg.waitFor({ state: 'detached' });
  const resolved = page3.locator('[role=row]', { hasText: '[ダミー書房] 月影の旅人 第02巻.zip' });
  await resolved.waitFor();
  ok((await resolved.locator('[data-ai-state=done]').count()) === 1, '手動で確定 renamed the file and set AI 済み');
  await resolved.click({ button: 'right' });
  ok(await page3.getByRole('menuitem', { name: 'AI を再試行' }).isDisabled(), 'AI を再試行 is disabled for a finished item');
  await page3.keyboard.press('Escape');

  // ---- clipboard text must never make the app request pages
  const lastCheck = () => page3.evaluate(() => window.__mock.callLog.filter((c) => c.cmd === 'check_links').pop().args);
  const checkCount = () => page3.evaluate(() => window.__mock.calls.check_links ?? 0);
  const before = await checkCount();
  await page3.evaluate(() =>
    window.__mock.emit('clipboard:links', {
      text: 'Hi, the files: https://rapidgator.net/file/mail001/Mail.Book.01.zip.html\nUnsubscribe: https://scans.example.test/list/hoshifuru and https://news.example.test/offer',
    }),
  );
  const cdlg2 = page3.getByRole('dialog');
  await cdlg2.locator('[role=table] label').first().waitFor();
  ok((await checkCount()) === before + 1, 'clipboard text caused one check_links call');
  const ca = await lastCheck();
  ok(ca.readPages === false, 'clipboard text is checked with readPages: false');
  ok((await cdlg2.locator('[role=table] label').count()) === 1, 'only the Rapidgator link written in the text is listed');
  ok((await cdlg2.getByRole('list', { name: '読み込んだページ' }).count()) === 0, 'no page info is shown');
  const note = cdlg2.getByTestId('unread-pages');
  ok((await note.textContent()).includes('2 件') && (await note.textContent()).includes('あなたがリンクを確認したときだけ'), 'the dialog says pages are read only when the user runs the check');
  // text arriving while the dialog is open is also never read
  await page3.evaluate(() =>
    window.__mock.emit('clipboard:links', {
      text: 'https://rapidgator.net/file/mail002/Mail.Book.02.zip.html https://scans.example.test/list/kaihen',
    }),
  );
  await page3.waitForFunction(() => document.querySelectorAll('[role=table] label').length === 2);
  ok((await lastCheck()).readPages === false && (await cdlg2.getByRole('list', { name: '読み込んだページ' }).count()) === 0, 'clipboard text appended to the open dialog is checked with readPages: false too');
  ok((await note.textContent()).includes('3 件'), 'the unread page count grows to 3');
  // only the user's own check reads them
  await note.getByRole('button', { name: 'ページを読み込む' }).click();
  await cdlg2.getByRole('list', { name: '読み込んだページ' }).waitFor();
  ok((await lastCheck()).readPages === true, 'pressing the check reads the pages (readPages: true)');
  ok((await cdlg2.getByRole('list', { name: '読み込んだページ' }).locator('li').count()) === 3, 'the three pages are now listed (one fails to load)');
  ok((await cdlg2.getByTestId('unread-pages').count()) === 0, 'and the notice is gone');
  await page3.keyboard.press('Escape');
  // typing text and pressing the check button is the user's own check
  await page3.getByRole('button', { name: 'リンクを追加' }).first().click();
  await page3.fill('#add-text', 'https://scans.example.test/list/kaihen');
  await page3.getByRole('button', { name: 'リンクを確認' }).click();
  await page3.locator('[role=table] label').first().waitFor();
  ok((await lastCheck()).readPages === true, 'the check button on typed text uses readPages: true');
  await page3.keyboard.press('Escape');

  // ======================================================================
  // 0.2.1: package folder, batch rename, watch default, duplicate volumes
  // ======================================================================
  const page6 = await (await browser.newContext({ viewport: { width: 1200, height: 1000 } })).newPage();
  page6.on('pageerror', (e) => errs.push(e.message));
  page6.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  await page6.goto(`${BASE}?loggedin=1&speed=1&watchtimer=0`);
  await page6.waitForSelector('[role=row]');
  const log6 = (cmd) => page6.evaluate((c) => window.__mock.callLog.filter((x) => x.cmd === c).pop()?.args, cmd);

  // ---- package-name folder
  await page6.getByRole('button', { name: 'リンクを追加' }).first().click();
  await page6.fill('#add-text', ['https://rapidgator.net/file/pf001/Trip.Video.part1.rar.html', 'https://rapidgator.net/file/pf002/Trip.Video.part2.rar.html'].join('\n'));
  await page6.keyboard.press('Control+Enter');
  await page6.locator('[role=table] label').first().waitFor();
  const subBox = page6.getByLabel('パッケージ名のフォルダに保存');
  const dest6 = page6.getByTestId('pkg-destination');
  ok(await subBox.isChecked(), 'the package-name folder box starts from the setting (on)');
  ok((await dest6.textContent()).includes('/home/user/Downloads/Trip.Video'), 'the destination line shows 保存先/パッケージ名: ' + (await dest6.locator('div').first().textContent()).trim());
  await page6.getByLabel('パッケージ名', { exact: true }).fill('夜明けの測量士');
  ok((await dest6.textContent()).includes('/home/user/Downloads/夜明けの測量士'), 'the line follows the package name');
  await subBox.uncheck();
  ok(!(await dest6.textContent()).includes('Downloads/夜明けの測量士') && (await dest6.textContent()).includes('Downloads'), 'and the checkbox (unchecked: the plain destination)');
  ok((await dest6.textContent()).includes('フォルダのルールに合うファイルは'), 'it says folder rules take precedence');
  await subBox.check();
  await page6.getByRole('button', { name: 'ダウンロードに追加' }).click();
  await page6.getByRole('dialog').waitFor({ state: 'detached' });
  ok((await log6('add_package')).packageSubfolder === true, 'add_package is called with packageSubfolder: true');
  ok(await page6.evaluate(() => window.__mock.packages().some((p) => p.name === '夜明けの測量士' && p.destDir === '/home/user/Downloads/夜明けの測量士')), 'the mock saved the package into the package-name folder');
  // My Files dialog has it too
  await page6.getByRole('button', { name: 'マイファイル' }).click();
  await page6.getByText(/^Backups$/).waitFor();
  await page6.getByText(/^Videos$/).click();
  await page6.waitForTimeout(900);
  await page6.locator('input[type=checkbox]').nth(2).check();
  await page6.getByRole('button', { name: '選択をダウンロード' }).click();
  const rbox = page6.getByRole('dialog').getByLabel('パッケージ名のフォルダに保存');
  await rbox.waitFor();
  await rbox.uncheck();
  await page6.getByRole('dialog').getByRole('button', { name: 'ダウンロードに追加' }).click();
  await page6.getByRole('dialog').waitFor({ state: 'detached' });
  ok((await log6('add_remote')).packageSubfolder === false, 'add_remote is called with the chosen packageSubfolder (false)');
  // settings: both new settings are there; turning the folder off changes the initial value
  await page6.getByRole('button', { name: '設定', exact: true }).click();
  await page6.getByLabel('同じ巻の重複はダウンロードしない').waitFor();
  ok(await page6.getByLabel('同じ巻の重複はダウンロードしない').isChecked(), 'the duplicate-volume setting is on and listed');
  ok((await page6.getByText('フォルダのルールに合うファイルはルールの保存先が優先され、ルールでは {package} も使えます').count()) === 1, 'the package-folder setting explains rule precedence and {package}');
  ok((await page6.getByText('{publisher} {package}', { exact: false }).count()) >= 1, '{package} is in the rule placeholder legend');
  await page6.getByLabel('パッケージ名のフォルダに保存').uncheck();
  await page6.getByRole('button', { name: '保存', exact: true }).click();
  await page6.getByText('設定を保存しました').waitFor();
  await page6.getByRole('button', { name: 'ダウンロード', exact: true }).click();
  await page6.getByRole('button', { name: 'リンクを追加' }).first().click();
  await page6.fill('#add-text', 'https://rapidgator.net/file/pf003/Other.Book.zip.html');
  await page6.keyboard.press('Control+Enter');
  await page6.locator('[role=table] label').first().waitFor();
  ok(!(await page6.getByLabel('パッケージ名のフォルダに保存').isChecked()), 'the add dialog now starts with the box off');
  await page6.keyboard.press('Escape');

  // ---- duplicate volumes
  await page6.getByRole('button', { name: 'リンクを追加' }).first().click();
  await page6.fill('#add-text', 'https://scans.example.test/list/twoservices');
  await page6.keyboard.press('Control+Enter');
  await page6.locator('[role=table] label').first().waitFor();
  const drows = page6.locator('[role=table] label');
  ok((await drows.count()) === 3, 'three links from the two-service page');
  ok((await drows.nth(1).getByTestId('dup-badge').textContent()).includes('重複'), 'the duplicate row carries a 重複 mark (text)');
  ok((await drows.nth(1).getByTestId('dup-badge').getAttribute('title')).includes('[スキャンA] 夜明けの測量士 第01巻.zip'), 'it names the row it duplicates: ' + (await drows.nth(1).getByTestId('dup-badge').getAttribute('title')));
  ok(!(await drows.nth(1).locator('input').isChecked()) && (await drows.nth(0).locator('input').isChecked()) && (await drows.nth(2).locator('input').isChecked()), 'the duplicate starts unchecked, the others checked');
  ok((await page6.getByTestId('dup-count').textContent()).includes('重複 1'), 'the summary line counts duplicates');
  await drows.nth(0).locator('input').uncheck();
  await drows.nth(1).locator('input').check();
  ok((await drows.nth(2).locator('input').isChecked()), 'swapping kept and duplicate changes nothing else');
  await page6.keyboard.press('Escape');

  // ---- batch rename (backend preview and result)
  await page6.getByRole('button', { name: 'ダウンロード', exact: true }).click();
  const pkg7 = page6.locator('[role=row][aria-expanded]', { hasText: '星降る図書館の司書 (スキャン)' });
  await pkg7.first().click({ button: 'right' });
  await page6.getByRole('menuitem', { name: '名前を置換…' }).click();
  const rdlg = page6.getByRole('dialog');
  ok((await rdlg.textContent()).includes('拡張子と、分割アーカイブの末尾') && (await rdlg.textContent()).includes('上書きしません'), 'the dialog says extensions and split suffixes are kept and nothing is overwritten');
  ok(await rdlg.getByRole('button', { name: /名前を変更/ }).isDisabled(), 'apply is disabled with nothing to find');
  const callsBefore = await page6.evaluate(() => window.__mock.calls.preview_rename ?? 0);
  await rdlg.getByLabel('正規表現').check();
  await rdlg.locator('#rn-find').fill('\\d\\d$');
  await rdlg.locator('#rn-replace').fill('00');
  const prev = rdlg.getByTestId('rename-preview');
  await prev.waitFor();
  const st = async () => rdlg.locator('[role=row][data-status]').evaluateAll((els) => els.map((e) => e.getAttribute('data-status')));
  await page6.waitForFunction(() => document.querySelectorAll('[role=row][data-status]').length === 5);
  ok(JSON.stringify(await st()) === JSON.stringify(['unchanged', 'ok', 'busy', 'conflict', 'unchanged']) || (await st()).sort().join() === ['busy', 'conflict', 'ok', 'unchanged', 'unchanged'].join(), 'preview statuses from the backend: ' + (await st()).join(','));
  const txt = await prev.textContent();
  ok(txt.includes('衝突') && txt.includes('処理中のため変更不可') && txt.includes('変更なし') && txt.includes('上書きしません'), 'each status is written out with its error text');
  ok(txt.includes('scan_0000.zip'), 'the extension is kept in the new name');
  ok(((await page6.evaluate(() => window.__mock.calls.preview_rename ?? 0)) - callsBefore) <= 6, 'the preview is debounced (few calls while typing)');
  ok((await rdlg.getByRole('button', { name: '1 件の名前を変更' }).count()) === 1, 'the apply button says how many will be renamed (1)');
  await page6.keyboard.press('Enter');
  await rdlg.getByText('変更しました', { exact: true }).waitFor();
  ok((await page6.getByRole('dialog').count()) === 1, 'the dialog stays open because rows were not renamed');
  const names6 = await page6.evaluate(() => window.__mock.packages().flatMap((p) => p.items).map((i) => i.name));
  ok(names6.includes('scan_0000.zip') && names6.includes('scan_0019.zip') && names6.includes('scan_0018.zip'), 'the ok row was renamed on the backend; the conflicting and busy rows were left untouched');
  ok(await rdlg.getByRole('button', { name: /名前を変更/ }).isDisabled(), 'apply is disabled after applying');
  ok((await rdlg.getByTestId('rename-summary').textContent()).includes('1 件を変更しました'), 'the result summary is shown');
  // an invalid pattern
  await rdlg.locator('#rn-find').fill('(?=x)');
  await page6.waitForFunction(() => [...document.querySelectorAll('[role=row][data-status]')].every((r) => r.getAttribute('data-status') === 'invalid'));
  ok((await rdlg.textContent()).includes('使えない名前') && (await rdlg.getByRole('button', { name: /名前を変更/ }).isDisabled()), 'an invalid pattern marks every row 使えない名前 and disables apply');
  await page6.keyboard.press('Escape');
  ok((await page6.getByRole('dialog').count()) === 0, 'Escape closes the rename dialog');

  // ---- watches start downloading when added
  await page6.getByRole('button', { name: '監視', exact: true }).click();
  await page6.getByRole('button', { name: '監視を追加' }).first().click();
  const wd6 = page6.getByRole('dialog');
  ok(await wd6.getByLabel('既にあるリンクもダウンロード').isChecked(), '既にあるリンクもダウンロード defaults to on');
  ok((await wd6.textContent()).includes('オフにすると、いまのリンクは記録だけして'), 'the hint says what switching it off does');
  await wd6.locator('#w-url').fill('https://scans.example.test/list/twoservices');
  await wd6.getByRole('button', { name: '追加', exact: true }).click();
  await page6.getByText('監視を追加しました。2 件をダウンロードに追加しました').first().waitFor();
  ok((await page6.getByText('(既存または重複のため 1 件は見送り)').count()) >= 1, 'the toast says how many were queued and how many held back');
  ok((await page6.getByTestId('watch-card').last().getByTestId('watch-counts').textContent()).includes('見送り 1'), 'the card shows the held-back link');
  await page6.close();

  // ---- the AI step switched off with files waiting
  const page5 = await (await browser.newContext({ viewport: { width: 1200, height: 900 } })).newPage();
  page5.on('pageerror', (e) => errs.push(e.message));
  page5.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  await page5.goto(`${BASE}?loggedin=1&speed=1&watchtimer=0`);
  await page5.waitForSelector('[role=row]');
  await page5.getByRole('button', { name: '設定', exact: true }).click();
  const offNote = page5.getByTestId('ai-off-note');
  await offNote.waitFor();
  ok((await offNote.textContent()).includes('1 件') && (await offNote.textContent()).includes('2 件') && (await offNote.textContent()).includes('AI 未処理フォルダに残ります'), 'next to the AI checkbox: pending files are released, failed ones stay: ' + (await offNote.textContent()).trim());
  await page5.getByLabel('表紙を読み取ってファイル名を付ける').uncheck();
  await page5.getByRole('button', { name: '保存', exact: true }).click();
  await page5.getByText('設定を保存しました').waitFor();
  const aiStates = await page5.evaluate(() => Object.fromEntries(window.__mock.packages().flatMap((p) => p.items).filter((i) => i.name.startsWith('scan_')).map((i) => [i.name, i.aiState])));
  ok(aiStates['scan_0019.zip'] === 'none' && aiStates['scan_0017.zip'] === 'failed' && aiStates['scan_0023_unreadable.zip'] === 'failed', 'mock: the pending file was released, failed ones stayed: ' + JSON.stringify(aiStates));
  // ---- OpenAI-compatible key is bound to the saved address
  await page5.getByRole('radio', { name: 'OpenAI 互換' }).check();
  const k5 = page5.getByTestId('ai-key-status');
  const res5 = page5.getByTestId('ai-test-result');
  const keyIn = page5.locator('input[id$="-key"]');
  await page5.getByLabel('モデル名').fill('gpt-test');
  // a rejected settings save means the key is not stored
  await page5.evaluate(() => window.__mock.rejectNextSave('The model name is not accepted'));
  await keyIn.fill('sk-test-111');
  await page5.getByRole('button', { name: 'キーを保存' }).click();
  await page5.getByText('The model name is not accepted').first().waitFor();
  ok((await k5.getByText('未設定').count()) === 1, 'a rejected settings save is shown and the key is not stored');
  await page5.getByRole('button', { name: 'キーを保存' }).click();
  await k5.getByText('保存済み').waitFor();
  ok(true, 'the draft is saved first, then the key is stored');
  await page5.getByLabel('ベース URL').fill('https://llm.example.test/v1');
  const note5 = page5.getByTestId('ai-key-address-note');
  await note5.waitFor();
  ok((await note5.textContent()).includes('前の接続先'), 'changing the address while a key is saved shows the note');
  await page5.getByRole('button', { name: '接続テスト' }).click();
  await res5.getByText('別の接続先', { exact: false }).waitFor();
  ok(true, 'the test shows the backend refusal as is: ' + (await res5.textContent()).trim());
  const setBefore = await page5.evaluate(() => window.__mock.calls.set_settings ?? 0);
  await keyIn.fill('sk-test-111');
  await page5.getByRole('button', { name: 'キーを保存' }).click();
  await page5.waitForFunction(() => !document.querySelector('[data-testid=ai-key-address-note]'));
  ok(true, 'entering the key again for the new address removes the note');
  ok(true, 'set_settings calls: ' + setBefore);
  await page5.getByRole('button', { name: '接続テスト' }).click();
  await res5.getByText('接続できました').waitFor();
  ok(true, 'the test passes after the key was saved again');
  await page5.close();

  // ---- a watch that finds additions on its own timer (English UI)
  const page4 = await (await browser.newContext({ viewport: { width: 1200, height: 800 } })).newPage();
  page4.on('pageerror', (e) => errs.push(e.message));
  page4.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
  await page4.goto(`${BASE}?loggedin=1&lang=en&speed=1&watchtimer=3`);
  await page4.getByRole('button', { name: 'Watches' }).click();
  await page4.getByText('Seen 5 / queued 3').waitFor();
  await page4.getByText(/Queued 1 new links from/).waitFor({ timeout: 10000 });
  ok(true, 'timer-driven watch found an addition and toasted it (English)');
  await page4.getByText('Seen 6 / queued 4').waitFor();
  ok(true, 'and its card updated by itself');
  await page4.getByRole('button', { name: 'Settings', exact: true }).click();
  ok((await page4.getByText('Folder rules', { exact: true }).count()) === 1 && (await page4.getByText('AI rename', { exact: true }).count()) === 1, 'settings groups are localised in English');

  // ======================================================== watch from the add dialog
  {
    const newPage = async (url) => {
      const p = await (await browser.newContext({ viewport: { width: 1200, height: 900 } })).newPage();
      p.on('pageerror', (e) => errs.push(e.message));
      p.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
      await p.goto(`${BASE}${url}`);
      return p;
    };
    const TWO = 'https://scans.example.test/list/twoservices';
    const MIXED = 'https://scans.example.test/list/mixed';
    const openAdd = async (p, text) => {
      await p.getByRole('button', { name: 'リンクを追加' }).first().click();
      await p.locator('#add-text').fill(text);
      await p.locator('#add-text').press('Control+Enter');
      await p.locator('[role=table] label').first().waitFor();
    };
    const calls = (p, cmd) => p.evaluate((c) => window.__mock.callLog.filter((x) => x.cmd === c).map((x) => x.args), cmd);
    const toastOf = (p, re) => p.locator('[aria-live=polite]').getByText(re).first();

    // one page ticked, its duplicate left unticked
    const w1 = await newPage('?loggedin=1&speed=1&watchtimer=0');
    await w1.getByTestId('target-switcher').waitFor();
    await openAdd(w1, TWO);
    const rows1 = w1.locator('[role=table] label');
    ok((await rows1.count()) === 3 && (await w1.getByTestId('dup-badge').count()) === 1, 'the page has three links, one is a duplicate volume');
    ok(!(await rows1.nth(1).locator('input').isChecked()), 'the duplicate is unticked');
    ok((await w1.locator('#add-watch-int').count()) === 0, 'no interval field before a page is ticked');
    await w1.getByTestId('page-watch-tick').check();
    ok((await w1.locator('#add-watch-int').inputValue()) === '1' && (await w1.locator('#add-watch-int-unit').inputValue()) === 'day', 'ticking shows the interval field, default 1 日');
    ok((await w1.getByTestId('watch-multi-note').count()) === 0, 'no multi-page note for one page');
    await w1.locator('#add-watch-int').fill('14');
    await w1.locator('#add-watch-int-unit').selectOption('min');
    await w1.getByText('15 分以上にしてください').waitFor();
    ok(await w1.getByRole('button', { name: 'ダウンロードに追加' }).isDisabled(), 'an invalid interval blocks submitting');
    await w1.locator('#add-watch-int-unit').selectOption('day');
    await w1.locator('#add-watch-int').fill('367');
    await w1.getByText('366 日').first().waitFor();
    ok((await w1.getByRole('alert').filter({ hasText: '366 日' }).count()) === 1, 'more than 366 days is refused inline');
    await w1.locator('#add-watch-int').fill('1');
    await w1.getByLabel('パッケージ名', { exact: true }).fill('夜明けの測量士 (全巻)');
    await w1.getByLabel('解凍パスワード', { exact: true }).fill('pw-sunrise');
    await w1.getByRole('button', { name: 'ダウンロードに追加' }).click();
    await w1.getByRole('dialog').waitFor({ state: 'detached' });
    await toastOf(w1, '2 件を追加し、1 ページを監視に追加しました（間隔: 1 日）').waitFor();
    ok(true, 'one summary toast: links added, page watched, interval');
    const pkgCalls = await calls(w1, 'add_package');
    const wCalls = await calls(w1, 'add_watch');
    ok(pkgCalls.length === 1 && pkgCalls[0].links.length === 2, 'the two ticked links were added first, as before');
    const wa = wCalls[0];
    ok(wCalls.length === 1 && wa.url === TWO && wa.packageName === '夜明けの測量士 (全巻)' && wa.password === 'pw-sunrise' && wa.destDir === pkgCalls[0].destDir && wa.packageSubfolder === true && wa.downloadExisting === false && wa.intervalMinutes === 1440, 'add_watch got the dialog\'s package name, folder, password, subfolder and interval: ' + JSON.stringify({ n: wa.packageName, d: wa.destDir, p: wa.password, i: wa.intervalMinutes }));
    ok(wa.seenLinks.length === 3 && decodeURIComponent(wa.seenLinks.join(',')).includes('[スキャンB] 夜明けの測量士 第01巻.zip'), 'seenLinks is every link of the page, added or unticked: ' + decodeURIComponent(wa.seenLinks.join(',')));
    const wid = await w1.evaluate(() => window.__mock.watches().at(-1).id);
    ok((await w1.evaluate(() => window.__mock.packages().filter((p) => p.name === '夜明けの測量士 (全巻)').length)) === 1, 'the watch did not queue the links that were just added');
    await w1.evaluate((id) => window.__mock.watchFound(id), wid);
    const after = await w1.evaluate(() => window.__mock.packages().filter((p) => p.name === '夜明けの測量士 (全巻)').map((p) => ({ dest: p.destDir, names: p.items.map((i) => i.name), pw: p.hasPassword })));
    ok(after.length === 2 && after[0].names.length === 1 && after[0].names[0].includes('04'), 'a new volume goes to a package with the same name');
    ok(after[0].dest === after[1].dest && after[0].dest.endsWith('/夜明けの測量士 (全巻)'), 'in the same package-name folder: ' + after[0].dest);
    ok(after[0].pw === true, 'with the watch\'s password');
    ok(!(await w1.evaluate(() => window.__mock.packages().some((p) => p.items.some((i) => i.name.includes('スキャンB'))))), 'the unticked duplicate was never queued');
    // 監視中 for an already watched page
    await openAdd(w1, TWO);
    ok((await w1.getByTestId('page-watching').count()) === 1 && (await w1.getByTestId('page-watch-tick').count()) === 0, 'an already watched page shows 監視中, no checkbox');
    await w1.keyboard.press('Escape');
    // watch card: package name and folder, edit the package name
    await w1.getByRole('button', { name: '監視', exact: true }).click();
    const card1 = w1.getByTestId('watch-card').last();
    ok((await card1.getByTestId('watch-pkg').textContent()) === '夜明けの測量士 (全巻)', 'the watch card shows the package name');
    ok((await card1.getByTestId('watch-folder').textContent()).includes('/home/user/Downloads') && (await card1.textContent()).includes('1 日ごと'), 'the card shows the folder and "1 日ごと"');
    await card1.getByRole('button', { name: '編集' }).click();
    ok((await w1.locator('#w-int-unit').inputValue()) === 'day' && (await w1.locator('#w-int').inputValue()) === '1', 'editing opens with the largest even unit (1 日)');
    ok((await w1.locator('#w-pkg').inputValue()) === '夜明けの測量士 (全巻)' && (await w1.locator('#w-pw').inputValue()) === 'pw-sunrise', 'package name and password are shown in the edit dialog');
    await w1.locator('#w-pkg').fill('夜明けの測量士 完全版');
    await w1.locator('#w-int').fill('30');
    await w1.getByRole('dialog').getByRole('button', { name: '保存', exact: true }).click();
    await w1.getByRole('dialog').waitFor({ state: 'detached' });
    await card1.getByText('30 日ごと').waitFor();
    ok(true, 'a 30 day interval is shown as "30 日ごと"');
    ok((await card1.getByTestId('watch-pkg').textContent()) === '夜明けの測量士 完全版', 'editing the package name updates the card');
    const up = (await calls(w1, 'update_watch')).at(-1);
    ok(up.packageName === '夜明けの測量士 完全版' && up.intervalMinutes === 43200 && up.password === 'pw-sunrise', 'update_watch got the new fields');
    // a watch without a name says it uses the page title
    ok((await w1.getByTestId('watch-card').first().getByTestId('watch-pkg').textContent()) === 'ページのタイトル', 'a watch without a package name says ページのタイトル');
    await w1.close();

    // two pages ticked: each page's title names its packages
    const w2 = await newPage('?loggedin=1&speed=1&watchtimer=0');
    await w2.getByTestId('target-switcher').waitFor();
    await openAdd(w2, TWO + '\n' + MIXED);
    await w2.getByTestId('page-watch-tick').nth(0).check();
    await w2.getByTestId('page-watch-tick').nth(1).check();
    await w2.getByTestId('watch-multi-note').waitFor();
    ok(true, 'two ticked pages: a note says each page\'s title names its packages');
    await w2.locator('#add-watch-int').fill('30');
    await w2.getByLabel('パッケージ名', { exact: true }).fill('ここは使われない名前');
    await w2.getByRole('button', { name: 'ダウンロードに追加' }).click();
    await w2.getByRole('dialog').waitFor({ state: 'detached' });
    await toastOf(w2, /2 ページを監視に追加しました/).waitFor();
    ok((await toastOf(w2, /間隔: 30 日/).count()) === 1, 'summary toast for two pages with the interval 30 日');
    const w2c = await calls(w2, 'add_watch');
    ok(w2c.length === 2 && w2c.every((a) => a.packageName === null && a.intervalMinutes === 43200), 'both watches get packageName null and 43200 minutes');
    await w2.getByRole('button', { name: '監視', exact: true }).click();
    ok((await w2.getByTestId('watch-card').filter({ hasText: '30 日ごと' }).count()) === 2, 'both new cards show "30 日ごと"');
    await w2.close();

    // pages only: no link selected
    const w3 = await newPage('?loggedin=1&speed=1&watchtimer=0');
    await w3.getByTestId('target-switcher').waitFor();
    await openAdd(w3, MIXED);
    await w3.getByLabel('すべて選択').uncheck();
    await w3.getByTestId('page-watch-tick').check();
    const only = w3.getByRole('button', { name: '監視に追加', exact: true }).last();
    await only.waitFor();
    ok(await only.isEnabled(), 'with no link selected and a page ticked the main button reads 監視に追加');
    await only.click();
    await w3.getByRole('dialog').waitFor({ state: 'detached' });
    await toastOf(w3, '1 ページを監視に追加しました（間隔: 1 日）').waitFor();
    ok((await calls(w3, 'add_package')).length === 0, 'no package was added');
    const w3c = (await calls(w3, 'add_watch'))[0];
    ok(w3c.seenLinks.length === 3 && w3c.packageName === null, 'every link of the page is recorded as seen');
    ok((await w3.evaluate(() => window.__mock.packages().length)) === 7, 'nothing was queued by the new watch');
    await w3.close();

    // seenLinks covers every link of the dialog whatever source it is shown under (paste, another page); keyed by file id
    {
      const SA = 'https://scans.example.test/list/sharea';
      const SB = 'https://scans.example.test/list/shareb';
      const NAME2 = '星の航海図 第2巻.zip';
      const names = (p) => p.evaluate(() => window.__mock.packages().flatMap((x) => x.items.map((i) => i.name)));
      const grow = async (p, url) => {
        const wid = await p.evaluate((u) => window.__mock.watches().find((w) => w.url === u).id, url);
        await p.evaluate((id) => window.__mock.watchFound(id), wid);
      };
      // paste + page: pasted link A02 of twoservices is listed as 'pasted', the watched page lists it too
      for (const ticked of [false, true]) {
        const p = await newPage('?loggedin=1&speed=1&watchtimer=0');
        await p.getByTestId('target-switcher').waitFor();
        const a02 = (await p.evaluate((u) => window.__mock.pageLinks(u), TWO)).find((l) => l.name.includes('[スキャンA]') && l.name.includes('第02巻'));
        await openAdd(p, a02.url + '\n' + TWO);
        const row = p.locator('[role=table] label', { hasText: '第02巻' });
        ok((await row.count()) === 1, 'the shared link is listed once');
        if (!ticked) await row.locator('input').uncheck();
        await p.getByTestId('page-watch-tick').check();
        await p.getByRole('button', { name: 'ダウンロードに追加' }).click();
        await p.getByRole('dialog').waitFor({ state: 'detached' });
        const w = (await calls(p, 'add_watch'))[0];
        ok(w.seenLinks.some((u) => u.includes('/file/' + a02.id + '/')), `paste + page, link ${ticked ? 'added' : 'unticked'}: seenLinks has the pasted link`);
        await grow(p, TWO);
        const n02 = (await names(p)).filter((n) => n.includes('[スキャンA]') && n.includes('第02巻')).length;
        ok(n02 === (ticked ? 1 : 0), `paste + page, link ${ticked ? 'added' : 'unticked'}: queued ${n02} time(s) in all`);
        ok((await names(p)).some((n) => n.includes('04 Raw')), 'a new volume added later is still queued');
        await p.close();
      }
      // two pages sharing a link (same file id): only the second page is watched
      for (const ticked of [false, true]) {
        const p = await newPage('?loggedin=1&speed=1&watchtimer=0');
        await p.getByTestId('target-switcher').waitFor();
        await openAdd(p, SA + '\n' + SB);
        const row = p.locator('[role=table] label', { hasText: '第2巻' });
        ok((await row.count()) === 1, 'the file shared by two pages is listed once');
        if (!ticked) await row.locator('input').uncheck();
        await p.getByTestId('page-watch-tick').nth(1).check();
        await p.getByRole('button', { name: 'ダウンロードに追加' }).click();
        await p.getByRole('dialog').waitFor({ state: 'detached' });
        const w = (await calls(p, 'add_watch'))[0];
        ok(w.url === SB && w.seenLinks.length === 3, 'two pages sharing a link, ' + (ticked ? 'all ticked' : 'unticked') + ': seenLinks has all three links of the dialog');
        await grow(p, SB);
        const n2 = (await names(p)).filter((n) => n === NAME2).length;
        ok(n2 === (ticked ? 1 : 0), `two pages sharing a link, ${ticked ? 'all ticked' : 'unticked'}: the shared file was queued ${n2} time(s) in all`);
        ok((await names(p)).some((n) => n.includes('星の航海図 03 Raw')), 'a new volume added later is still queued');
        await p.close();
      }
    }

    // retry after a partial failure: the links are locked and the naming rule stays
    {
      const p = await newPage('?loggedin=1&speed=1&watchtimer=0');
      await p.getByTestId('target-switcher').waitFor();
      await openAdd(p, TWO + '\n' + MIXED);
      await p.getByTestId('page-watch-tick').nth(0).check();
      await p.getByTestId('page-watch-tick').nth(1).check();
      await p.evaluate(() => window.__mock.rejectNextWatch('The page could not be fetched (HTTP 503)'));
      await p.getByRole('button', { name: 'ダウンロードに追加' }).click();
      await p.getByTestId('page-watch-error').waitFor();
      ok((await calls(p, 'add_package')).length === 1 && (await calls(p, 'add_watch')).length === 2, 'the links were added and one of two watches failed');
      ok(await p.getByTestId('links-locked-note').isVisible(), 'after the add step the dialog says the links are locked');
      ok(await p.locator('[role=table] label input').first().isDisabled() && await p.getByLabel('パッケージ名', { exact: true }).isDisabled() && await p.locator('input[id$="-dir"]').isDisabled(), 'the link table and the package fields are read-only');
      const rowsN = await p.locator('[role=table] label').count();
      await p.getByRole('button', { name: '監視に追加', exact: true }).last().click();
      await p.getByRole('dialog').waitFor({ state: 'detached' });
      const all = await calls(p, 'add_watch');
      const retry = all[2];
      ok(all.length === 3 && retry.url === all[0].url && retry.packageName === null, 'the retry of one page keeps packageName null, as the first attempt did');
      ok(retry.seenLinks.length === rowsN, 'and sends every link of the dialog');
      ok((await calls(p, 'add_package')).length === 1, 'the retry did not add the links again');
      await p.close();
    }

    // a failing watch is shown per page without undoing the added links
    const w4 = await newPage('?loggedin=1&speed=1&watchtimer=0');
    await w4.getByTestId('target-switcher').waitFor();
    await openAdd(w4, MIXED);
    await w4.getByTestId('page-watch-tick').check();
    await w4.evaluate(() => window.__mock.rejectNextWatch('The page could not be fetched (HTTP 503)'));
    await w4.getByRole('button', { name: 'ダウンロードに追加' }).click();
    await w4.getByTestId('page-watch-error').waitFor();
    ok((await w4.getByTestId('page-watch-error').textContent()).includes('HTTP 503') && (await w4.getByRole('dialog').count()) === 1, 'a failed watch is shown on its page and the dialog stays open');
    ok((await calls(w4, 'add_package')).length === 1, 'the added links stay added');
    await w4.close();
  }

  // ======================================================== remote control
  {
  const mkCode = (o = {}) =>
    'mydl1:' +
    Buffer.from(
      JSON.stringify({
        v: 1,
        host: 'zz' + Math.random().toString(36).slice(2, 14).replace(/[018-9]/g, 'a') + 'aaaaaaaaaaaa',
        hostKey: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA',
        hostName: '図書室のタブレット PC',
        addresses: ['100.64.0.9'],
        port: 47822,
        token: 'tok' + Math.random().toString(36).slice(2),
        psk: 'psk',
        role: 'full',
        exp: Math.floor(Date.now() / 1000) + 600,
        ...o,
      }),
    ).toString('base64url');
  const newPage = async (url, vp = { width: 1200, height: 900 }, extra = {}) => {
    const p = await (await browser.newContext({ viewport: vp, ...extra })).newPage();
    p.on('pageerror', (e) => errs.push(e.message));
    p.on('console', (m) => m.type() === 'error' && errs.push(m.text()));
    await p.goto(`${BASE}${url}`);
    return p;
  };
  const HOST_STUDY = 'k3m7q2xw5t4bnv6dpc2fhr7jya';
  const HOST_LIVING = 'p6d2rzh4v7ycw3nfq5mjb2ktxa';
  const HOST_PARENTS = 'w5n3tyc7jh2mvq6xb4kdp2fzra';
  const LINK = 'https://rapidgator.net/file/rm01abc/Moon.Ledger.Vol1.zip.html';

  const r1 = await newPage('?loggedin=1&speed=1&watchtimer=0');
  await r1.getByTestId('target-switcher').waitFor();
  ok((await r1.getByTestId('target-name').textContent()) === 'この PC', 'switcher starts on this PC');
  await r1.getByTestId('target-switcher').click();
  const menu = r1.getByRole('menu');
  ok((await menu.getByRole('menuitemradio').count()) === 4, 'switcher lists this PC and three paired PCs');
  const living = menu.getByTestId(`host-${HOST_LIVING}`);
  ok((await living.textContent()).includes('オフライン') && (await living.textContent()).includes('待機 2'), 'offline PC is marked and shows its 2 queued links');
  ok((await menu.getByTestId(`host-${HOST_STUDY}`).getByRole('img', { name: 'オンライン' }).count()) === 1, 'online PC has an online mark');
  await menu.getByTestId(`host-${HOST_STUDY}`).click();
  await r1.getByTestId('remote-banner').waitFor();
  ok((await r1.getByTestId('remote-banner').textContent()).includes('書斎のデスクトップ'), 'banner names the PC being operated');
  ok((await r1.getByTestId('target-name').textContent()) === '書斎のデスクトップ', 'switcher shows the PC name');
  await r1.getByText('白紙の航海日誌 全3巻').first().waitFor();
  ok(await r1.evaluate(() => { const a = window.__mock.callLog.filter((c) => c.cmd === 'remote_attach'); return a.length > 0 && a[a.length - 1].args.hostId === 'k3m7q2xw5t4bnv6dpc2fhr7jya' && window.__mock.attached() === 'k3m7q2xw5t4bnv6dpc2fhr7jya'; }), 'remote_attach was called with the host id on switch (recorded by the mock)');
  ok((await r1.getByText('Holiday.Footage.2024').count()) === 0, "this PC's downloads are gone, the other PC's are shown");
  const viaRemote = await r1.evaluate(() => window.__mock.callLog.filter((c) => c.cmd === 'remote_invoke' && c.args.cmd === 'list_packages').map((c) => c.args.hostId));
  ok(viaRemote.includes(HOST_STUDY), 'list_packages went through remote_invoke with the host id');
  // (calls already in flight to the old target at the moment of the switch are dropped, never re-sent)
  const mark = await r1.evaluate(() => window.__mock.callLog.length);
  await r1.evaluate(() => window.__mock.emit('downloads:changed', null));
  await r1.waitForTimeout(800);
  const localAfter = await r1.evaluate((m) => window.__mock.callLog.slice(m).filter((c) => ['list_packages', 'get_settings'].includes(c.cmd)).length, mark);
  ok(localAfter === 0, 'no allowed command ran locally while operating the PC');
  await r1.locator('[role=row][aria-expanded]').first().click({ button: 'right' });
  ok(await r1.getByRole('menuitem', { name: /フォルダを開く/ }).isDisabled(), 'open-folder is disabled while operating another PC');
  ok((await r1.getByRole('menuitem', { name: /フォルダを開く/ }).textContent()).includes('この PC のみ'), 'and says why');
  await r1.keyboard.press('Escape');
  // host progress arrives through remote:event
  const p0 = await r1.evaluate(() => window.__mock.invoke('remote_invoke', { hostId: 'k3m7q2xw5t4bnv6dpc2fhr7jya', cmd: 'list_packages', args: {} }).then((l) => l[0].items[0].downloaded));
  await r1.waitForTimeout(1500);
  const p1 = await r1.evaluate(() => window.__mock.invoke('remote_invoke', { hostId: 'k3m7q2xw5t4bnv6dpc2fhr7jya', cmd: 'list_packages', args: {} }).then((l) => l[0].items[0].downloaded));
  ok(p1 > p0, 'the PC keeps downloading by itself (progress advances)');
  // denied commands are refused by the host, with its error text
  const denied = await r1.evaluate(() => window.__mock.invoke('remote_invoke', { hostId: 'k3m7q2xw5t4bnv6dpc2fhr7jya', cmd: 'logout', args: {} }).then(() => 'ran', (e) => String(e)));
  ok(denied === 'This operation is not allowed from a remote device', 'remote_invoke refuses a denied command: ' + denied);
  // other screens
  await r1.getByRole('button', { name: 'マイファイル' }).click();
  await r1.getByText('Backups', { exact: true }).waitFor();
  ok((await r1.getByTestId('remote-unavailable').count()) === 0, 'My Files works on a remote full PC');
  ok(await r1.evaluate(() => window.__mock.callLog.some((c) => c.cmd === 'remote_invoke' && c.args.cmd === 'browse_folder' && c.args.hostId === 'k3m7q2xw5t4bnv6dpc2fhr7jya')), 'browse_folder went through remote_invoke');
  await r1.getByText('Videos', { exact: true }).click();
  await r1.waitForTimeout(900);
  await r1.locator('input[type=checkbox]').nth(2).check();
  await r1.getByRole('button', { name: '選択をダウンロード' }).click();
  await r1.getByRole('dialog').getByRole('button', { name: 'ダウンロードに追加' }).click();
  await r1.getByRole('dialog').waitFor({ state: 'detached' });
  ok(await r1.evaluate(() => window.__mock.callLog.some((c) => c.cmd === 'remote_invoke' && c.args.cmd === 'add_remote' && c.args.hostId === 'k3m7q2xw5t4bnv6dpc2fhr7jya')), 'adding from My Files on a remote PC uses add_remote there');
  await r1.getByRole('button', { name: '設定', exact: true }).click();
  await r1.getByText('アカウント', { exact: true }).first().waitFor();
  ok(await r1.getByRole('button', { name: 'ログアウト' }).isDisabled(), 'logout is disabled while remote');
  ok(await r1.getByRole('button', { name: '接続テスト' }).isDisabled(), 'AI connection test is disabled while remote');
  ok(await r1.getByTestId('ai-key-denied').isVisible(), 'AI key entry is disabled and explained');
  ok(await r1.getByRole('button', { name: 'ログフォルダを開く' }).isDisabled(), 'open log folder is disabled while remote');
  ok(await r1.getByTestId('remote-settings-denied').isVisible(), 'remote setup is not shown for another PC');
  ok((await r1.getByTestId('dir-browse').first().isDisabled()), 'folder browse button is disabled while remote');
  await r1.getByRole('button', { name: 'ダウンロード', exact: true }).click();
  // add dialog on a remote PC: the PC's recent folders, no browse
  await r1.getByRole('button', { name: 'リンクを追加' }).first().click();
  await r1.locator('#add-text').fill(LINK);
  await r1.locator('#add-text').press('Control+Enter');
  await r1.locator('[role=table] label').first().waitFor();
  ok(await r1.getByTestId('dir-browse').isDisabled(), 'add dialog: browse is disabled on a remote PC');
  await r1.getByRole('button', { name: '候補' }).or(r1.getByLabel('最近使った保存先')).first().click();
  ok((await r1.getByRole('listbox').getByText('/srv/books/新刊').count()) === 1, "add dialog offers that PC's recent destinations");
  await r1.keyboard.press('Escape');
  await r1.getByRole('dialog').waitFor({ state: 'detached' });

  // switching back and forth quickly: nothing from the previous PC lands in the new one
  await r1.getByTestId('target-switcher').click();
  await r1.getByRole('menu').getByTestId(`host-${HOST_STUDY}`).click(); // already there: no-op
  await r1.getByTestId('target-switcher').click();
  await r1.getByRole('menuitemradio', { name: /この PC/ }).click();
  await r1.getByTestId('target-switcher').click();
  await r1.getByRole('menu').getByTestId(`host-${HOST_STUDY}`).click();
  await r1.getByTestId('target-switcher').click();
  await r1.getByRole('menuitemradio', { name: /この PC/ }).click();
  await r1.waitForTimeout(1200);
  ok(await r1.evaluate(() => window.__mock.callLog.filter((c) => c.cmd === 'remote_attach').slice(-1)[0].args.hostId === null && window.__mock.attached() === null), 'switching back detaches (remote_attach null)');
  ok((await r1.getByText('白紙の航海日誌').count()) === 0 && (await r1.getByText('Holiday.Footage.2024').count()) >= 1, 'after a quick switch back, only this PC\'s data is shown');
  ok((await r1.getByTestId('remote-banner').count()) === 0, 'banner is gone on this PC');

  // adding links to the offline PC: queued, deferred toast
  await r1.getByTestId('target-switcher').click();
  await r1.getByRole('menu').getByTestId(`host-${HOST_LIVING}`).click();
  await r1.getByTestId('offline-panel').waitFor();
  ok((await r1.getByTestId('remote-banner').textContent()).includes('オフライン'), 'offline PC is shown clearly in the banner');
  ok((await r1.getByTestId('pending-error').first().textContent()).includes('破棄しました'), 'the PC\'s pending error is shown on its panel');
  await r1.getByTestId('target-switcher').click();
  ok((await r1.getByRole('menu').getByTestId('pending-error').count()) === 1, 'and next to that PC in the switcher');
  await r1.getByRole('menu').getByTestId('pending-error').getByRole('button', { name: '閉じる' }).click();
  await r1.waitForFunction(() => window.__mock.callLog.some((c) => c.cmd === 'dismiss_pending_error'));
  await r1.waitForFunction(() => !document.querySelector('[data-testid=pending-error]'));
  ok(true, 'dismissing clears the error everywhere (dismiss_pending_error called)');
  await r1.keyboard.press('Escape');
  ok((await r1.getByTestId('offline-panel').textContent()).includes('2 件のリンクが待機中'), 'offline panel shows the queued count');
  await r1.getByTestId('simple-text').fill(LINK);
  await r1.getByTestId('simple-send').click();
  await r1.locator('[aria-live=polite]').getByText('接続できたら追加します').first().waitFor();
  ok(true, 'deferred toast: it will be added when the PC can be reached');
  await r1.getByTestId('offline-panel').getByText('3 件のリンクが待機中').waitFor();
  ok(true, 'queued count grew to 3');
  await r1.evaluate((id) => window.__mock.hostOnline(id, true), HOST_LIVING);
  await r1.getByTestId('offline-panel').waitFor({ state: 'detached' });
  await r1.getByText('Moon.Ledger').first().waitFor({ timeout: 8000 });
  ok(true, 'when the PC comes online the screen loads it and the kept links were added');
  await r1.evaluate((id) => window.__mock.hostOnline(id, false), HOST_LIVING);

  // addOnly PC: only adding
  await r1.getByTestId('target-switcher').click();
  await r1.getByRole('menu').getByTestId(`host-${HOST_PARENTS}`).click();
  await r1.getByTestId('addonly-view').waitFor();
  ok((await r1.getByRole('button', { name: 'すべて開始' }).count()) === 0 && (await r1.locator('[role=row]').count()) === 0, 'addOnly PC shows no downloads or controls');
  ok((await r1.getByRole('navigation', { name: 'Main' }).getByRole('button').count()) === 1, 'addOnly PC leaves only the downloads entry in the navigation');
  await r1.getByTestId('simple-text').fill(LINK);
  await r1.getByTestId('simple-send').click();
  await r1.locator('[aria-live=polite]').getByText('実家のノート PC に送りました').first().waitFor();
  ok(true, 'addOnly PC accepts links');
  const cmds = await r1.evaluate(() => window.__mock.callLog.filter((c) => c.cmd === 'remote_invoke' && c.args.hostId === 'w5n3tyc7jh2mvq6xb4kdp2fzra').map((c) => c.args.cmd));
  ok(cmds.every((c) => c === 'add_links_text' || c === 'get_host_info'), 'only add_links_text and get_host_info were sent to the addOnly PC: ' + [...new Set(cmds)].join(','));

  // the add dialog's destination PC, without switching
  await r1.getByTestId('target-switcher').click();
  await r1.getByRole('menuitemradio', { name: /この PC/ }).click();
  await r1.getByRole('button', { name: 'リンクを追加' }).first().click();
  const dest = r1.getByTestId('dest-pc');
  ok((await dest.inputValue()) === '', 'destination PC defaults to the current target (this PC)');
  await dest.selectOption(HOST_STUDY);
  await r1.getByTestId('simple-text').fill(LINK);
  await r1.getByTestId('simple-send').click();
  await r1.locator('[aria-live=polite]').getByText('書斎のデスクトップ に送りました').first().waitFor();
  ok((await r1.getByTestId('remote-banner').count()) === 0, 'sent to another PC without switching to it');
  await r1.getByRole('button', { name: 'リンクを追加' }).first().click();
  await r1.getByTestId('dest-pc').selectOption(HOST_LIVING);
  await r1.getByTestId('offline-note').waitFor();
  await r1.getByTestId('simple-text').fill(LINK + '\n');
  await r1.getByTestId('simple-send').click();
  await r1.locator('[aria-live=polite]').getByText('リビングのミニ PC に接続できたら追加します').first().waitFor();
  ok(true, 'destination offline PC: deferred toast');
  await r1.evaluate(() => window.__mock.linksArrived('妻のスマートフォン', 3, 1));
  await r1.locator('[aria-live=polite]').getByText('妻のスマートフォン から 3 件のリンクが追加されました').first().waitFor();
  ok(true, 'remote:links-added shows a toast on the host');

  // ---- settings: remote control
  await r1.getByRole('button', { name: '設定', exact: true }).click();
  const grp = r1.locator('#remote');
  await grp.waitFor();
  ok((await grp.getByTestId('remote-status').getAttribute('data-state')) === 'listening', 'status: listening');
  ok((await grp.textContent()).includes('100.101.102.103:47822') && (await grp.textContent()).includes('[fd7a:115c:a1e0::5601:6667]:47822'), 'status shows the tailnet addresses with the port');
  ok((await grp.getByTestId('device-id').textContent()) === 'h4q2znvt7kd3bwx5ycp6mfjra7', 'device id is shown');
  ok((await grp.getByRole('switch').isChecked()), 'enable switch is on (mock starts enabled when PCs are paired)');
  await grp.locator('#remote-port').fill('80');
  ok((await grp.getByRole('alert').textContent()).includes('1024'), 'invalid listen port is explained');
  ok(await grp.getByTestId('remote-apply').isDisabled(), 'apply is disabled for an invalid port');
  await grp.locator('#remote-port').fill('47821');
  await r1.locator('#remote-ext').locator('#ext-port').fill('47821');
  await grp.locator('#remote-port').fill('47821');
  ok((await grp.getByRole('alert').textContent()).includes('別の番号'), 'equal listen and extension ports are refused');
  await grp.locator('#remote-port').fill('47830');
  await grp.getByTestId('remote-apply').click();
  await r1.locator('[aria-live=polite]').getByText('遠隔操作の設定を適用しました').first().waitFor();
  ok(true, 'valid settings are applied');
  await r1.locator('#remote-ext').locator('#ext-port').fill('47821');

  // pairing dialog
  await r1.locator('#remote-devices').scrollIntoViewIfNeeded();
  ok((await r1.locator('#remote-devices').getByTestId('device-row').count()) === 2, 'devices list shows the two paired devices');
  await r1.getByTestId('pair-role').selectOption('addOnly');
  await r1.getByTestId('add-device').click();
  const pd = r1.getByRole('dialog');
  await pd.getByTestId('pair-offer').waitFor();
  ok((await pd.getByTestId('pair-qr').locator('svg').count()) === 1, 'pairing dialog draws a QR code (local SVG)');
  const code = await pd.getByTestId('pair-code').inputValue();
  ok(/^mydl1:[A-Za-z0-9_-]+$/.test(code), 'and shows the offer as copyable text');
  const c1 = await pd.getByTestId('pair-countdown').textContent();
  ok(/有効期限まで \d+:\d\d/.test(c1), 'countdown to expiry is shown: ' + c1.trim());
  await r1.waitForTimeout(2100);
  const c2 = await pd.getByTestId('pair-countdown').textContent();
  ok(c2 !== c1, 'countdown ticks: ' + c2.trim());
  ok((await pd.textContent()).includes('追加のみ'), 'dialog states the chosen role');
  const stored = await r1.evaluate((c) => JSON.stringify([localStorage, sessionStorage]).includes(c.slice(8, 40)) || location.href.includes(c.slice(8, 40)), code);
  ok(!stored, 'the code is not in localStorage, sessionStorage or the URL');
  await r1.evaluate(() => window.__mock.pairDevice('タブレット (居間)'));
  await pd.waitFor({ state: 'detached' });
  await r1.locator('[aria-live=polite]').getByText('タブレット (居間) を追加しました').first().waitFor();
  ok(true, 'dialog closed and toasted when the device appeared');
  ok((await r1.locator('#remote-devices').getByTestId('device-row').count()) === 3, 'new device is in the list');
  ok(!(await r1.evaluate(() => /mydl1:[A-Za-z0-9_-]{20,}/.test(document.documentElement.innerHTML) || [...document.querySelectorAll('textarea,input')].some((e) => /mydl1:[A-Za-z0-9_-]{20,}/.test(e.value)))), 'the code is gone from the page after the dialog closed');
  // cancel
  await r1.getByTestId('add-device').click();
  await r1.getByRole('dialog').getByTestId('pair-offer').waitFor();
  await r1.getByTestId('pair-cancel').click();
  await r1.getByRole('dialog').waitFor({ state: 'detached' });
  await r1.waitForFunction(() => window.__mock.offer() === null, null, { timeout: 3000 });
  ok(true, 'cancel closes the offer at the backend');
  // expiry (short-lived offers are covered in the next page)

  // rename, role, revoke
  const row = r1.locator('#remote-devices').getByTestId('device-row').filter({ hasText: '出先のノート PC' });
  await row.getByLabel('出先のノート PC の権限').selectOption('addOnly');
  await r1.waitForFunction(() => window.__mock.callLog.some((c) => c.cmd === 'update_device' && c.args.role === 'addOnly'));
  ok(true, 'role change is sent');
  await row.getByRole('button', { name: '名前を変更' }).click();
  await r1.locator('#remote-devices').getByLabel('端末の名前').fill('出先のノート PC (新)');
  await r1.locator('#remote-devices').getByRole('button', { name: '保存' }).click();
  await r1.locator('#remote-devices').getByText('出先のノート PC (新)').waitFor();
  ok(true, 'rename works');
  await r1.locator('#remote-devices').getByRole('button', { name: '出先のノート PC (新) を取り消す' }).click();
  const cd = r1.getByRole('dialog');
  ok((await cd.textContent()).includes('操作できなくなります') && (await cd.textContent()).includes('新しいペアリングが必要'), 'revoke confirmation says what revoking does');
  await cd.getByRole('button', { name: '取り消す' }).click();
  await r1.locator('[aria-live=polite]').getByText('出先のノート PC (新) を取り消しました').first().waitFor();
  await r1.locator('#remote-devices').getByText('出先のノート PC (新)').waitFor({ state: 'detached' });
  ok(true, 'revoked device is gone from the list');

  // add a PC by pasting a code
  const hostsGrp = r1.locator('#remote-hosts');
  await hostsGrp.scrollIntoViewIfNeeded();
  await hostsGrp.locator('#host-devname').fill('私のデスクトップ');
  await hostsGrp.locator('#host-code').fill('hello');
  await hostsGrp.getByTestId('host-check').click();
  await hostsGrp.getByRole('alert').waitFor();
  ok((await hostsGrp.getByRole('alert').textContent()).includes('mydl1:'), 'a garbage code is explained and nothing is paired');
  await hostsGrp.locator('#host-code').fill('mydl1:' + 'A'.repeat(40));
  await hostsGrp.getByTestId('host-check').click();
  await hostsGrp.getByText('not valid').or(hostsGrp.getByText('正しくありません')).first().waitFor();
  ok(true, 'a well-shaped but undecodable code is refused by inspect_pairing_code');
  await hostsGrp.locator('#host-code').fill(mkCode({ exp: Math.floor(Date.now() / 1000) - 5 }));
  await hostsGrp.getByTestId('host-check').click();
  await hostsGrp.getByText('期限').or(hostsGrp.getByText('expired')).first().waitFor();
  ok(true, 'an expired code is refused with the backend text: ' + (await hostsGrp.getByRole('alert').textContent()).trim());
  ok((await r1.evaluate(() => window.__mock.callLog.filter((c) => c.cmd === 'pair_with_host').length)) === 0, 'pair_with_host was not called for garbage or expired codes');
  const good = mkCode({ role: 'addOnly' });
  await hostsGrp.locator('#host-code').fill(good);
  await hostsGrp.getByTestId('host-check').click();
  const conf = hostsGrp.getByTestId('host-confirm');
  await conf.waitFor();
  ok((await conf.textContent()).includes('図書室のタブレット PC') && (await conf.textContent()).includes('追加のみ') && (await conf.textContent()).includes('有効期限'), 'the confirmation names the PC, the role and the expiry: ' + (await conf.textContent()).trim());
  ok((await r1.evaluate(() => window.__mock.callLog.filter((c) => c.cmd === 'pair_with_host').length)) === 0, 'nothing is paired before the user confirms');
  await hostsGrp.getByRole('button', { name: 'やめる' }).click();
  ok((await conf.count()) === 0, 'backing out keeps the code and pairs nothing');
  await hostsGrp.getByTestId('host-check').click();
  await hostsGrp.getByTestId('host-pair').click();
  await r1.locator('[aria-live=polite]').getByText('図書室のタブレット PC とペアリングしました').first().waitFor();
  ok((await hostsGrp.getByTestId('host-row').count()) === 4, 'the new PC is listed');
  ok((await hostsGrp.locator('#host-code').inputValue()) === '', 'the pasted code is cleared after pairing');
  await hostsGrp.locator('#host-code').fill(good);
  await hostsGrp.getByTestId('host-check').click();
  await hostsGrp.getByTestId('host-pair').click();
  await hostsGrp.getByText('すでに使われ').or(hostsGrp.getByText('already used')).first().waitFor();
  ok(true, 'a used code is refused');
  await hostsGrp.locator('#host-code').fill('');
  // forget with confirmation
  await hostsGrp.getByRole('button', { name: '図書室のタブレット PC を削除' }).click();
  ok((await r1.getByRole('dialog').textContent()).includes('相手の PC'), 'forgetting asks for confirmation and mentions the other PC');
  await r1.getByRole('dialog').getByRole('button', { name: '削除' }).click();
  await r1.locator('[aria-live=polite]').getByText('図書室のタブレット PC を削除しました').first().waitFor();
  ok((await hostsGrp.getByTestId('host-row').count()) === 3, 'forgotten PC is gone');

  // browser extension
  const ext = r1.locator('#remote-ext');
  await ext.scrollIntoViewIfNeeded();
  ok(await ext.getByTestId('ext-pair').isDisabled(), 'extension pairing is disabled while the endpoint is off');
  await ext.getByRole('switch').click();
  await ext.getByTestId('ext-pair').waitFor();
  await r1.waitForFunction(() => !document.querySelector('#remote-ext [data-testid=ext-pair]')?.disabled);
  await ext.getByTestId('ext-pair').click();
  await ext.getByTestId('ext-code').waitFor();
  ok(/^[A-Z2-9]{8}$/.test(await ext.getByTestId('ext-code').textContent()), 'extension code has 8 characters');
  ok(/有効期限まで \d+:\d\d/.test(await ext.getByTestId('ext-countdown').textContent()), 'extension code shows a countdown');
  await r1.evaluate(() => window.__mock.pairExtension('Chrome'));
  await r1.locator('[aria-live=polite]').getByText('拡張 Chrome を登録しました').first().waitFor({ timeout: 6000 });
  await ext.getByTestId('ext-row').waitFor();
  ok((await ext.getByTestId('ext-code').count()) === 0, 'the code is dropped once the extension connected');
  await ext.getByRole('button', { name: 'Chrome を取り消す' }).click();
  ok((await r1.getByRole('dialog').textContent()).includes('すぐにこの PC へリンクを送れなくなります'), 'extension revoke asks for confirmation');
  await r1.getByRole('dialog').getByRole('button', { name: '取り消す' }).click();
  await ext.getByTestId('ext-empty').waitFor();
  ok(true, 'extension revoked');

  // remote off: pairing is blocked and explained
  await grp.getByRole('switch').click();
  await r1.waitForFunction(() => document.querySelector('#remote [data-testid=remote-status]') === null);
  ok(await r1.getByTestId('add-device').isDisabled(), 'adding a device is disabled while remote control is off');
  ok((await r1.locator('#remote-devices').textContent()).includes('遠隔操作がオフです'), 'and says why');
  await r1.close();

  // pending error in settings
  const r5 = await newPage('?loggedin=1&speed=1&watchtimer=0');
  await r5.getByRole('button', { name: '設定', exact: true }).click();
  const hg = r5.locator('#remote-hosts');
  await hg.getByTestId('pending-error').waitFor();
  ok((await hg.getByTestId('pending-error').textContent()).includes('7 日以内'), 'settings: the PC list shows the pending error');
  await hg.getByTestId('pending-error').getByRole('button', { name: '閉じる' }).click();
  await hg.getByTestId('pending-error').waitFor({ state: 'detached' });
  ok(true, 'settings: dismissing removes it');
  await r5.close();

  // offers expire: short-lived mock offers
  const r2 = await newPage('?loggedin=1&speed=1&watchtimer=0&pairttl=3');
  await r2.getByRole('button', { name: '設定', exact: true }).click();
  await r2.getByTestId('add-device').click();
  const d2 = r2.getByRole('dialog');
  await d2.getByTestId('pair-offer').waitFor();
  await d2.getByText('期限が切れました').waitFor({ timeout: 8000 });
  ok((await d2.getByTestId('pair-code').inputValue()) === '', 'when the offer expires the code is cleared from the dialog');
  await d2.getByTestId('pair-renew').click();
  await d2.getByText(/有効期限まで/).waitFor();
  ok(true, 'a new code can be made after expiry');
  await r2.close();

  // no tailnet
  const r3 = await newPage('?loggedin=1&speed=1&watchtimer=0&tailnet=0');
  await r3.getByRole('button', { name: '設定', exact: true }).click();
  await r3.locator('#remote').getByTestId('remote-status').waitFor();
  ok((await r3.locator('#remote').getByTestId('remote-status').getAttribute('data-state')) === 'no_tailnet', 'no tailnet: status says Tailscale is not running');
  ok((await r3.locator('#remote').textContent()).includes('自動でもう一度確認'), 'and that it is checked again automatically');
  ok(await r3.getByTestId('add-device').isDisabled(), 'adding a device is disabled without a tailnet');
  await r3.close();

  // English
  const r4 = await newPage('?loggedin=1&speed=1&watchtimer=0&lang=en');
  await r4.getByTestId('target-switcher').click();
  ok((await r4.getByRole('menu').textContent()).includes('Offline'), 'English switcher');
  await r4.getByTestId(`host-${HOST_STUDY}`).click();
  await r4.getByTestId('remote-banner').getByText('Operating: 書斎のデスクトップ').waitFor();
  ok(true, 'English banner; the PC\'s own (English) language setting did not change this screen');
  await r4.close();

  // ---- Android layout
  const a1 = await newPage('?platform=android&speed=1&watchtimer=0&lang=ja', { width: 412, height: 915 }, { isMobile: true, hasTouch: true, deviceScaleFactor: 2 });
  await a1.getByTestId('first-run').waitFor();
  ok(await a1.getByTestId('mobile-app').isVisible(), 'Android layout is used when platform is android');
  ok(await a1.getByTestId('scan-qr').isDisabled(), 'the QR scan hook is shown but not available yet');
  ok((await a1.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)), 'no horizontal overflow at phone width');
  ok(!(await a1.locator('main').textContent()).includes('この PC を'), 'first run has no this-PC target');
  // Before any PC is paired the phone has nothing to ask: no command of a PC
  // may be sent to it (the real app answers "Command … not found").
  await a1.waitForTimeout(1200);
  ok((await a1.getByText(/not found/i).count()) === 0, 'first run asks the phone for no PC data (no "not found" errors)');
  for (const tab of ['監視', '設定', 'ダウンロード']) {
    const b = a1.getByRole('button', { name: tab, exact: true }).last();
    if (await b.count()) { await b.click(); await a1.waitForTimeout(500); }
  }
  ok((await a1.getByText(/not found/i).count()) === 0, 'switching tabs before pairing asks the phone for no PC data either');
  const pcCalls = await a1.evaluate(() => Object.keys(window.__mock.calls).filter((c) => /^(get_settings|get_account|list_packages|list_watches|get_api_status)$/.test(c)));
  ok(pcCalls.length === 0, 'none of the PC commands were called on the phone: ' + JSON.stringify(pcCalls));
  await a1.getByTestId('first-run').waitFor();
  await a1.locator('#fr-code').fill(mkCode({ hostName: '書斎のデスクトップ' }));
  await a1.locator('#fr-name').fill('わたしのスマートフォン');
  await a1.getByTestId('first-check').click();
  await a1.getByTestId('first-confirm').waitFor();
  ok((await a1.getByTestId('first-confirm').textContent()).includes('書斎のデスクトップ'), 'Android first run asks for confirmation naming the PC');
  await a1.getByTestId('first-pair').click();
  await a1.getByTestId('m-fab').waitFor();
  ok(await a1.evaluate(() => window.__mock.attached() !== null), 'Android attaches to the new host');
  ok((await a1.getByTestId('target-name').textContent()) === '書斎のデスクトップ', 'after pairing the new PC is the target');
  await a1.getByTestId('target-switcher').click();
  ok((await a1.getByRole('menu').getByRole('menuitemradio').count()) === 1, 'the switcher has no "this PC" entry on Android');
  await a1.keyboard.press('Escape');
  const sw = await a1.getByTestId('target-switcher').boundingBox();
  ok(sw.y < 20 && sw.height >= 44, 'the switcher is the first thing on screen with a large touch target');
  // share
  await a1.evaluate(() => window.__mock.emit('share:received', { text: 'お気に入り https://rapidgator.net/file/sh01abc/Shared.Story.zip.html' }));
  await a1.getByTestId('simple-text').waitFor();
  ok((await a1.getByTestId('simple-text').inputValue()).includes('Shared.Story'), 'share:received opens the add view with the shared text');
  ok((await a1.getByTestId('dest-pc').inputValue()) !== '', 'and the last-used PC is preselected');
  await a1.getByTestId('simple-send').click();
  await a1.locator('[aria-live=polite]').getByText('に送りました').first().waitFor();
  ok(true, 'shared links were sent');
  await a1.close();

  const a2 = await newPage('?platform=android&hosts=1&speed=1&watchtimer=0&lang=en', { width: 412, height: 915 });
  await a2.getByTestId('m-fab').waitFor();
  await a2.getByTestId('target-switcher').click();
  ok((await a2.getByRole('menu').getByRole('menuitemradio').count()) === 3, 'Android with three PCs: switcher lists exactly them');
  await a2.getByTestId(`host-${HOST_LIVING}`).click();
  await a2.getByTestId('offline-panel').waitFor();
  ok(true, 'Android offline PC shows the offline panel');
  await a2.getByTestId('target-switcher').click();
  await a2.getByTestId(`host-${HOST_PARENTS}`).click();
  await a2.getByTestId('addonly-view').waitFor();
  ok(true, 'Android addOnly PC shows only the add view');
  await a2.close();
  }

  console.log(errs.length ? 'console errors:\n' + errs.join('\n') : 'no console errors');
  await browser.close();
  if (errs.length) process.exit(1);
})().catch((e) => { console.error(e); process.exit(1); });
