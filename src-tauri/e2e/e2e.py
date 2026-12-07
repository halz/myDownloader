#!/usr/bin/env python3
"""End-to-end drive of the built myDownloader app (debug build with embedded UI)
against the local mock Rapidgator, under Xvfb + openbox, via WebKitWebDriver.

usage: e2e.py <mode> where mode = keyring | nokeyring | clip | api | pages | remote
(remote: two app instances (separate HOME and data directories, one WebKitWebDriver each) and the
 mock Rapidgator; one is the host, the other the controller; they pair over the loopback test bind
 (debug builds only, MYDOWNLOADER_REMOTE_TEST_LOOPBACK=1) with the keys in files instead of the
 keychain (MYDOWNLOADER_REMOTE_SECRETS_FILE); no relay, no tailnet, nothing leaves localhost)
(api: backend commands, outage hold, Japanese text, opener permissions; no keychain)
(pages: link-list pages, page watches and AI renaming against the local mock page server and
 mock AI providers (mock_server example prints MOCK_PAGES= and MOCK_AI=); commands are driven
 through the webview, no keychain. Needs the app built with
 `cargo build -p mydownloader --features tauri/custom-protocol` and the example built with
 `cargo build -p mydownloader-core --example mock_server`)
"""
import hashlib, json, os, re, shutil, signal, sqlite3, subprocess, sys, time
sys.path.insert(0, os.path.dirname(__file__))
from wd import WD

MODE = sys.argv[1]
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "out-" + MODE)
BASE = os.path.join(HERE, "run-" + MODE)
APP = os.environ.get("APP", "/home/user/myDownloader/target/debug/mydownloader")
MOCK = "/home/user/myDownloader/target/debug/examples/mock_server"
DISPLAY = ":99"
shutil.rmtree(BASE, ignore_errors=True); shutil.rmtree(OUT, ignore_errors=True)
for d in (OUT, BASE + "/home", BASE + "/mock", BASE + "/bin", BASE + "/dest"):
    os.makedirs(d)
HOME = BASE + "/home"
DATA = HOME + "/.local/share/io.github.halz.mydownloader"
LOGDIR_GLOB = HOME + "/.local/share/io.github.halz.mydownloader/logs"
APPLOG = BASE + "/app-stderr.log"
OPENLOG = BASE + "/xdg-open.log"
procs = []
results = []

def ok(cond, msg):
    results.append((bool(cond), msg))
    print(("ok   " if cond else "FAIL ") + msg, flush=True)
    if not cond:
        raise SystemExit(f"FAILED: {msg}")

def spawn(cmd, **kw):
    p = subprocess.Popen(cmd, **kw); procs.append(p); return p

env = dict(os.environ, DISPLAY=DISPLAY, HOME=HOME, TAURI_WEBVIEW_AUTOMATION="true",
           PATH=BASE + "/bin:" + os.environ["PATH"], WEBKIT_DISABLE_COMPOSITING_MODE="1")
env.pop("XDG_DATA_HOME", None)
if MODE in ("nokeyring", "clip", "api", "pages", "remote"):
    env.pop("DBUS_SESSION_BUS_ADDRESS", None)

# fake xdg-open (records what the opener plugin asks for) and an app wrapper capturing stderr
open(BASE + "/bin/xdg-open", "w").write(f"#!/bin/sh\necho \"$@\" >> {OPENLOG}\n")
os.chmod(BASE + "/bin/xdg-open", 0o755)
open(BASE + "/bin/app", "w").write(f"#!/bin/sh\nexec {APP} \"$@\" 2>> {APPLOG}\n")
os.chmod(BASE + "/bin/app", 0o755)

