"""The platform's side of sowing (quality decision 0110): signing in, the
source the seed's tables are read through, and its seed history, over the
quality module's API (`/quality/api/quality/…`).

The quality module's routes take the platform's session (the core's
forward authentication reads a session, not a service account's token):
the command signs in as a person who may manage the source
(`quality:ManageSources`). Through the installation's agent (`qd config
seed`) the same calls go over [`agent_link`] and the agent makes them with
its certificate. Never prints the password or the session.
"""
from __future__ import annotations

from urllib.parse import quote


class PlatformError(Exception):
    """The platform refused or did not answer: what and its code."""


class Platform:
    """The quality module's routes with a person's session (`--platform`,
    `--email`), or through the installation's agent (`link`: `qd config
    seed`, [`agent_link`]), which signs nothing in: the agent's
    certificate is who calls."""

    def __init__(self, base: str | None = None, verify: bool | str = True, link=None):
        self.link = link
        if link is not None:
            return
        import requests  # noqa: PLC0415 (only when sowing)

        self.base = (base or "").rstrip("/")
        self.http = requests.Session()
        self.http.verify = verify
        self.http.headers["user-agent"] = "seed-sow"

    def _url(self, path: str) -> str:
        return f"{self.base}/quality/api{path}"

    def _csrf(self) -> dict[str, str]:
        return {"x-csrf-token": self.http.cookies.get("csrf", "")}

    def _get(self, path: str, timeout: int = 30):
        if self.link is not None:
            return self.link.request("GET", path)
        return self.http.get(self._url(path), timeout=timeout)

    def _change(self, method: str, path: str, *, json_body=None, params=None, timeout: int = 60):
        if self.link is not None:
            return self.link.request(method, path, json_body=json_body, params=params)
        return self.http.request(method, self._url(path), json=json_body, params=params,
                                 headers=self._csrf(), timeout=timeout)

    def _check(self, r, what: str, ok=(200, 201, 204)):
        if r.status_code in ok:
            return r
        code = ""
        try:
            body = r.json()
            code = body.get("error") or body.get("code") or ""
        except ValueError:
            pass
        raise PlatformError(f"{what}: HTTP {r.status_code} {code}".strip())

    def sign_in(self, email: str, password: str) -> None:
        if self.link is not None:
            return
        r = self.http.post(f"{self.base}/api/auth/login", json={"email": email, "password": password},
                           timeout=30)
        self._check(r, "signing in", ok=(200,))
        if not self.http.cookies.get("csrf"):
            raise PlatformError("signing in: no session came back")

    def source(self, name: str) -> dict | None:
        r = self._check(self._get("/quality/sources"), "the sources")
        return next((s for s in r.json() if s["name"] == name), None)

    def declared(self, name: str) -> dict | None:
        r = self._get("/quality/declared-sources")
        if r.status_code == 403:
            return None
        self._check(r, "the declared sources")
        return next((s for s in r.json() if s["name"] == name), None)

    def put_source(self, name: str, body: dict) -> int:
        r = self._change("PUT", f"/quality/sources/{quote(name)}", json_body=body)
        if r.status_code == 422:
            errors = [f"{e.get('code')}:{e.get('field') or ''}" for e in r.json().get("errors", [])]
            raise PlatformError(f"the source was refused: {', '.join(errors)}")
        return self._check(r, "saving the source").status_code

    def seed(self, name: str) -> dict:
        r = self._get(f"/quality/sources/{quote(name)}/seed")
        if r.status_code == 404:
            return {"steps": [], "events": []}
        return self._check(r, "the source's seed").json()

    def record(self, name: str, step: str, hash_: str, release: str, event: str,
               rows: dict[str, int]) -> None:
        body = {"step": step, "hash": hash_, "release": release, "event": event, "rows": rows}
        r = self._change("POST", f"/quality/sources/{quote(name)}/seed", json_body=body)
        self._check(r, f"recording {step} {event}", ok=(200,))

    def list_tables(self, name: str, database: str | None = None) -> None:
        params = {"database": database} if database else {}
        r = self._change("POST", f"/quality/sources/{quote(name)}/tables", params=params)
        self._check(r, f"listing {database or name}'s tables", ok=(200, 202, 204))


def applied(history: dict) -> dict[str, str]:
    """The steps the platform says are applied: id → hash."""
    return {s["step"]: s["hash"] for s in history.get("steps", []) if s["state"] == "applied"}
