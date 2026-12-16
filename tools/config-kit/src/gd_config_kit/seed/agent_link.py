"""The platform through the installation's agent (`qd config seed`,
quality decision 0110): the agent runs this kit in a container
on the master, and makes the platform's calls itself with its own
certificate, on the quality module's seed routes for the update agent
(`/modules/quality/updater/v1/seed/…`). The container holds no
credential of the platform and opens no connection to it.

One JSON object per line. The kit writes its calls on its standard output
(what a person reads goes to standard error):

    {"call": 1, "method": "GET", "path": "/quality/sources/sqlserver/seed"}
    {"call": 2, "method": "PUT", "path": "/quality/sources/sqlserver", "body": {...}}
    {"call": 3, "method": "POST", "path": "/quality/sources/sqlserver/tables",
     "query": {"database": "X"}}
    {"ask": "source sqlserver reads …; point it at …?"}

and reads the agent's answers on its standard input, in order:

    {"call": 1, "status": 200, "body": {...}}
    {"call": 1, "error": "the agent refused or could not reach quality: why"}
    {"answer": true}

Before any call, the agent's first line hands the passwords it asked the
person (`{"secrets": {"sql_password": …, "reader_password": …}}`); they
are never written anywhere else.
"""
from __future__ import annotations

import json
import sys
from typing import IO, Any

from .platform_api import PlatformError


class Answer:
    """An answer of the agent, shaped as `requests`' response."""

    def __init__(self, status: int, body: Any):
        self.status_code = status
        self._body = body

    def json(self) -> Any:
        if self._body is None:
            raise ValueError("no body")
        return self._body


class AgentLink:
    """The protocol's two ends: `out` (the agent reads it) and `inp`."""

    def __init__(self, out: IO[str], inp: IO[str]):
        self.out = out
        self.inp = inp
        self.n = 0

    def _send(self, obj: dict) -> None:
        self.out.write(json.dumps(obj, separators=(",", ":")) + "\n")
        self.out.flush()

    def _read(self) -> dict:
        line = self.inp.readline()
        if not line:
            raise PlatformError("the agent closed the link")
        try:
            obj = json.loads(line)
        except ValueError:
            raise PlatformError("the agent's answer is not JSON") from None
        if not isinstance(obj, dict):
            raise PlatformError("the agent's answer is not an object")
        return obj

    def secrets(self) -> dict[str, str]:
        """The agent's first line: the passwords it asked."""
        obj = self._read()
        found = obj.get("secrets")
        if not isinstance(found, dict):
            raise PlatformError("the agent's first line carries no secrets")
        return {str(k): str(v) for k, v in found.items()}

    def request(self, method: str, path: str, *, json_body: Any = None,
                params: dict | None = None) -> Answer:
        self.n += 1
        call: dict[str, Any] = {"call": self.n, "method": method, "path": path}
        if json_body is not None:
            call["body"] = json_body
        if params:
            call["query"] = {str(k): str(v) for k, v in params.items()}
        self._send(call)
        obj = self._read()
        if obj.get("call") != self.n:
            raise PlatformError("the agent answered another call")
        if "error" in obj:
            raise PlatformError(str(obj["error"]))
        return Answer(int(obj.get("status", 0)), obj.get("body"))

    def ask(self, question: str) -> bool:
        """A yes or no the agent asks the person at its terminal."""
        self._send({"ask": question})
        return bool(self._read().get("answer"))


def protocol_streams() -> tuple[IO[str], IO[str]]:
    """The link's ends, and what `print` writes from now on: standard
    error, so that standard output carries the calls alone."""
    out = sys.stdout
    sys.stdout = sys.stderr
    return out, sys.stdin