# ---------------------------------------------------------------- stack
subprocess.run("pkill -f 'Xvfb :99'; pkill WebKitWebDriver; pkill -f target/debug/mydownloader; pkill openbox; pkill xterm; pkill xclip; true", shell=True)
time.sleep(0.5)
spawn(["Xvfb", DISPLAY, "-screen", "0", "1280x800x24", "-nolisten", "tcp"], stderr=subprocess.DEVNULL)
time.sleep(1)
spawn(["openbox"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
mock = spawn([MOCK, BASE + "/mock", "60"], stdout=subprocess.PIPE, text=True)
api = mock.stdout.readline().strip().split("=", 1)[1]
pages_root = mock.stdout.readline().strip().split("=", 1)[1]
ai_root = mock.stdout.readline().strip().split("=", 1)[1]
print("mock api:", api, "pages:", pages_root, "ai:", ai_root)
env["MYDOWNLOADER_API_BASE"] = api
env["MYDOWNLOADER_AI_ANTHROPIC_BASE"] = ai_root
manifest = {m["id"]: m for m in json.load(open(BASE + "/mock/manifest.json"))}
if MODE == "remote":
    # Two instances: each driver process hands its own environment to its app.
    HOME2 = BASE + "/home2"; os.makedirs(HOME2)
    DATA2 = HOME2 + "/.local/share/io.github.halz.mydownloader"
    APPLOG2 = BASE + "/app2-stderr.log"
    open(BASE + "/bin/app2", "w").write(f"#!/bin/sh\nexec {APP} \"$@\" 2>> {APPLOG2}\n")
    os.chmod(BASE + "/bin/app2", 0o755)
    env.update(MYDOWNLOADER_REMOTE_TEST_LOOPBACK="1", MYDOWNLOADER_REMOTE_SECRETS_FILE=BASE + "/secrets-host.json")
    env2 = dict(env, HOME=HOME2, MYDOWNLOADER_REMOTE_SECRETS_FILE=BASE + "/secrets-ctl.json")
    spawn(["WebKitWebDriver", "--port=4445"], env=env2, stdout=open(BASE + "/driver2.log", "w"), stderr=subprocess.STDOUT)
spawn(["WebKitWebDriver", "--port=4444"], env=env, stdout=open(BASE + "/driver.log", "w"), stderr=subprocess.STDOUT)
time.sleep(1)

def xshot(name):
    subprocess.run(["import", "-display", DISPLAY, "-window", "root", f"{OUT}/{name}.png"], check=True)

def xdo(*a):
    return subprocess.run(["xdotool", *a], env=env, capture_output=True, text=True).stdout.strip()

def focus_app():
    win = app_window()
    xdo("windowmap", win); xdo("windowraise", win); xdo("windowfocus", "--sync", win)
    if xdo("getwindowfocus") != win:
        g = xdo("getwindowgeometry", "--shell", win)
        vals = dict(l.split("=") for l in g.splitlines())
        xdo("mousemove", str(int(vals["X"]) + 600), str(int(vals["Y"]) + 20), "click", "1")  # empty header area
    time.sleep(0.5)
    return xdo("getwindowfocus") == win

def app_window():
    ids = xdo("search", "--onlyvisible", "--name", "^myDownloader$").split()
    return ids[0] if ids else None

def ctl(path):
    import urllib.request
    return urllib.request.urlopen(api.rsplit("/api/v2", 1)[0] + "/ctl/" + path, timeout=10).read().decode()

def md5(path):
    h = hashlib.md5()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()

def set_clip(text):
    subprocess.run("pkill xclip; true", shell=True)
    p = subprocess.Popen(["xclip", "-selection", "clipboard", "-i"], stdin=subprocess.PIPE, env=env,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    p.stdin.write(text.encode()); p.stdin.close()

class App:
    def __init__(self, port=4444, wrapper="app"):
        self.port, self.wrapper = port, wrapper

    def start(self):
        self.w = WD(self.port)
        self.w.start(BASE + "/bin/" + self.wrapper)
        w = self.w
        try:
            w.wait(lambda: w.js("return !!window.__TAURI_INTERNALS__ && !!document.querySelector('nav')"), 30, "UI")
        except TimeoutError:
            print("DEBUG page:", w.js("return [location.href, !!window.__TAURI_INTERNALS__, document.body && document.body.innerHTML.slice(0,400)]"))
            raise
        # record failed IPC calls and unhandled rejections for the report
        w.js("""window.__errs=[]; const i=window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
          window.__TAURI_INTERNALS__.invoke=(c,a,o)=>i(c,a,o).catch(e=>{window.__errs.push(c+': '+String(e));throw e});
          window.addEventListener('unhandledrejection',e=>window.__errs.push('unhandled: '+String(e.reason)));
          window.addEventListener('error',e=>window.__errs.push('error: '+e.message));""")
        return w
    def errs(self):
        return self.w.js("return window.__errs")

def click_text(w, text, tag="button", exact=True):
    cond = f"normalize-space(.)='{text}'" if exact else f"contains(normalize-space(.),'{text}')"
    el = w.wait(lambda: w.find(xpath=f"//{tag}[{cond}]"), 10, f"{tag} '{text}'")
    w.click(el)

def setval(w, css, value):
    w.wait(lambda: w.find(css=css), 10, css)
    w.js("""const e=document.querySelector(arguments[0]);
      const p=e instanceof HTMLTextAreaElement?HTMLTextAreaElement.prototype:HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(p,'value').set.call(e,arguments[1]);
      e.dispatchEvent(new Event('input',{bubbles:true}));""", css, value)

def ctx(w, css):
    w.js("""const e=document.querySelector(arguments[0]); const r=e.getBoundingClientRect();
      e.dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,cancelable:true,button:2,clientX:r.x+30,clientY:r.y+10}));""", css)

def packages(w): return w.invoke("list_packages")
def items(w): return [i for p in packages(w) for i in p["items"]]
def item(w, name): return next(i for i in items(w) if i["name"] == name)
def item_by_id(w, iid): return next(i for i in items(w) if i["id"] == iid)

def wait_done(w, names, timeout=120):
    w.wait(lambda: all(item(w, n)["state"] == "completed" for n in names), timeout, f"{names} completed")

def login(w, pw, expect_err=None):
    if not w.find_all(css="#login-email"):
        click_text(w, "ログイン", exact=False, tag="button")  # header badge / button
    setval(w, "#login-email", "test@example.com")
    setval(w, "#login-pw", pw)
    el = w.find(css="#login-pw"); w.keys(el, "")  # Enter submits

def clip_phase(a, w):
    # ---- clipboard monitor
    def dialog_text():
        return w.js("""const d=[...document.querySelectorAll('[role=dialog]')].find(x=>x.innerText.includes('リンクを追加')); if(!d) return null;
          return d.innerText+' '+[...d.querySelectorAll('textarea,input')].map(e=>e.value+' '+(e.getAttribute('aria-label')||'')).join(' ')""")
    def close_dialog():
        if dialog_text() is not None:
            w.js("document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}))")
            w.js("document.querySelector('[role=dialog] button[aria-label=Close]')?.click()")
            w.wait(lambda: dialog_text() is None, 5, "dialog closed")
    time.sleep(3)
    ok(dialog_text() is None, "content already on the clipboard at startup is not published")
    xt = subprocess.Popen(["xterm", "-fa", "monospace", "-fs", "10", "-geometry", "40x10+700+500"], env=env); procs.append(xt)
    time.sleep(1.5)
    xdo("windowactivate", "--sync", xdo("search", "--class", "xterm").split()[0]); time.sleep(0.5)
    L2 = "https://rapidgator.net/file/77777777777777777777777777777777/copied-elsewhere.rar.html"
    set_clip("look at this: " + L2)
    w.wait(lambda: dialog_text() and "copied-elsewhere" in dialog_text(), 8, "clipboard:links opens the add dialog")
    ok(True, "link copied in another app (app unfocused) -> clipboard:links -> add dialog opened with the text")
    ok(xdo("getwindowfocus") != app_window(), "monitor did not steal focus (another window still focused)")
    xshot("12-clipboard-event")
    close_dialog()
    # focused: external change must be ignored
    ok(focus_app(), "app window focused via X"); time.sleep(2.2)
    set_clip("while focused " + "https://rapidgator.net/file/88888888888888888888888888888888/focused.rar.html")
    time.sleep(3.5)
    ok(dialog_text() is None, "clipboard change while the app window is focused is ignored")
    if packages(w):
        # UI copy-links while focused
        ctx(w, "[role=row][aria-expanded]")
        click_text(w, "リンクをコピー", tag="button", exact=False)
        time.sleep(3.5)
        cb = subprocess.run(["xclip", "-selection", "clipboard", "-o"], env=env, capture_output=True, text=True).stdout
        ok("rapidgator.net/file/" in cb and dialog_text() is None, f"UI 'copy links' wrote the clipboard ({cb.strip()[:60]!r}...) without re-triggering the monitor")
    # unfocused again, switch monitor off -> nothing; on -> baseline only
    xdo("windowactivate", "--sync", xdo("search", "--class", "xterm").split()[0]); time.sleep(2.2)
    s = w.invoke("get_settings"); s["clipboardMonitor"] = False; w.invoke("set_settings", settings=s)
    set_clip("off " + "https://rapidgator.net/file/99999999999999999999999999999999/off.rar.html"); time.sleep(3)
    ok(dialog_text() is None, "monitor off: nothing published")
    s["clipboardMonitor"] = True; w.invoke("set_settings", settings=s); time.sleep(3)
    ok(dialog_text() is None, "switching the monitor on does not publish the current clipboard content")
    L5 = "https://rapidgator.net/file/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/after-on.rar.html"
    set_clip(L5)
    w.wait(lambda: dialog_text() and "after-on" in dialog_text(), 8, "event after switching on")
    ok(True, "monitor on again: next change is published")
    close_dialog()
    return

def run_api_mode(a, w):
    ok(w.js("return location.protocol") == "tauri:", "page is served by the Tauri protocol")
    w.invoke("login", email="test@example.com", password="secret", code=None, remember=False)
    w.wait(lambda: not w.find_all(css="[role=dialog]"), 15, "login dialog closed")
    st = w.invoke("get_api_status")
    ok(st == {"available": True, "message": None, "retryAt": None}, f"get_api_status when healthy: {st}")
    ok(w.invoke("get_settings")["connectionsPerFile"] == 1, "default connectionsPerFile is 1")
    w.js("""window.__ev=[]; const cb=window.__TAURI_INTERNALS__.transformCallback(e=>window.__ev.push(e.payload));
      window.__TAURI_INTERNALS__.invoke('plugin:event|listen',{event:'api:status',target:{kind:'Any'},handler:cb});""")

    # ---- Japanese text next to a link must not hang the add dialog (it used to panic)
    click_text(w, "リンクを追加", exact=False)
    jp = ("こちら→https://rapidgator.net/file/11111111111111111111111111111111/backup-small.bin.htmlです\n"
          "https://rapidgator.net/file/22222222222222222222222222222222/バックアップ\n"
          "https://rapidgator.net/file/33333333333333333333333333333333/photos.zip。次のリンク")
    setval(w, "#add-text", jp)
    click_text(w, "リンクを確認")
    w.wait(lambda: len(w.find_all(css="[role=table] label")) == 3, 20, "3 checked rows (no hang)")
    ok(True, "Japanese text around links: check_links answered, three rows listed (no hang)")
    xshot("20-japanese-links")
    w.js("document.querySelector('[role=dialog] button[aria-label=Close]')?.click()")
    time.sleep(0.5)
    direct = w.invoke("check_links", text=jp, destDir=None, readPages=True)["links"]
    ok(len(direct) == 3 and direct[0]["name"] == "backup-small.bin", f"check_links via IPC returns names without the Japanese tail: {[d['name'] for d in direct]}")
    for bad in ("relative/dir", "~nobody/x"):
        try:
            w.invoke("add_package", name="x", destDir=bad, password=None, autoStart=False,
                     links=[{"url": "u", "fileId": "44444444444444444444444444444444", "name": "n", "size": 1, "relativeDir": "", "sourceUrl": None}], packageSubfolder=False)
            ok(False, f"relative destination {bad!r} must be rejected")
        except RuntimeError as e:
            ok("full path" in str(e), f"relative destination rejected: {str(e)[:80]}")

    # ---- backend reveal commands, with the opener permissions removed
    dest = BASE + "/dest/api"
    pid = w.invoke("add_package", name="api-pkg", destDir=dest, password=None, autoStart=True,
                   links=[{"url": "u", "fileId": "44444444444444444444444444444444", "name": "notes.txt", "size": 4321, "relativeDir": "sub"}], packageSubfolder=False)
    w.wait(lambda: item(w, "notes.txt")["state"] == "completed", 30, "notes.txt completed")
    it = item(w, "notes.txt")
    ok(it["verified"] is True, "completed item with a matching MD5 is verified=true")
    open(OPENLOG, "w").close()
    w.invoke("reveal_item", id=it["id"]); time.sleep(1.0)
    log = open(OPENLOG).read()
    ok(dest + "/sub" in log, f"reveal_item reached the OS file manager with the real path: {log.strip()!r}")
    open(OPENLOG, "w").close()
    w.invoke("open_package_dir", packageId=pid); time.sleep(1.0)
    log = open(OPENLOG).read()
    ok(dest in log, f"open_package_dir opened the destination folder: {log.strip()!r}")
    os.remove(dest + "/sub/notes.txt"); open(OPENLOG, "w").close()
    w.invoke("reveal_item", id=it["id"]); time.sleep(1.0)
    ok(dest + "/sub" in open(OPENLOG).read(), "reveal_item for a missing file opens its folder instead")
    # ---- batch rename of a finished file through the shell
    rdest = BASE + "/dest/rename"
    rpid = w.invoke("add_package", name="rename-pkg", destDir=rdest, password=None, autoStart=True,
                    links=[{"url": "u", "fileId": "44444444444444444444444444444444", "name": "notes.txt", "size": 4321, "relativeDir": ""}], packageSubfolder=True)
    w.wait(lambda: any(i["state"] == "completed" for p in packages(w) if p["id"] == rpid for i in p["items"]), 30, "rename-pkg completed")
    ri = next(i for p in packages(w) if p["id"] == rpid for i in p["items"])
    ok(os.path.exists(rdest + "/rename-pkg/notes.txt"), "package folder: the file landed in <destDir>/<package name>/")
    opts = dict(find="notes", replace="memo", regex=False, caseSensitive=True)
    pv = w.invoke("preview_rename", ids=[ri["id"]], options=opts)
    ok(pv[0]["status"] == "ok" and pv[0]["newName"] == "memo.txt" and os.path.exists(rdest + "/rename-pkg/notes.txt"), f"preview_rename: {pv}")
    rr = w.invoke("rename_items", ids=[ri["id"]], options=opts)
    ok(rr == pv, f"rename_items agrees with the preview: {rr}")
    ok(os.path.exists(rdest + "/rename-pkg/memo.txt") and not os.path.exists(rdest + "/rename-pkg/notes.txt"), "rename_items renamed the finished file on disk")
    ok(item_by_id(w, ri["id"])["name"] == "memo.txt", "the list shows the new name")
    bad = w.invoke("rename_items", ids=[ri["id"]], options=dict(find="(", replace="x", regex=True, caseSensitive=True))
    ok(bad[0]["status"] == "invalid" and bad[0]["error"], f"invalid pattern reported per row: {bad[0]['error'][:60]!r}")
    for cmd, args in (("plugin:opener|open_path", {"path": "/tmp"}),
                      ("plugin:opener|reveal_item_in_dir", {"paths": ["/etc/hostname"]}),
                      ("plugin:opener|open_url", {"url": "https://example.com"})):
        try:
            w.invoke(cmd, **args); ok(False, f"{cmd} must not be allowed from the webview")
        except RuntimeError as e:
            ok("not allowed" in str(e).lower() or "permission" in str(e).lower(), f"{cmd} is denied to the webview: {str(e)[:90]}")
    try:
        w.invoke("reveal_item", id=999999); ok(False, "unknown id rejected")
    except RuntimeError as e:
        ok("no longer exists" in str(e), f"reveal_item with an unknown id rejects: {e}")
    open(OPENLOG, "w").close()
    w.invoke("open_log_dir"); time.sleep(0.7)
    ok("logs" in open(OPENLOG).read(), "open_log_dir still works from Rust")

    # ---- the synchronous commands run on the shell's main thread, outside any runtime
    ids_now = [i["id"] for i in items(w)]
    for cmd, kw in (("start_items", dict(ids=ids_now)), ("retry_items", dict(ids=ids_now)), ("start_all", {}),
                    ("clear_completed", {}), ("ai_retry_items", dict(ids=ids_now)), ("get_ai_key_status", {}),
                    ("list_watches", {}), ("list_packages", {}), ("get_api_status", {}), ("resume_api", {}),
                    ("get_account", {}), ("get_settings", {})):
        try:
            w.invoke(cmd, **kw); ok(True, f"synchronous command {cmd} answered")
        except RuntimeError as e:
            ok(False, f"synchronous command {cmd} failed: {e}")
    s0 = w.invoke("get_settings")
    ok(w.invoke("set_settings", settings=s0)["maxConcurrentDownloads"] == s0["maxConcurrentDownloads"], "set_settings (synchronous) round trip")
    st = w.invoke("set_ai_key", provider="openai_compatible", key="e2e-temp")
    ok(st["openaiCompatible"] is True, "set_ai_key (synchronous)")
    ok(w.invoke("set_ai_key", provider="openai_compatible", key="")["openaiCompatible"] is False, "set_ai_key removes the key")
    # ---- API outage: the queue is held, nothing hammers the API, resume ends it
    ctl("fail/503/100000/file/download")
    d0 = int(ctl("count/file/download"))
    links = [{"url": "u", "fileId": m["id"], "name": m["name"], "size": m["size"], "relativeDir": ""} for m in manifest.values()]
    pid2 = w.invoke("add_package", name="outage", destDir=BASE + "/dest/outage", password=None, links=links, autoStart=True, packageSubfolder=False)
    w.wait(lambda: w.invoke("get_api_status")["available"] is False, 20, "api hold")
    st = w.invoke("get_api_status")
    ok(st["message"] and st["retryAt"] and st["retryAt"] > time.time() + 30, f"hold visible via get_api_status: {st}")
    xshot("21-api-hold")
    time.sleep(4)
    n = int(ctl("count/file/download")) - d0
    sts = sorted(i["state"] for i in items(w) if i["name"] in [m["name"] for m in manifest.values()] and i["packageId"] == pid2)
    time.sleep(2)
    n_later = int(ctl("count/file/download")) - d0
    # items already running when the outage starts each make their 3 tries (3 slots => at most 9), then silence
    ok(3 <= n <= 9 and n % 3 == 0 and n_later == n, f"4 queued items, 3 slots, API down: {n} file/download requests in total (3 tries per item that was already running), none after the hold started ({n_later})")
    ok(all(s == "queued" for s in sts), f"items stay queued (not failed): {sts}")
    evs = w.js("return window.__ev")
    ok(evs and evs[-1]["available"] is False, f"api:status event delivered: {evs[-1] if evs else None}")
    st = w.invoke("resume_api")
    time.sleep(3)
    n2 = int(ctl("count/file/download")) - d0
    ok(n2 == n + 3, f"resume_api with the outage still on: a single probe item (3 more tries), total {n2}")
    ok(w.invoke("get_api_status")["available"] is False, "still held after a failed probe")
    ctl("fail/503/0/file/download")
    w.invoke("resume_api")
    w.wait(lambda: all(i["state"] == "completed" for i in items(w) if i["packageId"] == pid2), 120, "outage package completes after resume")
    ok(w.invoke("get_api_status")["available"] is True, "hold released after a successful probe")
    evs = w.js("return window.__ev")
    ok(evs[-1]["available"] is True and any(e["available"] is False for e in evs), f"api:status events: {[e['available'] for e in evs]}")
    ok(all(i["verified"] for i in items(w) if i["packageId"] == pid2), "all outage-package files verified by MD5")
    for m in manifest.values():
        path = f"{BASE}/dest/outage/{m['name']}"
        ok(os.path.exists(path) and md5(path) == m["md5"], f"bytes identical after the outage: {m['name']}")
    xshot("22-after-resume")

    # ---- one file the API keeps failing on must not block the others
    bad = "11111111111111111111111111111111"
    ctl(f"failfile/503/{bad}/file/download")
    links3 = [{"url": "u", "fileId": m["id"], "name": m["name"], "size": m["size"], "relativeDir": ""} for m in manifest.values()]
    base_bad = int(ctl(f"filecount/{bad}/file/download"))  # earlier packages used this file too
    t0 = time.time()
    pid3 = w.invoke("add_package", name="one-bad-file", destDir=BASE + "/dest/badfile", password=None, links=links3, autoStart=True, packageSubfolder=False)
    good3 = lambda: [i for i in items(w) if i["packageId"] == pid3 and i["fileId"] != bad]
    w.wait(lambda: len(good3()) == 3 and all(i["state"] == "completed" for i in good3()), 150, "the healthy files complete although one file fails")
    t_good = time.time() - t0
    w.wait(lambda: next(i for i in items(w) if i["packageId"] == pid3 and i["fileId"] == bad)["state"] == "failed", 60, "the failing file ends as failed")
    badit = next(i for i in items(w) if i["packageId"] == pid3 and i["fileId"] == bad)
    n_bad = int(ctl(f"filecount/{bad}/file/download")) - base_bad
    time.sleep(3)
    ok(int(ctl(f"filecount/{bad}/file/download")) - base_bad == n_bad, "no further requests for the failed file")
    ok(n_bad <= 6, f"the failing file got {n_bad} file/download requests in total (2 x 3 tries at most), all three healthy files completed after {t_good:.0f} s (the 24 MB one is throttled to ~90 s by the mock)")
    ok(badit["error"], f"the failing file shows the API's message: {badit['error']!r}")
    ok(w.invoke("get_api_status")["available"] is True, "no hold banner afterwards")
    ok(all(i["verified"] for i in good3()), "healthy files verified by MD5")
    for m in manifest.values():
        if m["id"] != bad:
            ok(md5(f"{BASE}/dest/badfile/{m['name']}") == m["md5"], f"bytes identical next to the failing file: {m['name']}")
    xshot("23-one-bad-file")
    ctl(f"failfile/0/{bad}/file/download")
    print("page-side IPC errors:", a.errs())


def png_bytes(w=64, h=96):
    import struct, zlib
    raw = b"".join(b"\x00" + bytes(v for x in range(w) for v in ((x * 4) % 256, (y * 2) % 256, 128)) for y in range(h))
    def chunk(t, d):
        c = struct.pack(">I", len(d)) + t + d
        return c + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")

def zip_with_cover(path):
    import zipfile
    with zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as z:
        z.writestr("002.png", png_bytes(48, 64))
        z.writestr("001.png", png_bytes(64, 96))
    return open(path, "rb").read()

def http(method, url, body=None):
    import urllib.request
    r = urllib.request.Request(url, data=body, method=method)
    return urllib.request.urlopen(r, timeout=20).read().decode()

def page_html(title, ids):
    links = "\n".join(f'<a href="https://rapidgator.net/file/{i}/x.zip.html?a=1&amp;b=2">{i}</a>' for i in ids)
    return f'<html><head><meta charset="Shift_JIS"><title>{title}</title></head><body>{links}</body></html>'

def run_pages_mode(a, w):
    import urllib.parse
    api_root = api.rsplit("/api/v2", 1)[0]
    w.invoke("login", email="test@example.com", password="secret", code=None, remember=False)
    ev_log = "window.__ev=[]; for (const n of ['watches:added','watches:changed','downloads:changed']) { const cb=window.__TAURI_INTERNALS__.transformCallback(e=>window.__ev.push([n,e.payload])); window.__TAURI_INTERNALS__.invoke('plugin:event|listen',{event:n,target:{kind:'Any'},handler:cb}); }"
    w.js(ev_log)
    dest = BASE + "/dest/pages"
    os.makedirs(dest + "/Shelf", exist_ok=True)
    open(dest + "/Shelf/[Author] Sample Saga v01 [Raw].zip", "wb").write(b"x")   # already owned: volume 1

    def add_file(fid, name, data):
        http("POST", f"{api_root}/ctl/addfile/{fid}/{urllib.parse.quote(name)}", data)
    def set_page(name, html, enc="shift_jis"):
        http("POST", f"{pages_root}/ctl/pageset/{name}?enc={enc}", html.encode())

    # ---------------------------------------------------- 1. links from a page
    for i, vol in (("4101", 1), ("4102", 2)):
        add_file(i, f"Sample Saga 第{vol:02d}巻.zip", b"book-%s" % i.encode() * 300)
    title = "Sample Saga 第1-2巻 [Raw] - スキャンまとめ"
    set_page("list1", page_html(title, ["4101", "4102"]))
    url1 = f"{pages_root}/p/list1"
    res = w.invoke("check_links", text="読んでください " + url1, destDir=dest, readPages=True)
    pg = res["pages"][0]
    ok(pg["url"] == url1 and pg["error"] is None and pg["linkCount"] == 2, f"page read (Shift_JIS decoded): {pg}")
    ok("スキャンまとめ" in pg["title"] and "[Raw]" in pg["title"] and "[Raw]" not in pg["cleanTitle"] and "第1-2巻" not in pg["cleanTitle"], f"title and clean title: {pg['title']!r} -> {pg['cleanTitle']!r}")
    ls = res["links"]
    ok(len(ls) == 2 and all(l["sourceUrl"] == url1 and l["status"] == "online" for l in ls), f"links carry sourceUrl: {[(l['fileId'], l['name']) for l in ls]}")
    ok([l["titleKey"]["volume"] for l in ls] == ["1", "2"] and ls[0]["titleKey"]["title"] == "Sample Saga", f"title keys: {[l['titleKey'] for l in ls]}")
    ok([l["existsLocally"] for l in ls] == [True, False], f"existsLocally (volume 1 exists under another name in a sub-folder): {[l['existsLocally'] for l in ls]}")
    fe = w.invoke("find_existing", destDir=dest, keys=[l["titleKey"] for l in ls])
    ok(fe == [True, False], f"find_existing agrees: {fe}")
    bad = w.invoke("check_links", text=f"{pages_root}/p/missing", destDir=None, readPages=True)
    ok(bad["links"] == [] and "404" in bad["pages"][0]["error"], f"unreadable page reported: {bad['pages'][0]['error']}")
    # text from the clipboard monitor is never read as a page: nothing is fetched
    h0 = int(http("GET", f"{pages_root}/ctl/pagehits/list1"))
    nr = w.invoke("check_links", text=f"{url1} https://rapidgator.net/file/4101", destDir=dest, readPages=False)
    ok(nr["pages"] == [] and [l["fileId"] for l in nr["links"]] == ["4101"], f"readPages=false: no page, only the link written in the text: {nr['pages']} {[l['fileId'] for l in nr['links']]}")
    ok(int(http("GET", f"{pages_root}/ctl/pagehits/list1")) == h0, "readPages=false: the page server saw no request")
    pid = w.invoke("add_package", name=pg["cleanTitle"], destDir=dest + "/take", password=None, autoStart=True,
                   links=[{"url": l["url"], "fileId": l["fileId"], "name": l["name"], "size": l["size"], "relativeDir": "", "sourceUrl": l["sourceUrl"]} for l in ls[1:]], packageSubfolder=False)
    wait_done(w, ["Sample Saga 第02巻.zip"], 60)
    ok(os.path.exists(dest + "/take/Sample Saga 第02巻.zip"), "download queued from a page link completed")

    # ---------------------------------------------------- 1b. package folder, duplicate volumes
    for i, svc in (("4291", "ServiceA"), ("4292", "ServiceB")):
        add_file(i, f"[{svc}] Tale Pack 第01巻.zip", b"vol-%s" % i.encode() * 200)
    res = w.invoke("check_links", text="https://rapidgator.net/file/4291 https://rapidgator.net/file/4292", destDir=None, readPages=True)
    l1, l2 = res["links"]
    ok(l1["duplicateOf"] is None and l2["duplicateOf"] == l1["url"], f"duplicate volume marked in check_links: {[l['duplicateOf'] for l in res['links']]}")
    w.invoke("add_package", name="Folder Pack", destDir=dest + "/pk", password=None, autoStart=True,
             links=[{"url": l1["url"], "fileId": l1["fileId"], "name": l1["name"], "size": l1["size"], "relativeDir": "", "sourceUrl": None}], packageSubfolder=True)
    wait_done(w, ["[ServiceA] Tale Pack 第01巻.zip"], 60)
    ok(os.path.exists(dest + "/pk/Folder Pack/[ServiceA] Tale Pack 第01巻.zip"), "files landed in the package folder <destDir>/<package name>/")
    res = w.invoke("check_links", text="https://rapidgator.net/file/4292", destDir=dest + "/pk", readPages=True)
    ok(res["links"][0]["existsLocally"] is True, "another service's name of a volume that is there exists locally (inside the package folder)")

    # ---------------------------------------------------- 2. a watch picks up an addition
    set_page("list2", page_html("Tale of Pages 第1巻", ["4101"]))
    url2 = f"{pages_root}/p/list2"
    for call, kw in (("add_watch", dict(url=url2, destDir=dest + "/watched", intervalMinutes=5, downloadExisting=False)),):
        try:
            w.invoke(call, **kw); ok(False, "interval below 15 minutes must be rejected")
        except RuntimeError as e:
            ok("15 minutes" in str(e), f"minimum interval enforced by the backend: {e}")
    base_pk = len(packages(w))
    wp = w.invoke("add_watch", url=url2, destDir=dest + "/watched", intervalMinutes=15, downloadExisting=False)
    ok(wp["knownLinks"] == 1 and wp["addedLinks"] == 0 and wp["title"].startswith("Tale of Pages"), f"watch added, existing link only remembered: {wp}")
    ok(len(packages(w)) == base_pk, "no download from the first read")
    add_file("4103", "Tale of Pages 第02巻.zip", b"tale2" * 500)
    set_page("list2", page_html("Tale of Pages 第1-2巻", ["4101", "4103"]))
    wp = w.invoke("check_watch_now", id=wp["id"])
    ok(wp["addedLinks"] == 1 and wp["knownLinks"] == 2 and wp["lastError"] is None, f"addition picked up: {wp}")
    pk = packages(w)[-1]
    ok(pk["name"] == "Tale of Pages" and [i["fileId"] for i in pk["items"]] == ["4103"], f"one package named from the clean title: {pk['name']!r}")
    wait_done(w, ["Tale of Pages 第02巻.zip"], 60)
    ok(os.path.exists(dest + "/watched/Tale of Pages/Tale of Pages 第02巻.zip"), "watched download auto-started and finished (in the package folder, as the setting says)")
    evs = w.js("return window.__ev")
    added = [e[1] for e in evs if e[0] == "watches:added"]
    ok(added and added[-1]["count"] == 1 and added[-1]["watchId"] == wp["id"], f"watches:added event: {added}")
    ok(any(e[0] == "watches:changed" for e in evs), "watches:changed event")
    wl = w.invoke("list_watches")
    ok(len(wl) == 1 and wl[0]["id"] == wp["id"], "list_watches")
    wp2 = w.invoke("update_watch", id=wp["id"], destDir=dest + "/watched", intervalMinutes=30, enabled=False)
    ok(wp2["enabled"] is False and wp2["intervalMinutes"] == 30, "update_watch")
    try:
        w.invoke("check_watch_now", id=wp["id"]); ok(False, "a switched-off watch is not checked")
    except RuntimeError as e:
        ok("switched off" in str(e), f"disabled watch is not read: {e}")
    hits = http("GET", f"{pages_root}/ctl/pagehits/list2")
    w.invoke("remove_watch", id=wp["id"])
    ok(w.invoke("list_watches") == [] and len(packages(w)) == base_pk + 1, "remove_watch keeps the downloads")

    # ---------------------------------------------------- 3. AI renaming through the mock providers
    key = "sk-ant-E2E-SECRET-0123456789"
    s = w.invoke("get_settings")
    s["ai"].update(enabled=True, provider="anthropic", stagingDir=dest + "/_AI未処理")
    w.invoke("set_settings", settings=s)
    ok(w.invoke("get_ai_key_status") == {"anthropic": False, "openaiCompatible": False}, "no AI key at first")
    try:
        w.invoke("test_ai"); ok(False, "test_ai without a key must fail")
    except RuntimeError as e:
        ok("API key" in str(e), f"test_ai without key: {e}")
    st = w.invoke("set_ai_key", provider="anthropic", key=key)
    ok(st == {"anthropic": True, "openaiCompatible": False}, f"set_ai_key (session-only without a keychain): {st}")
    w.invoke("test_ai"); ok(True, "test_ai reached the mock Anthropic endpoint")
    log = json.loads(http("GET", f"{ai_root}/ctl/ai/log"))
    ok(log and log[-1]["path"] == "/v1/messages" and log[-1]["headers"]["x-api-key"] == key and log[-1]["headers"]["anthropic-version"] == "2026-10-21", f"test request: {log[-1]['path']} (headers as specified)")
    http("POST", f"{ai_root}/ctl/ai/book", json.dumps({"title": "Sample Saga", "volume": "3", "author": "Some Author", "publisher": "Sample Press", "confidence": 0.95}).encode())
    zpath = BASE + "/scan_0042.zip"
    add_file("4201", "scan_0042.zip", zip_with_cover(zpath))
    w.invoke("add_package", name="scans", destDir=dest + "/ai", password=None, autoStart=True,
             links=[{"url": "u", "fileId": "4201", "name": "scan_0042.zip", "size": os.path.getsize(zpath), "relativeDir": "", "sourceUrl": None}], packageSubfolder=False)
    w.wait(lambda: item(w, "scan_0042.zip")["aiState"] in ("pending", "processing", "done", "failed") , 30, "ai state set")
    w.wait(lambda: any(i["fileId"] == "4201" and i["aiState"] in ("done", "failed") for i in items(w)), 60, "AI step finished")
    it = next(i for i in items(w) if i["fileId"] == "4201")
    ok(it["aiState"] == "done" and it["name"] == "Sample Saga 第03巻.zip", f"renamed from the cover: {it['name']!r} state={it['aiState']} err={it['aiError']}")
    ok(os.path.exists(dest + "/ai/Sample Saga 第03巻.zip") and not os.path.exists(dest + "/_AI未処理/scan_0042.zip"), "moved out of the staging folder to the final folder")
    log = json.loads(http("GET", f"{ai_root}/ctl/ai/log"))
    ok(log[-1]["hasImage"] and log[-1]["headers"]["x-api-key"] == key, "the cover image was sent with the key header")
    # a low-confidence reading stays in staging with a readable error
    http("POST", f"{ai_root}/ctl/ai/book", json.dumps({"title": "Blurry", "volume": "", "author": "", "publisher": "", "confidence": 0.1}).encode())
    add_file("4202", "scan_0043.zip", zip_with_cover(BASE + "/scan_0043.zip"))
    w.invoke("add_package", name="scans2", destDir=dest + "/ai", password=None, autoStart=True,
             links=[{"url": "u", "fileId": "4202", "name": "scan_0043.zip", "size": os.path.getsize(BASE + "/scan_0043.zip"), "relativeDir": "", "sourceUrl": None}], packageSubfolder=False)
    w.wait(lambda: any(i["fileId"] == "4202" and i["aiState"] == "failed" for i in items(w)), 60, "low confidence fails")
    it = next(i for i in items(w) if i["fileId"] == "4202")
    ok("not sure" in it["aiError"] and os.path.exists(dest + "/_AI未処理/scan_0043.zip"), f"left in staging with a readable error: {it['aiError'][:90]!r}")
    # "Retry AI" is a synchronous command: through the real shell it runs on a thread with no runtime
    n0 = int(http("GET", f"{ai_root}/ctl/ai/count"))
    w.invoke("ai_retry_items", ids=[it["id"]])
    w.wait(lambda: int(http("GET", f"{ai_root}/ctl/ai/count")) == n0 + 1 and next(i for i in items(w) if i["fileId"] == "4202")["aiState"] == "failed", 30, "ai_retry_items ran (one more request, failed again)")
    ok(True, "ai_retry_items through the shell started the step again (no panic, one request)")
    # clearing the list keeps a package whose file waits in the AI folder
    w.invoke("clear_completed")
    ok(any(i["fileId"] == "4202" for i in items(w)) and os.path.exists(dest + "/_AI未処理/scan_0043.zip"), "clear_completed keeps the AI-failed file in the list")
    # the cover is read clearly now: retry finishes, the name is the one chosen
    http("POST", f"{ai_root}/ctl/ai/book", json.dumps({"title": "Retry Tale", "volume": "2", "author": "", "publisher": "", "confidence": 0.9}).encode())
    w.invoke("ai_retry_items", ids=[it["id"]])
    w.wait(lambda: next(i for i in items(w) if i["fileId"] == "4202")["aiState"] == "done", 30, "retry finishes")
    ok(os.path.exists(dest + "/ai/Retry Tale 第02巻.zip") and not os.path.exists(dest + "/_AI未処理/scan_0043.zip"), "retried item moved under the new name")
    # and the manual route
    http("POST", f"{ai_root}/ctl/ai/book", json.dumps({"title": "Blurry", "volume": "", "author": "", "publisher": "", "confidence": 0.1}).encode())
    add_file("4205", "scan_0045.zip", zip_with_cover(BASE + "/scan_0045.zip"))
    w.invoke("add_package", name="scans4", destDir=dest + "/ai", password=None, autoStart=True,
             links=[{"url": "u", "fileId": "4205", "name": "scan_0045.zip", "size": os.path.getsize(BASE + "/scan_0045.zip"), "relativeDir": "", "sourceUrl": None}], packageSubfolder=False)
    w.wait(lambda: any(i["fileId"] == "4205" and i["aiState"] == "failed" for i in items(w)), 60, "second low confidence fails")
    it = next(i for i in items(w) if i["fileId"] == "4205")
    w.invoke("ai_resolve_item", id=it["id"], info={"title": "Typed Title", "volume": "7", "author": "", "publisher": "", "confidence": 1})
    it = next(i for i in items(w) if i["fileId"] == "4205")
    ok(it["aiState"] == "done" and os.path.exists(dest + "/ai/Typed Title 第07巻.zip"), f"ai_resolve_item finished it by hand: {it['name']}")
    w.invoke("clear_completed")
    ok(not any(i["fileId"] in ("4202", "4205") for i in items(w)), "finished AI items leave the list with the next clear_completed")
    # settings: plain http to a public host is refused, to the local network it is not
    s = w.invoke("get_settings")
    s2 = json.loads(json.dumps(s)); s2["ai"]["openaiBaseUrl"] = "http://api.example.com/v1"
    try:
        w.invoke("set_settings", settings=s2); ok(False, "plain http to a public host must be refused")
    except RuntimeError as e:
        ok("https://" in str(e), f"plain http to a public host refused: {str(e)[:90]}")
    # the other protocol
    s = w.invoke("get_settings"); s["ai"].update(provider="openai_compatible", openaiBaseUrl=ai_root + "/v1", openaiModel="local-model")
    w.invoke("set_settings", settings=s)
    http("POST", f"{ai_root}/ctl/ai/book", json.dumps({"title": "Local Model Tale", "volume": "", "author": "", "publisher": "", "confidence": 0.9}).encode())
    add_file("4203", "scan_0044.zip", zip_with_cover(BASE + "/scan_0044.zip"))
    w.invoke("add_package", name="scans3", destDir=dest + "/ai", password=None, autoStart=True,
             links=[{"url": "u", "fileId": "4203", "name": "scan_0044.zip", "size": os.path.getsize(BASE + "/scan_0044.zip"), "relativeDir": "", "sourceUrl": None}], packageSubfolder=False)
    w.wait(lambda: any(i["fileId"] == "4203" and i["aiState"] in ("done", "failed") for i in items(w)), 60, "openai-compatible step finished")
    it = next(i for i in items(w) if i["fileId"] == "4203")
    ok(it["aiState"] == "done" and os.path.exists(dest + "/ai/Local Model Tale.zip"), f"OpenAI-compatible provider (no key): {it['name']} {it['aiError']}")
    log = json.loads(http("GET", f"{ai_root}/ctl/ai/log"))
    ok(log[-1]["path"] == "/v1/chat/completions" and "authorization" not in log[-1]["headers"], "no Authorization header without a stored key")
    # a saved key stays with the address it was saved for
    s = w.invoke("get_settings"); s["ai"].update(openaiBaseUrl="http://10.255.255.1:9/v1")
    w.invoke("set_settings", settings=s)
    w.invoke("set_ai_key", provider="openai_compatible", key="E2E-SECRET-OPENAI")
    s["ai"].update(openaiBaseUrl="http://10.255.255.2:9/v1"); w.invoke("set_settings", settings=s)
    try:
        w.invoke("test_ai"); ok(False, "the key must not be sent to another address")
    except RuntimeError as e:
        ok("save the API key again" in str(e) and "E2E-SECRET-OPENAI" not in str(e), f"key refused for another address: {str(e)[:100]}")
    w.invoke("set_ai_key", provider="openai_compatible", key="")
    # AI off: through the shell, a synchronous command that spawns background work
    s["ai"].update(enabled=False, openaiBaseUrl=ai_root + "/v1"); w.invoke("set_settings", settings=s)
    ok(w.invoke("get_settings")["ai"]["enabled"] is False, "set_settings with AI off works through the shell")
    # nothing secret on disk or in the app log
    hits = subprocess.run(f"grep -rIl -e {key} -e E2E-SECRET {DATA} || true", shell=True, capture_output=True, text=True).stdout
    ok(hits.strip() == "", "the AI key is not in the data directory")
    ok(key not in open(APPLOG).read(), "the AI key is not in the app's stderr log")

    # ---------------------------------------------------- 7. a watch from the add dialog (0.3.1)
    # The flow the add dialog does: read the page, add some of its links as a
    # package, and watch the page with the package's name, folder, password
    # and every link the dialog showed as seen.
    d7 = BASE + "/dest/moondial"
    for i, nm in (("4701", "Moon Dial 第01巻"), ("4702", "[ServiceA] Moon Dial 第02巻"),
                  ("4703", "[ServiceB] Moon Dial 第02巻"), ("4704", "Moon Dial 第03巻")):
        add_file(i, nm + ".zip", b"moon-%s" % i.encode() * 200)
    set_page("list7", page_html("Moon Dial 第1-3巻 [Raw]", ["4701", "4702", "4703", "4704"]))
    url7 = f"{pages_root}/p/list7"
    r7 = w.invoke("check_links", text=url7, destDir=d7 + "/Moon Dial", readPages=True)
    l7 = {l["fileId"]: l for l in r7["links"]}
    ok(sorted(l7) == ["4701", "4702", "4703", "4704"], f"the dialog read four links: {sorted(l7)}")
    ok(l7["4703"]["duplicateOf"] is not None, f"the mock's duplicate volume is marked: {l7['4703']['duplicateOf']}")
    added = [l7["4701"], l7["4702"]]   # 4703: a duplicate, 4704: unticked by hand
    w.invoke("add_package", name="Moon Dial", destDir=d7, password="e2e-pw", autoStart=True, packageSubfolder=True,
             links=[{"url": l["url"], "fileId": l["fileId"], "name": l["name"], "size": l["size"], "relativeDir": "", "sourceUrl": l["sourceUrl"]} for l in added])
    wt = w.invoke("add_watch", url=url7, destDir=d7, intervalMinutes=129600, downloadExisting=False,
                  packageName="  Moon Dial  ", packageSubfolder=True, password="e2e-pw",
                  seenLinks=[l["url"] for l in r7["links"]])
    ok(wt["packageName"] == "Moon Dial" and wt["packageSubfolder"] is True and wt["password"] == "e2e-pw" and wt["intervalMinutes"] == 129600,
       f"the watch keeps the dialog's choices (90-day interval): {wt['packageName']!r} {wt['packageSubfolder']} {wt['intervalMinutes']}")
    ok(wt["addedLinks"] == 0 and wt["knownLinks"] == 4, f"all four links of the page are seen, none queued twice: added {wt['addedLinks']} known {wt['knownLinks']}")
    wait_done(w, ["Moon Dial 第01巻.zip", "[ServiceA] Moon Dial 第02巻.zip"], 60)
    ok(os.path.exists(d7 + "/Moon Dial/Moon Dial 第01巻.zip"), "the first package is in <dest>/Moon Dial/")
    # a new volume appears on the page
    add_file("4705", "Moon Dial 第04巻.zip", b"moon-4705" * 200)
    set_page("list7", page_html("Moon Dial 第1-4巻 [Raw]", ["4701", "4702", "4703", "4704", "4705"]))
    wt = w.invoke("check_watch_now", id=wt["id"])
    ok(wt["addedLinks"] == 1 and wt["skippedLinks"] == 0 and wt["lastError"] is None, f"only the new volume is queued: {wt}")
    wait_done(w, ["Moon Dial 第04巻.zip"], 60)
    names = sorted(i["name"] for i in items(w) if "Moon Dial" in i["name"])
    ok(names == ["Moon Dial 第01巻.zip", "Moon Dial 第04巻.zip", "[ServiceA] Moon Dial 第02巻.zip"],
       f"the unticked and the duplicate links were never queued, nothing twice: {names}")
    pk = [p for p in packages(w) if p["name"] == "Moon Dial"]
    ok(len(pk) == 2 and all(p["hasPassword"] for p in pk), f"two packages 'Moon Dial', both with the password: {[(p['name'], p['hasPassword']) for p in pk]}")
    ok(os.path.exists(d7 + "/Moon Dial/Moon Dial 第04巻.zip"), "the later volume is in the same package-name folder")
    dirs = sorted(os.listdir(d7))
    ok(dirs == ["Moon Dial"], f"one folder, no 'Moon Dial (1)': {dirs}")
    ok(sorted(os.listdir(d7 + "/Moon Dial")) == ["Moon Dial 第01巻.zip", "Moon Dial 第04巻.zip", "[ServiceA] Moon Dial 第02巻.zip"], "exactly the three downloaded files are there")
    n_items = len(items(w))
    wt = w.invoke("check_watch_now", id=wt["id"])
    ok(wt["addedLinks"] == 1 and len(items(w)) == n_items, "a further check finds nothing new")
    ok(len([i for i in items(w) if "Moon Dial" in i["name"]]) == 3, "still three items after the next check")
    # intervals up to 366 days
    for bad in (14, 527041):
        try:
            w.invoke("update_watch", id=wt["id"], destDir=d7, intervalMinutes=bad, enabled=True, packageName="Moon Dial", packageSubfolder=True, password="e2e-pw")
            ok(False, f"interval {bad} must be refused")
        except RuntimeError as e:
            ok("interval" in str(e), f"interval {bad} refused: {e}")
    up = w.invoke("update_watch", id=wt["id"], destDir=d7, intervalMinutes=527040, enabled=True, packageName=None, packageSubfolder=False, password=None)
    ok(up["intervalMinutes"] == 527040 and up["packageName"] is None and up["password"] is None and up["packageSubfolder"] is False, f"366 days accepted, package settings cleared: {up['intervalMinutes']}")

    print("page-side IPC errors:", a.errs())

def run_remote_mode():
    from http.client import HTTPConnection
    host_app, ctl_app = App(4444, "app"), App(4445, "app2")
    hw = host_app.start(); cw = ctl_app.start()
    ok(hw.js("return location.protocol") == "tauri:", "two instances are running with the embedded UI")
    ok(DATA != DATA2 and os.path.isdir(DATA) and os.path.isdir(DATA2), "each instance has its own data directory")
    hw.invoke("login", email="test@example.com", password="secret", code=None, remember=False)
    ok(hw.invoke("get_account")["loggedIn"], "the host is signed in to the (mock) Rapidgator account")
    ok(not cw.invoke("get_account")["loggedIn"], "the controller is not: it only operates the host")

    for w_, n in ((hw, "host"), (cw, "controller")):
        info = w_.invoke("get_app_info")
        ok(info == {"version": "0.3.1", "platform": "desktop", "canDownload": True}, f"{n}: get_app_info {info}")
        cfg = w_.invoke("get_remote_config")
        ok(cfg["enabled"] is False and cfg["listenPort"] == 47822 and cfg["extensionPort"] == 47821
           and not cfg["extensionEnabled"] and len(cfg["deviceId"]) == 26, f"{n}: remote control is off by default, device id {cfg['deviceId']}")
        ok(w_.invoke("get_remote_status")["state"] == "off", f"{n}: status off")
    try:
        hw.invoke("start_pairing", role="full"); ok(False, "start_pairing must fail while off")
    except RuntimeError as e:
        ok("off" in str(e), f"start_pairing while off: {e}")
    hcfg = hw.invoke("get_remote_config"); ccfg = cw.invoke("get_remote_config")
    ok(hcfg["deviceId"] != ccfg["deviceId"], "the two instances have different device keys")
    try:
        bad = dict(hcfg, listenPort=80); hw.invoke("set_remote_config", config=bad); ok(False, "port 80 must be refused")
    except RuntimeError as e:
        ok("1024" in str(e), f"out-of-range port refused: {e}")
    try:
        bad = dict(hcfg, extensionPort=hcfg["listenPort"]); hw.invoke("set_remote_config", config=bad); ok(False, "equal ports must be refused")
    except RuntimeError as e:
        ok("differ" in str(e), f"equal ports refused: {e}")

    HP, CP, CE = 47931, 47933, 47934
    hw.invoke("set_remote_config", config=dict(hcfg, enabled=True, listenPort=HP, extensionPort=47932, deviceName="E2E Host"))
    cw.invoke("set_remote_config", config=dict(ccfg, enabled=True, listenPort=CP, extensionPort=CE, extensionEnabled=True, deviceName="E2E Controller"))
    hw.wait(lambda: hw.invoke("get_remote_status")["state"] == "listening", 15, "host listening")
    st = hw.invoke("get_remote_status")
    ok(st["addresses"] == ["127.0.0.1"] and st["port"] == HP, f"host listens on the test address only: {st}")

    # ---- pairing through the commands
    offer = hw.invoke("start_pairing", role="full")
    ok(offer["code"].startswith("mydl1:") and offer["role"] == "full", "start_pairing made an offer")
    info = cw.invoke("inspect_pairing_code", code=offer["code"])
    ok(info["hostName"] == "E2E Host" and info["port"] == HP and "token" not in info and "psk" not in info, f"inspect_pairing_code: {info}")
    ok(hw.invoke("list_devices") == [], "inspecting a code pairs nothing")
    rh = cw.invoke("pair_with_host", code=offer["code"], name="E2E Controller")
    host_id = rh["id"]
    ok(rh["name"] == "E2E Host" and rh["role"] == "full", f"pair_with_host: {rh}")
    devs = hw.invoke("list_devices")
    ok(len(devs) == 1 and devs[0]["name"] == "E2E Controller" and devs[0]["role"] == "full", f"the host lists the controller: {devs}")
    try:
        cw.invoke("pair_with_host", code=offer["code"], name="again"); ok(False, "a used code must be refused")
    except RuntimeError as e:
        ok("already used" in str(e) or "expired" in str(e), f"a used offer is refused: {e}")

    # ---- add links on the host from the controller, with remote_invoke
    cw.invoke("remote_attach", hostId=host_id)
    text = "\n".join(f"https://rapidgator.net/file/{m['id']}/{m['name']}.html" for m in manifest.values())
    text += "\nhttps://rapidgator.net/file/55555555555555555555555555555555/gone.rar.html"
    dest = BASE + "/dest/remote"
    r = cw.invoke("remote_invoke", hostId=host_id, cmd="add_links_text",
                  args={"text": text, "destDir": dest, "packageName": "E2E remote", "sourceUrl": None})
    ok(r == {"queued": 4, "skipped": 1, "deferred": False}, f"add_links_text on the host through the relay-less session: {r}")
    ok(packages(cw) == [], "the controller itself downloads nothing")
    hp = packages(hw)
    ok(len(hp) == 1 and hp[0]["name"] == "E2E remote" and len(hp[0]["items"]) == 4, "the host has one package with the 4 online files")
    rl = cw.invoke("remote_invoke", hostId=host_id, cmd="list_packages", args={})
    ok([i["name"] for i in rl[0]["items"]] == [i["name"] for i in hp[0]["items"]], "list_packages through the session is the host's list")
    gi = cw.invoke("remote_invoke", hostId=host_id, cmd="get_host_info", args=None)
    ok(gi["name"] == "E2E Host" and gi["defaultDestDir"].endswith("Downloads"), f"get_host_info: {gi}")

    # ---- pause an item remotely
    big = "big-archive.bin"
    hw.wait(lambda: item(hw, big)["state"] == "downloading" and item(hw, big)["downloaded"] > 0, 30, "big file downloading on the host")
    bid = item(hw, big)["id"]
    cw.invoke("remote_invoke", hostId=host_id, cmd="pause_items", args={"ids": [bid]})
    hw.wait(lambda: item(hw, big)["state"] == "paused", 15, "paused on the host")
    p1 = item(hw, big)["downloaded"]; time.sleep(1.5); p2 = item(hw, big)["downloaded"]
    ok(p1 > 0 and p1 == p2, f"remotely paused: the host's byte counter is frozen at {p1}")
    rl = cw.invoke("remote_invoke", hostId=host_id, cmd="list_packages", args={})
    ok(next(i for i in rl[0]["items"] if i["name"] == big)["state"] == "paused", "the controller sees it paused")
    cw.invoke("remote_invoke", hostId=host_id, cmd="start_items", args={"ids": [bid]})
    hw.wait(lambda: item(hw, big)["state"] in ("downloading", "resolving", "queued"), 15, "resumed remotely")

    # ---- what a remote device may never do
    for cmd, args in (("login", {"email": "a@b.c", "password": "x", "code": None, "remember": False}),
                      ("set_ai_key", {"provider": "anthropic", "key": "E2E-SECRET-KEY"}),
                      ("get_remote_config", {}), ("start_pairing", {"role": "full"}), ("remote_invoke", {"hostId": host_id, "cmd": "list_packages", "args": {}})):
        try:
            cw.invoke("remote_invoke", hostId=host_id, cmd=cmd, args=args); ok(False, f"{cmd} must be refused")
        except RuntimeError as e:
            ok("not allowed from a remote device" in str(e), f"{cmd} refused: {e}")
    ok(hw.invoke("get_ai_key_status") == {"anthropic": False, "openaiCompatible": False}, "the refused set_ai_key stored nothing on the host")

    # ---- role change and revocation
    did = devs[0]["id"]
    hw.invoke("update_device", id=did, name="E2E Controller", role="addOnly")
    time.sleep(1)
    try:
        cw.invoke("remote_invoke", hostId=host_id, cmd="list_packages", args={}); ok(False, "addOnly must not list packages")
    except RuntimeError as e:
        ok("only add links" in str(e), f"after the role change: {e}")
    ok(cw.invoke("list_hosts")[0]["role"] == "addOnly", "the controller learned its new role")
    hw.invoke("update_device", id=did, name="E2E Controller", role="full")
    time.sleep(1)
    cw.invoke("remote_invoke", hostId=host_id, cmd="list_packages", args={})
    ok(True, "full again")

    # ---- browser extension endpoint on the controller; links go to the host
    ec = cw.invoke("start_extension_pairing")
    ok(len(ec["code"]) == 8, "extension pairing code has 8 characters")
    def req(method, path, headers, body=None, port=CE, host=None):
        c = HTTPConnection("127.0.0.1", port, timeout=10)
        h = {"Host": host or f"127.0.0.1:{port}", **headers}
        c.putrequest(method, path, skip_host=True); 
        for k, v in h.items(): c.putheader(k, v)
        data = json.dumps(body).encode() if body is not None else None
        if data is not None: c.putheader("Content-Length", str(len(data)))
        c.endheaders(data); r = c.getresponse(); b = r.read().decode()
        return r.status, b
    EXT = "chrome-extension://e2eextensionid"
    J = {"Content-Type": "application/json"}
    st, b = req("POST", "/v1/pair", {**J, "Origin": "https://evil.example"}, {"code": ec["code"], "name": "Chrome"})
    ok(st == 403, "extension pairing from a web origin is refused")
    st, b = req("POST", "/v1/pair", {**J, "Origin": EXT}, {"code": ec["code"], "name": "Chrome"}, host="evil.example")
    ok(st == 403, "extension pairing with a wrong Host is refused")
    st, b = req("POST", "/v1/pair", {**J, "Origin": EXT}, {"code": ec["code"], "name": "Chrome"})
    ok(st == 200, "extension paired with the code")
    tok = json.loads(b)["token"]
    A = {**J, "Origin": EXT, "Authorization": "Bearer " + tok}
    st, b = req("POST", "/v1/pair", {**J, "Origin": EXT}, {"code": ec["code"], "name": "Chrome"})
    ok(st == 403, "the code works once")
    st, b = req("POST", "/v1/targets", {**A, "Origin": "moz-extension://other"}, {})
    ok(st == 403, "the token is bound to the origin it was paired from")
    st, b = req("POST", "/v1/targets", A, {})
    tg = json.loads(b)
    ok(st == 200 and tg[0]["id"] == "local" and tg[1]["id"] == host_id and tg[1]["online"], f"targets: {tg}")
    n0 = sum(len(p["items"]) for p in packages(hw))
    st, b = req("POST", "/v1/links", A, {"target": host_id, "text": "https://rapidgator.net/file/44444444444444444444444444444444/notes.txt.html", "sourceUrl": "https://example.com/post"})
    res = json.loads(b)
    ok(st == 200 and res["queued"] + res["skipped"] == 1, f"extension -> controller -> host links: {res}")
    exts = cw.invoke("list_extensions")
    ok(len(exts) == 1 and exts[0]["origin"] == EXT and exts[0]["name"] == "Chrome", f"list_extensions: {exts}")
    cw.invoke("revoke_extension", id=exts[0]["id"])
    st, b = req("POST", "/v1/targets", A, {})
    ok(st == 403, "a revoked extension is refused at once")

    # ---- links for a host that is not reachable are kept and added when it is back
    hcfg = hw.invoke("get_remote_config")
    hw.invoke("set_remote_config", config=dict(hcfg, enabled=False))
    ok(hw.invoke("get_remote_status")["state"] == "off", "host stopped listening")
    new_id = "66666666666666666666666666666667"
    http("POST", f"{api.rsplit('/api/v2', 1)[0]}/ctl/addfile/{new_id}/Kept%20Tale.txt", b"kept-link-bytes" * 100)
    link2 = f"https://rapidgator.net/file/{new_id}/Kept%20Tale.txt.html"
    r = cw.invoke("remote_invoke", hostId=host_id, cmd="add_links_text",
                  args={"text": link2, "destDir": BASE + "/dest/kept", "packageName": "kept", "sourceUrl": None})
    ok(r == {"queued": 0, "skipped": 0, "deferred": True}, f"deferred while the host is away: {r}")
    ok(cw.invoke("list_hosts")[0]["pendingLinks"] == 1, "one kept request on the controller")
    hw.invoke("set_remote_config", config=dict(hcfg, enabled=True))
    hw.wait(lambda: any(p["name"] == "kept" for p in packages(hw)), 40, "the kept links arrive when the host is back")
    cw.wait(lambda: cw.invoke("list_hosts")[0]["pendingLinks"] == 0, 15, "the kept request is cleared")
    ok(sum(1 for p in packages(hw) if p["name"] == "kept") == 1, "added exactly once")
    hw.wait(lambda: item(hw, "Kept Tale.txt")["state"] == "completed", 30, "the kept link was downloaded by the host")

    # ---- the same links sent twice, and pages that are not public
    r2 = cw.invoke("remote_invoke", hostId=host_id, cmd="add_links_text",
                   args={"text": link2, "destDir": BASE + "/dest/kept", "packageName": "kept", "sourceUrl": None})
    ok(r2["queued"] == 0 and r2["skipped"] == 1 and not r2["deferred"], f"a second send of the same link adds nothing: {r2}")
    try:
        cw.invoke("remote_invoke", hostId=host_id, cmd="add_links_text",
                  args={"text": pages_root + "/anything", "destDir": None, "packageName": None, "sourceUrl": None})
        ok(False, "a page on the host's loopback must not be read for a remote controller")
    except RuntimeError as e:
        ok("internal address" in str(e), f"a loopback page is refused with the one generic error: {e}")
    h0 = cw.invoke("list_hosts")[0]
    ok(h0["pendingError"] is None and h0["pendingLinks"] == 0, "no pending error after a clean delivery")
    ok(cw.invoke("dismiss_pending_error", hostId=host_id) is None, "dismiss_pending_error is a command")
    try:
        cw.invoke("remote_invoke", hostId=host_id, cmd="dismiss_pending_error", args={"hostId": host_id}); ok(False, "refused remotely")
    except RuntimeError as e:
        ok("not allowed from a remote device" in str(e), "dismiss_pending_error is refused remotely")

    # ---- revocation
    hw.invoke("revoke_device", id=did)
    time.sleep(1)
    try:
        cw.invoke("remote_invoke", hostId=host_id, cmd="list_packages", args={}); ok(False, "revoked controller must fail")
    except RuntimeError as e:
        ok(True, f"revoked controller refused: {str(e)[:80]}")
    ok(hw.invoke("list_devices") == [], "the host's device list is empty")
    cw.invoke("forget_host", hostId=host_id)
    ok(cw.invoke("list_hosts") == [], "the controller forgot the host")

    # ---- nothing secret on disk or in logs
    secrets = json.load(open(BASE + "/secrets-ctl.json"))
    ok(secrets["privateKey"] and secrets["accessTokens"] == {}, "the controller's key file holds its key; the forgotten host's token is gone")
    code_body = offer["code"][len("mydl1:"):]
    psk_token = json.loads(__import__("base64").urlsafe_b64decode(code_body + "=" * (-len(code_body) % 4)))
    needles = [offer["code"], psk_token["psk"], psk_token["token"], tok, secrets["privateKey"], json.load(open(BASE + "/secrets-host.json"))["privateKey"]]
    for needle in needles:
        hits = subprocess.run(["grep", "-rIlF", "-e", needle, DATA, DATA2, BASE + "/app-stderr.log", BASE + "/app2-stderr.log"],
                              capture_output=True, text=True).stdout.strip()
        ok(hits == "", f"secret {needle[:6]}... appears in no data directory or app log")
    print("host IPC errors:", host_app.errs(), "controller IPC errors:", ctl_app.errs())

# ===================================================================== run
try:
    if MODE == "remote":
        run_remote_mode()
        print("REMOTE PASS", sum(1 for r in results if r[0]), "checks"); raise SystemExit(0)
    a = App(); w = a.start()
    if MODE == "clip":
        login(w, "secret"); w.wait(lambda: not w.find_all(css="[role=dialog]"), 15, "login closed")
        st = w.invoke("get_settings"); print("default clipboardMonitor:", st["clipboardMonitor"])
        st["clipboardMonitor"] = False; w.invoke("set_settings", settings=st); time.sleep(1.5)
        set_clip("startup content https://rapidgator.net/file/66666666666666666666666666666666/startup.rar.html"); time.sleep(0.5)
        st["clipboardMonitor"] = True; w.invoke("set_settings", settings=st)
        time.sleep(2.5)
        packages = lambda w: w.invoke("list_packages")
        clip_phase(a, w); print("CLIP PASS"); raise SystemExit(0)

    if MODE == "pages":
        run_pages_mode(a, w)
        print("PAGES PASS", sum(1 for r in results if r[0]), "checks"); raise SystemExit(0)
    if MODE == "api":
        run_api_mode(a, w)
        print("API PASS", sum(1 for r in results if r[0]), "checks"); raise SystemExit(0)
    ok(w.js("return location.protocol") == "tauri:", "page is served by the Tauri protocol (not the browser mock)")
    acc = w.invoke("get_account")
    ok(acc["loggedIn"] is False and acc["credentialsSaved"] is False, "fresh install: logged out, nothing saved")
    st = w.invoke("get_settings")
    ok(st["defaultDestDir"] == HOME + "/Downloads", f"default dest = OS Downloads folder ({st['defaultDestDir']})")
    w.wait(lambda: w.find_all(css="[role=dialog]"), 10, "login dialog on first launch")
    xshot("01-first-launch-login")

    # --- login: wrong password first
    login(w, "wrong")
    err = w.wait(lambda: w.find_all(css="[role=dialog] [role=alert]"), 10, "login error")
    msg = w.text(err[0])
    ok("wrong" in msg.lower() or "password" in msg.lower(), f"wrong password shows the API error as is: {msg!r}")
    setval(w, "#login-pw", "secret")
    w.keys(w.find(css="#login-pw"), "")
    w.wait(lambda: not w.find_all(css="[role=dialog]"), 15, "login dialog closed")
    acc = w.invoke("get_account")
    ok(acc["loggedIn"] and acc["email"] == "test@example.com" and acc["isPremium"], f"logged in via the mock: {acc}")
    if MODE == "keyring":
        ok(acc["credentialsSaved"] is True, "credentialsSaved is true (stored in the Secret Service keychain)")
    else:
        ok(acc["credentialsSaved"] is False, "no keychain available: credentialsSaved is false but login still works")
    xshot("02-logged-in")

    if MODE == "nokeyring":
        # the session works without a keychain, and nothing secret was written to disk
        res = w.invoke("check_links", text="https://rapidgator.net/file/11111111111111111111111111111111/backup-small.bin.html", destDir=None, readPages=True)["links"]
        ok(res[0]["status"] == "online", "API calls work in the keychain-less session")
        hits = subprocess.run(f"grep -rIl -e secret -e tok0 {DATA} || true", shell=True, capture_output=True, text=True).stdout
        ok(hits.strip() == "", "password/token string not found anywhere in the data directory")
        print("stderr:", open(APPLOG).read()[-600:])
        raise SystemExit(0)

    # ---- add links dialog
    click_text(w, "リンクを追加", exact=False)
    ids = list(manifest)
    text = "\n".join(f"https://rapidgator.net/file/{m['id']}/{m['name']}.html" for m in manifest.values())
    text += "\nhttps://rapidgator.net/file/55555555555555555555555555555555/gone.rar.html"
    setval(w, "#add-text", "backup for me:\n" + text)
    click_text(w, "リンクを確認")
    w.wait(lambda: len(w.find_all(css="[role=table] label")) == 5, 20, "5 checked rows")
    rows = w.find_all(css="[role=table] label")
    ok(len(rows) == 5, "five links checked through the real check_link API")
    dest1 = BASE + "/dest/one"
    setval(w, "input[id$='-dir']", dest1)
    xshot("03-add-links")
    click_text(w, "ダウンロードに追加")
    w.wait(lambda: not w.find_all(css="[role=dialog]"), 10, "add dialog closed")
    st = w.invoke("get_settings")
    ok(st["recentDestDirs"][0] == dest1, f"recentDestDirs pushed to front: {st['recentDestDirs']}")
    ok(len(packages(w)) == 1 and len(packages(w)[0]["items"]) == 4, "package with the 4 online files listed (offline one skipped)")

    # ---- progress, pause, resume
    big = "big-archive.bin"
    w.wait(lambda: item(w, big)["state"] == "downloading" and item(w, big)["downloaded"] > 0, 30, "big file downloading")
    w.wait(lambda: w.js("return /[1-9]/.test(document.querySelector('[title=\"合計ダウンロード速度\"]').textContent)"), 15, "header speed > 0")
    time.sleep(2)
    xshot("04-downloading")
    click_text(w, "すべて停止", exact=False)
    w.wait(lambda: item(w, big)["state"] == "paused", 15, "paused")
    p1 = item(w, big)["downloaded"]; time.sleep(2); p2 = item(w, big)["downloaded"]
    ok(p1 > 0 and p1 == p2, f"paused: byte counter frozen at {p1}")
    xshot("05-paused")
    click_text(w, "すべて開始", exact=False)
    w.wait(lambda: item(w, big)["state"] in ("downloading", "resolving", "queued") , 15, "resumed")
    w.wait(lambda: item(w, big)["downloaded"] > p2, 30, "progress continues after resume")
    ok(True, f"resumed: {p2} -> {item(w, big)['downloaded']} bytes")
    wait_done(w, [m["name"] for m in manifest.values()], 180)
    for m in manifest.values():
        path = f"{dest1}/{m['name']}"
        ok(os.path.exists(path) and md5(path) == m["md5"] and os.path.getsize(path) == m["size"], f"on disk, bytes identical: {path} ({m['size']} B)")
    leftovers = [f for f in os.listdir(dest1) if not f in [m['name'] for m in manifest.values()] and not os.path.isdir(f"{dest1}/{f}")]
    print("dest listing:", sorted(os.listdir(dest1)), "package:", [(p['name'], p['extractState'], p['extractError']) for p in packages(w)])
    ok(not leftovers, f"no leftover temp files in destination: {leftovers}")
    xshot("06-completed")

    # ---- opener (scope on arbitrary folder), reveal, log dir, copy via the UI
    open(OPENLOG, "w").close()
    ctx(w, "[role=row][aria-expanded]")
    click_text(w, "フォルダを開く", tag="button", exact=False)
    time.sleep(1.0)
    log = open(OPENLOG).read()
    print("DEBUG errs:", a.errs(), "toasts/body tail:", w.js("return document.body.innerText").replace("\n"," | ")[-300:])
    ok(dest1 in log, f"'open folder' reached xdg-open with the user-chosen folder: {log.strip()!r}")
    w.invoke("open_log_dir"); time.sleep(0.7)
    ok("logs" in open(OPENLOG).read(), "open_log_dir opens the app log directory")

    # ---- My Files
    click_text(w, "マイファイル", exact=False)
    w.wait(lambda: "Backups" in w.js("return document.body.innerText") and "notes.txt" in w.js("return document.body.innerText"), 15, "root listing")
    ok(True, "My Files lists the mock root: folder 'Backups', files backup-small.bin / notes.txt")
    xshot("07-my-files")
    # select the folder -> download dialog
    cb = w.find(css="input[type=checkbox][aria-label='Backups']")
    w.click(cb)
    click_text(w, "選択をダウンロード", exact=False)
    w.wait(lambda: w.find_all(css="[role=dialog]"), 10, "remote dialog")
    dest2 = BASE + "/dest/two"
    setval(w, "[role=dialog] input[id$='-dir']", dest2)
    xshot("08-remote-dialog")
    click_text(w, "ダウンロードに追加")
    w.wait(lambda: len(packages(w)) == 2, 15, "second package")
    st = w.invoke("get_settings")
    ok(st["recentDestDirs"][:2] == [dest2, dest1], f"recentDestDirs after add_remote: {st['recentDestDirs']}")
    pk2 = packages(w)[-1]
    ok(sorted(i["relativeDir"] for i in pk2["items"]) == ["Backups", "Backups"], "folder structure kept (relativeDir 'Backups')")

    # ---- settings: change, save, clipboard monitor on
    click_text(w, "設定", exact=False, tag="button")
    setval(w, "#s-max", "5")
    cbm = w.find(xpath="//label[contains(normalize-space(.),'クリップボードを監視')]//input")
    if not w.js("return arguments[0].checked", {"element-6066-11e4-a52e-4f735466cecf": cbm}):
        w.click(cbm)
    click_text(w, "保存")
    w.wait(lambda: "設定を保存しました" in w.js("return document.body.innerText"), 10, "saved toast")
    st = w.invoke("get_settings")
    ok(st["maxConcurrentDownloads"] == 5 and st["clipboardMonitor"], "settings saved (maxConcurrent=5, clipboardMonitor=on)")
    xshot("09-settings")

    # ---- permissions: what the capability allows and what it must not
    ok(w.invoke("plugin:notification|is_permission_granted") in (True, False), "notification permission query allowed")
    try:
        w.invoke("plugin:opener|open_url", url="https://example.com"); allowed = True
    except RuntimeError as e:
        allowed = False; deny_msg = str(e)
    ok(not allowed, f"opener:open-url is NOT granted: {deny_msg[:110]}")
    try:
        w.invoke("plugin:clipboard-manager|read_text"); allowed = True
    except RuntimeError as e:
        allowed = False; deny_msg = str(e)
    ok(not allowed, f"clipboard read is NOT granted: {deny_msg[:110]}")
    # folder picker button -> native dialog appears (dialog:allow-open)
    click_text(w, "設定", exact=False, tag="button")
    w.click(w.find(xpath="//button[contains(normalize-space(.),'参照')]"))
    time.sleep(2.5)
    xshot("10-folder-picker")
    xdo("key", "Escape"); time.sleep(0.5)

    # ---- close the window mid-download: graceful shutdown saves offsets
    w.wait(lambda: any(i["state"] == "downloading" and i["downloaded"] > 300000 for i in items(w) if i["name"] == big and i["relativeDir"] == "Backups"), 60, "second big download underway")
    before = [i for i in items(w) if i["relativeDir"] == "Backups" and i["name"] == big][0]["downloaded"]
    win = app_window(); ok(win, f"app window found ({win})")
    xdo("windowactivate", "--sync", win); time.sleep(0.5)
    pid = int(subprocess.run("pgrep -f '^%s'" % APP, shell=True, capture_output=True, text=True).stdout.split()[0])
    t0 = time.time(); xdo("key", "alt+F4")
    while time.time() - t0 < 20:
        try: os.kill(pid, 0)
        except ProcessLookupError: break
        time.sleep(0.1)
    else:
        ok(False, "app exited after the window was closed")
    ok(True, f"closing the window exited the process in {time.time()-t0:.1f}s")
    con = sqlite3.connect(f"file:{DATA}/mydownloader.sqlite3?mode=ro", uri=True)
    rows = con.execute("select name,state,downloaded from items where name=? ", (big,)).fetchall()
    print("db rows after close:", rows)
    ok(any(r[2] > 0 for r in rows if r[1] != "completed"), "offset persisted in the database at shutdown")
    con.close()
    time.sleep(1)
    subprocess.run("pkill WebKitWebDriver; true", shell=True); time.sleep(1)
    spawn(["WebKitWebDriver", "--port=4444"], env=env, stdout=open(BASE + "/driver2.log", "w"), stderr=subprocess.STDOUT)
    time.sleep(1)

    # ============================ restart ============================
    set_clip("startup content https://rapidgator.net/file/66666666666666666666666666666666/startup.rar.html")
    a = App(); w = a.start()
    acc = w.invoke("get_account")
    ok(acc["loggedIn"] and acc["credentialsSaved"], f"after restart the account is restored from the keychain: {acc['email']}")
    st = w.invoke("get_settings")
    ok(st["maxConcurrentDownloads"] == 5 and st["clipboardMonitor"] and st["recentDestDirs"][:2] == [dest2, dest1], "settings persisted across restart")
    ok(len(packages(w)) == 2, "download list persisted across restart")
    xshot("11-after-restart")
    w.wait(lambda: all(i["state"] == "completed" for i in packages(w)[-1]["items"]), 240, "package 2 completed after restart")
    for n in ("photos-2024.zip", "big-archive.bin"):
        m = next(x for x in manifest.values() if x["name"] == n)
        path = f"{dest2}/Backups/{n}"
        ok(os.path.exists(path) and md5(path) == m["md5"], f"resumed after restart and bytes identical: {path}")

    pid3 = w.invoke("add_package", name="paused-pkg", destDir=BASE + "/dest/three", password=None, autoStart=False,
                    links=[{"url": "https://rapidgator.net/file/44444444444444444444444444444444/notes.txt.html", "fileId": "44444444444444444444444444444444", "name": "notes.txt", "size": 4321, "relativeDir": ""}], packageSubfolder=False)
    time.sleep(2)
    pk = [p for p in packages(w) if p["id"] == pid3][0]
    ok(pk["items"][0]["state"] == "paused" and not os.path.exists(BASE + "/dest/three/notes.txt"), "autoStart=false item is paused and not downloaded")
    clip_phase(a, w)
    print("page-side IPC errors:", a.errs())
    ok(not [e for e in a.errs() if "not allowed" in e and "open_url" not in e and "read_text" not in e], "no unexpected IPC permission errors in the webview")
    print("PASS", sum(1 for r in results if r[0]), "checks")
finally:
    err = open(APPLOG).read() if os.path.exists(APPLOG) else ""
    open(OUT + "/app-stderr.log", "w").write(err)
    if MODE == "remote" and os.path.exists(BASE + "/app2-stderr.log"):
        open(OUT + "/app2-stderr.log", "w").write(open(BASE + "/app2-stderr.log").read())
    for p in procs:
        try: p.terminate()
        except Exception: pass
    subprocess.run("pkill -f target/debug/mydownloader; pkill xclip; pkill WebKitWebDriver; true", shell=True)
