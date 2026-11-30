"""Minimal W3C WebDriver client (talks to WebKitWebDriver) plus helpers."""
import json, time, urllib.request, subprocess, os

class WD:
    def __init__(self, port=4444):
        self.base = f"http://127.0.0.1:{port}"
        self.sid = None

    def _req(self, method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        r = urllib.request.Request(self.base + path, data=data, method=method,
                                   headers={"Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(r, timeout=120) as resp:
                return json.loads(resp.read() or b"{}").get("value")
        except urllib.error.HTTPError as e:
            raise RuntimeError(f"{method} {path}: {e.read().decode()[:400]}")

    def start(self, binary, args=None):
        caps = {"capabilities": {"alwaysMatch": {
                "webkitgtk:browserOptions": {"binary": binary, "args": args or []}}}}
        v = self._req("POST", "/session", caps)
        self.sid = v["sessionId"]
        return v

    def s(self, path):
        return f"/session/{self.sid}{path}"

    def js(self, script, *args):
        return self._req("POST", self.s("/execute/sync"), {"script": script, "args": list(args)})

    def ajs(self, script, *args):
        return self._req("POST", self.s("/execute/async"), {"script": script, "args": list(args)})

    def invoke(self, _command, **a):
        """Call a real Tauri command from the page."""
        r = self.ajs("const [c,a,done]=[arguments[0],arguments[1],arguments[arguments.length-1]];"
                     "window.__TAURI_INTERNALS__.invoke(c,a).then(v=>done({ok:v}),e=>done({err:String(e)}));", _command, a)
        if "err" in r:
            raise RuntimeError(r["err"])
        return r["ok"]

    def find(self, css=None, xpath=None):
        using, value = ("css selector", css) if css else ("xpath", xpath)
        v = self._req("POST", self.s("/element"), {"using": using, "value": value})
        return list(v.values())[0]

    def find_all(self, css=None, xpath=None):
        using, value = ("css selector", css) if css else ("xpath", xpath)
        return [list(e.values())[0] for e in self._req("POST", self.s("/elements"), {"using": using, "value": value})]

    def click(self, el):
        try:
            self._req("POST", self.s(f"/element/{el}/click"), {})
        except RuntimeError as e:
            if "intercepted" not in str(e):
                raise
            self.js("arguments[0].scrollIntoView({block:'center'}); arguments[0].click()", {"element-6066-11e4-a52e-4f735466cecf": el})

    def clear(self, el):
        self._req("POST", self.s(f"/element/{el}/clear"), {})

    def keys(self, el, text):
        self._req("POST", self.s(f"/element/{el}/value"), {"text": text})

    def text(self, el):
        return self._req("GET", self.s(f"/element/{el}/text"))

    def screenshot(self, path):
        import base64
        open(path, "wb").write(base64.b64decode(self._req("GET", self.s("/screenshot"))))

    def wait(self, fn, timeout=30, what="condition"):
        end = time.time() + timeout
        last = None
        while time.time() < end:
            try:
                v = fn()
                if v:
                    return v
            except Exception as e:  # element not there yet
                last = e
            time.sleep(0.25)
        raise TimeoutError(f"timeout waiting for {what}: {last}")

    def quit(self):
        try:
            self._req("DELETE", f"/session/{self.sid}")
        except Exception:
            pass
