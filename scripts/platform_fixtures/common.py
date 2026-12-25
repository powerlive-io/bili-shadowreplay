"""HTTP and output hygiene shared by the recorder fixture collectors."""

import json
import re
import urllib.error
import urllib.request
from http.client import HTTPException

UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) "
    "AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36"
)


class FixtureError(Exception):
    """A diagnostic safe to log. Never include response text, URLs or cookies."""


class RateLimited(FixtureError):
    """Stop trying more rooms on this platform until the next run."""


def http_get(url: str, cookie: str = "", referer: str = "", ua: str = UA) -> str:
    req = urllib.request.Request(url, headers={"User-Agent": ua})
    if referer:
        req.add_header("Referer", referer)
    if cookie:
        if req.type != "https" or "\n" in cookie or "\r" in cookie:
            raise FixtureError("unsafe Cookie header")
        # urllib copies normal headers to redirected requests, even across hosts.
        req.add_unredirected_header("Cookie", cookie)
    try:
        with urllib.request.urlopen(req, timeout=30) as response:
            return response.read().decode("utf-8")
    except urllib.error.HTTPError as exc:
        if exc.code == 429:
            raise RateLimited("HTTP 429") from None
        raise FixtureError(f"HTTP {exc.code}") from None
    except (HTTPException, OSError, UnicodeError, ValueError):
        raise FixtureError("request failed or response was not UTF-8") from None


# Collectors select the public fields they need first. Strip *all* query values
# rather than guessing which of each CDN's changing parameters are credentials.
URL_QUERY = re.compile(r"""((?://|^/)[^\s?#"'<>]+)[?#][^\s"'<>]*""")
SENSITIVE = re.compile(
    r"token|secret|cookie|session|csrf|authorization|signature|anticode|auth_key|sessdata",
    re.I,
)


def redact(value):
    if isinstance(value, dict):
        result = {}
        for key, item in value.items():
            if key == "extra" and "host" in value and isinstance(item, str):
                # Bilibili stores the signed query separately from the URL.
                result[key] = "?redacted=1" if item else ""
            elif SENSITIVE.search(key) or (key.lower() == "sign" and "mid" not in value):
                # In a Bilibili user card "sign" is the public profile bio.
                result[key] = "REDACTED"
            else:
                result[key] = redact(item)
        return result
    if isinstance(value, list):
        return [redact(item) for item in value]
    if isinstance(value, str):
        return URL_QUERY.sub(r"\1", value)
    return value


def page_state(html: str, marker: str) -> dict:
    """Read a JSON object assignment without executing any page scripts."""
    decoder = json.JSONDecoder()
    for match in re.finditer(marker + r"\s*=\s*", html):
        source = html
        for _ in range(8):
            try:
                state, _ = decoder.raw_decode(source, match.end())
            except json.JSONDecodeError as exc:
                # Kuaishou emits JS undefined in some optional fields. Only
                # repair a bare value at the parser error, never a quoted string.
                if exc.msg != "Expecting value" or not source.startswith("undefined", exc.pos):
                    break
                source = source[: exc.pos] + "null" + source[exc.pos + 9 :]
                continue
            if isinstance(state, dict):
                return state
            break
    raise FixtureError("missing or invalid page state")


def public_fields(source: dict, *keys: str) -> dict:
    return {key: source[key] for key in keys if type(source.get(key)) in (str, int, bool)}
