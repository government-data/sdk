"""A stand-in of the platform's routes sow.py uses (quality decision 0110),
for trying the command without an installation: signing in, the sources,
their seed history with the quality module's order rules, and listing a
source's tables. Plain HTTP on 127.0.0.1, one account (email and password
from STUB_EMAIL and STUB_PASSWORD), state in memory, printed as JSON on
GET /stub/state (no secret: a source's secrets by name only).

    STUB_EMAIL=a@example.org STUB_PASSWORD=… python3 tests/seed/platform_stub.py 18080
"""
import json
import os
import re
import secrets
import sys
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

STATE = {"sources": {}, "events": [], "listed": []}
SESSION = {"token": secrets.token_hex(16), "csrf": secrets.token_hex(16)}
SOURCE = re.compile(r"^/quality/api/quality/sources/([a-z][a-z0-9_]*)(/seed|/tables)?$")


def steps(source: str) -> dict[str, dict]:
    out: dict[str, dict] = {}
    for e in STATE["events"]:
        if e["source"] == source:
            out[e["step"]] = e
    return out


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, code: int, body=None, headers=()):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(code)
        for k, v in headers:
            self.send_header(k, v)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def body(self):
        n = int(self.headers.get("content-length") or 0)
        return json.loads(self.rfile.read(n) or b"null")

    def signed_in(self, write: bool) -> bool:
        cookies = dict(c.strip().split("=", 1) for c in (self.headers.get("cookie") or "").split(";")
                       if "=" in c)
        if cookies.get("session") != SESSION["token"]:
            self.reply(401, {"error": "unauthorized"})
            return False
        if write and self.headers.get("x-csrf-token") != SESSION["csrf"]:
            self.reply(403, {"error": "csrf"})
            return False
        return True

    def do_GET(self):  # noqa: N802
        if self.path == "/stub/state":
            return self.reply(200, STATE)
        if not self.signed_in(False):
            return None
        if self.path == "/quality/api/quality/sources":
            return self.reply(200, list(STATE["sources"].values()))
        if self.path == "/quality/api/quality/declared-sources":
            return self.reply(200, [])
        m = SOURCE.match(self.path)
        if m and m.group(2) == "/seed":
            name = m.group(1)
            if name not in STATE["sources"] and not steps(name):
                return self.reply(404, {"error": "not_found"})
            st = [{"step": s, "state": e["event"], **{k: e[k] for k in
                   ("hash", "release", "rows", "recorded_by", "recorded_at")}}
                  for s, e in sorted(steps(name).items())]
            ev = [e for e in reversed(STATE["events"]) if e["source"] == name]
            return self.reply(200, {"source": name, "steps": st, "events": ev})
        return self.reply(404, {"error": "not_found"})

    def do_POST(self):  # noqa: N802
        if self.path == "/api/auth/login":
            b = self.body()
            if (b.get("email"), b.get("password")) != (os.environ["STUB_EMAIL"],
                                                       os.environ["STUB_PASSWORD"]):
                return self.reply(401, {"error": "invalid_credentials"})
            return self.reply(200, {"admin_id": "stub-admin"}, [
                ("set-cookie", f"session={SESSION['token']}; Path=/; HttpOnly"),
                ("set-cookie", f"csrf={SESSION['csrf']}; Path=/")])
        if not self.signed_in(True):
            return None
        m = SOURCE.match(self.path.split("?")[0])
        if m and m.group(2) == "/tables":
            STATE["listed"].append(self.path.split("/sources/")[1])
            return self.reply(202, {"job": "stub"})
        if m and m.group(2) == "/seed":
            return self.record(m.group(1), self.body())
        return self.reply(404, {"error": "not_found"})

    def record(self, name: str, b: dict):
        if name not in STATE["sources"]:
            return self.reply(404, {"error": "not_found"})
        if not re.match(r"^\d{4}-[a-z0-9][a-z0-9-]*$", b["step"]) \
                or not re.match(r"^sha256:[0-9a-f]{64}$", b["hash"]):
            return self.reply(422, {"error": "step"})
        states = {s: e["event"] for s, e in steps(name).items()}
        on = states.get(b["step"]) == "applied"
        if b["event"] == "applied" and on:
            return self.reply(409, {"error": "already_applied"})
        if b["event"] == "undone" and not on:
            return self.reply(409, {"error": "not_applied"})
        if any(s > b["step"] and v == "applied" for s, v in states.items()):
            return self.reply(409, {"error": "out_of_order"})
        STATE["events"].append({"source": name, **b, "recorded_by": "stub-admin",
                                "recorded_at": datetime.now(timezone.utc).isoformat()})
        return self.do_GET_seed(name)

    def do_GET_seed(self, name):  # noqa: N802
        self.path = f"/quality/api/quality/sources/{name}/seed"
        return self.do_GET()

    def do_PUT(self):  # noqa: N802
        if not self.signed_in(True):
            return None
        m = SOURCE.match(self.path)
        if not m or m.group(2):
            return self.reply(404, {"error": "not_found"})
        b, name = self.body(), m.group(1)
        old = STATE["sources"].get(name)
        kept = set(old["secrets"]) if old else set()
        STATE["sources"][name] = {"name": name, "driver": b["driver"], "fields": b["fields"],
                                  "secrets": sorted(kept | set(b.get("secrets") or {}))}
        return self.reply(204 if old else 201)


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
