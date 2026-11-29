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
  await wdlg.locator('#w-int').fill('10');
  await wdlg.getByText('15 分以上の整数').waitFor();
  ok((await wdlg.getByText('最短 15 分').count()) === 1, 'the 15 minute minimum is explained');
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
  await wdlg.locator('#w-int').fill('5');
  await wdlg.getByText('15 分以上の整数').waitFor();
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
  // watch this page: add-watch dialog prefilled, Escape closes only it
  await pagesList.getByRole('button', { name: 'このページを監視' }).click();
  ok((await page3.locator('#w-url').inputValue()) === 'https://scans.example.test/list/hoshifuru', 'このページを監視 opens the watch dialog prefilled with the URL');
  ok((await page3.locator('#w-dest').inputValue()) === '/home/user/Downloads', 'and the chosen destination');
  await page3.keyboard.press('Escape');
  ok((await page3.getByRole('dialog').count()) === 1 && (await page3.locator('#add-text').count()) === 1, 'Escape closes only the watch dialog');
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

  console.log(errs.length ? 'console errors:\n' + errs.join('\n') : 'no console errors');
  await browser.close();
  if (errs.length) process.exit(1);
})().catch((e) => { console.error(e); process.exit(1); });
