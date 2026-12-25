"""Keep only the Huya mobile page fields read by LiveStreamExtractor."""

import base64
import json
from urllib.parse import parse_qs

from .common import FixtureError, http_get, page_state, public_fields, redact

MOBILE_UA = (
    "Mozilla/5.0 (iPhone; CPU iPhone OS 16_0 like Mac OS X) "
    "AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.0 "
    "Mobile/15E148 Safari/604.1"
)


def public_rooms() -> list[str]:
    # Unlike the other samples, Huya's parser also accepts an offline page.
    return ["599934", "691406"]


def _live_line(raw: str) -> str:
    if not raw:
        return ""
    decoded = base64.b64decode(raw, validate=True).decode("utf-8")
    if not decoded.startswith(("//", "https://", "http://")):
        raise FixtureError("invalid liveLineUrl")
    return base64.b64encode(redact(decoded).encode()).decode("ascii")


def _streams(live: dict) -> list:
    info = live.get("tLiveStreamInfo") or {}
    entries = (info.get("vStreamInfo") or {}).get("value") or []
    streams = []
    for entry in entries:
        fields = ("sFlvUrl", "sFlvUrlSuffix", "sStreamName")
        if not all(isinstance(entry.get(k), str) and entry[k] for k in fields):
            continue
        params = parse_qs(entry.get("sFlvAntiCode") or "")
        if not ("fm" in params and "wsTime" in params):
            continue
        stream = redact(public_fields(entry, *fields, "iMobilePriorityRate"))
        # Rust requires a base64 template and expiry. Use a dummy "fixture"
        # template rather than storing any of the server's signing inputs.
        stream["sFlvAntiCode"] = "fm=Zml4dHVyZQ%3D%3D&wsTime=0"
        streams.append(stream)
    return streams


def fetch(room_id: str, cookie: str) -> dict[str, object]:
    html = http_get(
        f"https://m.huya.com/{room_id}", cookie=cookie, referer="https://m.huya.com/", ua=MOBILE_UA
    )
    root = page_state(html, r"window\.HNF_GLOBAL_INIT")
    room = root.get("roomInfo") or {}
    profile = room.get("tProfileInfo") or {}
    live = room.get("tLiveInfo") or {}
    status = room.get("eLiveStatus")
    uid = profile.get("lUid") or live.get("lUid")
    nick = profile.get("sNick") or live.get("sNick")
    if (
        type(status) is not int
        or type(uid) is not int
        or uid <= 0
        or not isinstance(nick, str)
        or not nick
    ):
        raise FixtureError("missing room or profile data")
    if str(live.get("lProfileRoom") or profile.get("lProfileRoom")) != room_id:
        raise FixtureError("room id mismatch")

    line = _live_line((root.get("roomProfile") or {}).get("liveLineUrl"))
    streams = _streams(live)
    if status == 2 and not line and not streams:
        raise FixtureError("missing live stream data")
    fields = ("lUid", "sNick", "sAvatar180", "lProfileRoom")
    live_info = redact(public_fields(live, *fields, "sScreenshot", "sIntroduction"))
    live_info["tLiveStreamInfo"] = {"vStreamInfo": {"value": streams}}
    state = {
        "roomProfile": {"liveLineUrl": line},
        "roomInfo": {
            "eLiveStatus": status,
            "tProfileInfo": redact(public_fields(profile, *fields)),
            "tLiveInfo": live_info,
        },
    }
    # No scripts or markup from the original page, including in a room title.
    payload = json.dumps(state, ensure_ascii=False).replace("<", "\\u003c")
    return {
        "huya_room_page.html": (
            '<!DOCTYPE html><meta charset="utf-8">\n'
            f"<script>window.HNF_GLOBAL_INIT = {payload};</script>\n"
        )
    }
