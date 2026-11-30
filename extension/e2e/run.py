#!/usr/bin/env python3
"""End-to-end: the built Chrome extension (Playwright + Chromium) against the real myDownloader desktop app
(target/debug/mydownloader, started the way src-tauri/e2e/e2e.py does) and the local mock Rapidgator.

  python3 extension/e2e/run.py            (after `node extension/build.mjs`)

Nothing leaves localhost. The app is driven through its own commands (WebKitWebDriver) to enable the extension
endpoint and make the pairing code; the extension is driven in Chromium (options page + its own code path).
It only starts and stops its own processes (own display :97, own driver port), never pkill by name.
"""
import json, os, shutil, socket, subprocess, sys, time, urllib.request, urllib.parse

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(REPO, "src-tauri", "e2e"))
from wd import WD  # noqa: E402  (read-only reuse of the app's WebDriver client)

APP = os.environ.get("APP", os.path.join(REPO, "target/debug/mydownloader"))
MOCK = os.path.join(REPO, "target/debug/examples/mock_server")
BASE = os.path.join(HERE, "run")
OUT = os.path.join(HERE, "out")
DISPLAY = ":97"
DRIVER_PORT = 4497
EXT_DIR = os.path.join(REPO, "extension", "dist", "chrome")
NODE_PATH = os.environ.get("NODE_PATH") or "/opt/node-tools/node_modules"

for p in (APP, MOCK, EXT_DIR + "/manifest.json"):
    if not os.path.exists(p):
        sys.exit(f"missing: {p} (build the app / mock_server / extension first)")

shutil.rmtree(BASE, ignore_errors=True); shutil.rmtree(OUT, ignore_errors=True)
for d in (OUT, BASE + "/home", BASE + "/mock", BASE + "/bin", BASE + "/dest", BASE + "/profile"):
    os.makedirs(d)
procs, results = [], []

def ok(cond, msg):
    results.append(bool(cond))
    print(("ok   " if cond else "FAIL ") + msg, flush=True)
    if not cond:
        raise SystemExit("FAILED: " + msg)

def spawn(cmd, **kw):
    p = subprocess.Popen(cmd, **kw); procs.append(p); return p

def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p

def http(method, url, body=None):
    r = urllib.request.Request(url, data=body, method=method)
    return urllib.request.urlopen(r, timeout=20).read().decode()

home = BASE + "/home"
env = dict(os.environ, DISPLAY=DISPLAY, HOME=home, TAURI_WEBVIEW_AUTOMATION="true",
           PATH=BASE + "/bin:" + os.environ["PATH"], WEBKIT_DISABLE_COMPOSITING_MODE="1",
           MYDOWNLOADER_REMOTE_SECRETS_FILE=BASE + "/secrets.json")
env["MYDOWNLOADER_REMOTE_TEST_LOOPBACK"] = "1"  # debug builds: the two apps pair over loopback, as in src-tauri/e2e/e2e.py remote
# debug builds only: let page reads for the extension reach the mock page server on 127.0.0.1
# (release builds refuse internal addresses for remote callers and the extension)
env["MYDOWNLOADER_PAGES_ALLOW_LOOPBACK"] = "1"
env.pop("XDG_DATA_HOME", None); env.pop("DBUS_SESSION_BUS_ADDRESS", None)
open(BASE + "/bin/xdg-open", "w").write("#!/bin/sh\nexit 0\n"); os.chmod(BASE + "/bin/xdg-open", 0o755)
open(BASE + "/bin/app", "w").write(f"#!/bin/sh\nexec {APP} \"$@\" 2>> {BASE}/app-stderr.log\n"); os.chmod(BASE + "/bin/app", 0o755)

home2 = BASE + "/home2"; os.makedirs(home2)
env2 = dict(env, HOME=home2, MYDOWNLOADER_REMOTE_SECRETS_FILE=BASE + "/secrets-host.json")
open(BASE + "/bin/app2", "w").write(f"#!/bin/sh\nexec {APP} \"$@\" 2>> {BASE}/app2-stderr.log\n"); os.chmod(BASE + "/bin/app2", 0o755)

