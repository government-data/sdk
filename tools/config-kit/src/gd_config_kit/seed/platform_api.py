"""The platform's side of sowing (quality decision 0110): signing in, the
source the seed's tables are read through, and its seed history, over the
quality module's API (`/quality/api/quality/…`).

The quality module's routes take the platform's session (the core's
forward authentication reads a session, not a service account's token):
the command signs in as a person who may manage the source
(`quality:ManageSources`). Never prints the password or the session.
"""
from __future__ import annotations

from urllib.parse import quote


class PlatformError(Exception):
    """The platform refused or did not answer: what and its code."""


class Platform:
    def __init__(self, base: str, verify: bool | str = True):
        import requests  # noqa: PLC0415 (only when sowing)

        self.base = base.rstrip("/")
        self.http = requests.Session()
        self.http.verify = verify
        self.http.headers["user-agent"] = "seed-sow"

    def _url(self, path: str) -> str:
        return f"{self.base}/quality/api{path}"

    def _csrf(self) -> dict[str, str]:
        return {"x-csrf-token": self.http.cookies.get("csrf", "")}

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
        r = self.http.post(f"{self.base}/api/auth/login", json={"email": email, "password": password},
                           timeout=30)
        self._check(r, "signing in", ok=(200,))
        if not self.http.cookies.get("csrf"):
            raise PlatformError("signing in: no session came back")

    def source(self, name: str) -> dict | None:
        r = self._check(self.http.get(self._url("/quality/sources"), timeout=30), "the sources")
        return next((s for s in r.json() if s["name"] == name), None)

    def declared(self, name: str) -> dict | None:
        r = self.http.get(self._url("/quality/declared-sources"), timeout=30)
        if r.status_code == 403:
            return None
        self._check(r, "the declared sources")
        return next((s for s in r.json() if s["name"] == name), None)

    def put_source(self, name: str, body: dict) -> int:
        r = self.http.put(self._url(f"/quality/sources/{quote(name)}"), json=body,
                          headers=self._csrf(), timeout=60)
        if r.status_code == 422:
            errors = [f"{e.get('code')}:{e.get('field') or ''}" for e in r.json().get("errors", [])]
            raise PlatformError(f"the source was refused: {', '.join(errors)}")
        return self._check(r, "saving the source").status_code

    def seed(self, name: str) -> dict:
        r = self.http.get(self._url(f"/quality/sources/{quote(name)}/seed"), timeout=30)
        if r.status_code == 404:
            return {"steps": [], "events": []}
        return self._check(r, "the source's seed").json()

    def record(self, name: str, step: str, hash_: str, release: str, event: str,
               rows: dict[str, int]) -> None:
        body = {"step": step, "hash": hash_, "release": release, "event": event, "rows": rows}
        r = self.http.post(self._url(f"/quality/sources/{quote(name)}/seed"), json=body,
                           headers=self._csrf(), timeout=60)
        self._check(r, f"recording {step} {event}", ok=(200,))

    def list_tables(self, name: str, database: str | None = None) -> None:
        params = {"database": database} if database else {}
        r = self.http.post(self._url(f"/quality/sources/{quote(name)}/tables"), params=params,
                           headers=self._csrf(), timeout=60)
        self._check(r, f"listing {database or name}'s tables", ok=(200, 202, 204))


def applied(history: dict) -> dict[str, str]:
    """The steps the platform says are applied: id → hash."""
    return {s["step"]: s["hash"] for s in history.get("steps", []) if s["state"] == "applied"}