def node(phase, extra):
    e = dict(os.environ, NODE_PATH=NODE_PATH, EXT_DIR=EXT_DIR, PROFILE=BASE + "/profile", PHASE=phase,
             **{k: str(v) for k, v in extra.items()})
    p = subprocess.run(["node", os.path.join(HERE, "extension.e2e.cjs")], env=e, text=True, capture_output=True, timeout=240)
    sys.stdout.write(p.stdout); sys.stderr.write(p.stderr)
    return p.returncode

try:
    spawn(["Xvfb", DISPLAY, "-screen", "0", "1280x800x24", "-nolisten", "tcp"], stderr=subprocess.DEVNULL); time.sleep(1)
    spawn(["openbox"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    mock = spawn([MOCK, BASE + "/mock", "60"], stdout=subprocess.PIPE, text=True)
    api = mock.stdout.readline().strip().split("=", 1)[1]
    pages_root = mock.stdout.readline().strip().split("=", 1)[1]
    mock.stdout.readline()
    api_root = api.rsplit("/api/v2", 1)[0]
    env["MYDOWNLOADER_API_BASE"] = api; env2["MYDOWNLOADER_API_BASE"] = api
    manifest = {m["id"]: m for m in json.load(open(BASE + "/mock/manifest.json"))}
    print("mock api:", api, "pages:", pages_root)

    driver = spawn(["WebKitWebDriver", f"--port={DRIVER_PORT}"], env=env, stdout=open(BASE + "/driver.log", "w"), stderr=subprocess.STDOUT)
    time.sleep(1)
    driver2 = spawn(["WebKitWebDriver", f"--port={DRIVER_PORT + 1}"], env=env2, stdout=open(BASE + "/driver2.log", "w"), stderr=subprocess.STDOUT)
    time.sleep(1)
    w = WD(DRIVER_PORT); w.start(BASE + "/bin/app")
    w.wait(lambda: w.js("return !!window.__TAURI_INTERNALS__ && !!document.querySelector('nav')"), 30, "UI")
    w.invoke("login", email="test@example.com", password="secret", code=None, remember=False)
    ok(w.invoke("get_account")["loggedIn"], "the app is signed in to the mock Rapidgator")
    w.invoke("set_settings", settings=dict(w.invoke("get_settings"), clipboardMonitor=False))

    # ---- a second app instance is "another PC": the first one controls it, so it becomes a target
    h = WD(DRIVER_PORT + 1); h.start(BASE + "/bin/app2")
    h.wait(lambda: h.js("return !!window.__TAURI_INTERNALS__ && !!document.querySelector('nav')"), 30, "UI of the second app")
    h.invoke("login", email="test@example.com", password="secret", code=None, remember=False)
    hp, cp = free_port(), free_port()
    hcfg = h.invoke("get_remote_config")
    h.invoke("set_remote_config", config=dict(hcfg, enabled=True, listenPort=hp, extensionPort=free_port(), deviceName="E2E Other PC"))
    h.wait(lambda: h.invoke("get_remote_status")["state"] == "listening", 15, "second app listening")
    offer = h.invoke("start_pairing", role="full")
    cfg0 = w.invoke("get_remote_config")
    port = free_port()
    w.invoke("set_remote_config", config=dict(cfg0, enabled=True, listenPort=cp, extensionEnabled=True, extensionPort=port, deviceName="E2E This PC"))
    w.wait(lambda: w.invoke("get_remote_status")["state"] == "listening", 15, "first app listening")
    rh = w.invoke("pair_with_host", code=offer["code"], name="E2E This PC")
    host_id = rh["id"]
    w.invoke("remote_attach", hostId=host_id)
    ok(rh["name"] == "E2E Other PC", f"the first app controls the second one: {rh['name']}")

    # ---- the extension endpoint through the app's own commands
    ok(not cfg0["extensionEnabled"] and cfg0["extensionPort"] == 47821, "extension endpoint off by default, default port 47821")
    ok(w.invoke("get_remote_config")["extensionEnabled"], f"extension endpoint enabled on 127.0.0.1:{port}")
    code = w.invoke("start_extension_pairing")["code"]
    ok(len(code) == 8, "the app made an 8-character pairing code")

    # ---- the files of the mock the extension will send
    file_id, file_name = "44444444444444444444444444444444", "notes.txt"
    link = f"https://rapidgator.net/file/{file_id}/{file_name}.html"
    m2 = next(iter(manifest.values()))
    link2 = f"https://rapidgator.net/file/{m2['id']}/{m2['name']}.html"
    page_ids = ["4101", "4102"]
    for i, vol in zip(page_ids, (1, 2)):
        http("POST", f"{api_root}/ctl/addfile/{i}/{urllib.parse.quote(f'Ext Saga 第{vol:02d}巻.zip')}", b"book-%s" % i.encode() * 300)
    links = "\n".join(f'<a href="https://rapidgator.net/file/{i}/x.zip.html">{i}</a>' for i in page_ids)
    http("POST", f"{pages_root}/ctl/pageset/extlist?enc=utf-8",
         f'<html><head><meta charset="utf-8"><title>Ext Saga 第1-2巻</title></head><body>{links}</body></html>'.encode())
    page_url = f"{pages_root}/p/extlist"

    def package_names():
        return [i["name"] for p in w.invoke("list_packages") for i in p["items"]]

    common = dict(EXT_PORT=port, CODE=code, LINK=link, LINK2=link2, PAGE_URL=page_url, OUT=OUT)

    # ---- phase 1: pair through the options page, send a link and a page, refusals
    rc = node("1", common)
    ok(rc == 0, "Playwright phase 1 (pairing, sending, refusals) passed")
    w.wait(lambda: file_name in package_names(), 30, "link package in the app")
    ok(file_name in package_names(), f"the Rapidgator link sent by the extension appeared in the app: {file_name}")
    w.wait(lambda: sum("Ext Saga" in n for n in package_names()) == 2, 30, "page links in the app")
    ok(True, "the links of the page sent by the extension appeared in the app (Ext Saga 第01巻 / 第02巻)")
    hnames = lambda: [i["name"] for p in h.invoke("list_packages") for i in p["items"]]
    h.wait(lambda: m2["name"] in hnames(), 30, "package on the other PC")
    ok(m2["name"] in hnames() and m2["name"] not in package_names(), f"the link sent to the other PC through the extension is in ITS list ({m2['name']}) and not in the sending PC's")
    exts = w.invoke("list_extensions")
    ok(len(exts) == 1 and exts[0]["origin"].startswith("chrome-extension://") and exts[0]["name"] == "Chrome",
       f"the app lists the paired extension: {exts}")
    ok(w.invoke("get_remote_config")["extensionPort"] == port, "settings still as set")

    # ---- the owner revokes it in the app: the next send must fail cleanly
    w.invoke("revoke_extension", id=exts[0]["id"])
    rc = node("2", common)
    ok(rc == 0, "Playwright phase 2 (revoked token, persistence across browser restart) passed")
    print("PASS", sum(results), "checks")
finally:
    try:
        w.quit()
    except Exception:
        pass
    try:
        subprocess.run(["pkill", "-P", str(driver.pid)]); subprocess.run(["pkill", "-P", str(driver2.pid)])  # the app the driver started, and only that one
    except Exception:
        pass
    try:
        h.quit()
    except Exception:
        pass
    if os.path.exists(BASE + "/app-stderr.log"):
        shutil.copy(BASE + "/app-stderr.log", OUT + "/app-stderr.log")
    for p in reversed(procs):
        try: p.terminate()
        except Exception: pass
