"""Extract the active Kuaishou room, excluding the viewer and recommendations."""

import re

from .common import FixtureError, RateLimited, http_get, page_state

MARKER = r"(?:window\['__INITIAL_STATE__'\]|__INITIAL_STATE__)"
LIVE = "https://live.kuaishou.com/"
WWW = "https://www.kuaishou.com/"


def public_rooms() -> list[str]:
    # The previous fixed UID now serves only an error page. Do not use the
    # signed-in viewer's recommendations to discover replacements.
    state = page_state(http_get(LIVE, referer=LIVE), MARKER)
    items = state.get("home", {}).get("homeLiveStream") or []
    ids = [(item.get("author") or {}).get("id") for item in items]
    rooms = [rid for rid in ids if isinstance(rid, str) and re.fullmatch(r"[a-zA-Z0-9_-]+", rid)]
    if not rooms:
        raise FixtureError("no public rooms found; set TEST_KUAISHOU_ROOM_IDS")
    return rooms[:3]


def _strings(source: dict, *keys: str) -> dict:
    return {k: source[k] for k in keys if isinstance(source.get(k), str) and source[k]}


def _play_urls(stream: dict) -> dict:
    result = {}
    for codec in ("h264", "h265"):
        track = (stream.get("playUrls") or {}).get(codec) or {}
        reps = (track.get("adaptationSet") or {}).get("representation") or []
        urls = []
        for rep in reps:
            item = _strings(rep, "url", "name", "qualityType")
            if not item.get("url", "").startswith(("https://", "http://", "//")):
                continue
            if type(rep.get("bitrate")) is int and 0 <= rep["bitrate"] < 2**63:
                item["bitrate"] = rep["bitrate"]
            urls.append(item)
        if urls:
            result[codec] = {"adaptationSet": {"representation": urls}}
    return result


def _room_data(state: dict) -> dict:
    room = state.get("liveroom") or {}
    playlist = room.get("playList")
    if not isinstance(playlist, list) or not playlist:
        raise FixtureError("empty room state")
    index = room.get("activeIndex", 0)
    entry = playlist[index if type(index) is int and 0 <= index < len(playlist) else 0]
    raw = entry.get("liveStream") or {}
    if entry.get("errorType") or raw.get("errorType"):
        raise FixtureError("room returned an error state")

    # Only one of each set of serde aliases can occur in a valid response.
    author = {}
    source = entry.get("author") or {}
    for aliases in (
        ("id", "user_id", "userId"),
        ("name", "user_name", "userName"),
        ("headUrl", "headurl", "avatar"),
    ):
        for key in aliases:
            if isinstance(source.get(key), str) and source[key].strip():
                author[aliases[0]] = source[key]
                break
    if not author.get("id") or not author.get("name"):
        raise FixtureError("missing author data")

    stream = _strings(raw, "coverUrl", "caption", "hlsPlayUrl")
    if not stream.get("coverUrl") and isinstance(raw.get("poster"), str):
        stream["poster"] = raw["poster"]
    urls = _play_urls(raw)
    if urls:
        stream["playUrls"] = urls
    living = entry.get("isLiving", raw.get("living"))
    if living is not True or not (
        urls or stream.get("hlsPlayUrl", "").startswith(("https://", "http://", "//"))
    ):
        raise FixtureError("room is not live or missing stream data")
    data = {"author": author, "liveStream": stream, "isLiving": living}
    if entry.get("config"):
        data["config"] = _strings(entry["config"], "caption")
    return data


def fetch(room_id: str, cookie: str) -> dict[str, object]:
    for base, path in ((LIVE, "u/"), (WWW, "u/"), (WWW, "live/u/")):
        try:
            html = http_get(base + path + room_id, cookie=cookie, referer=base)
            data = _room_data(page_state(html, MARKER))
        except RateLimited:
            raise
        except FixtureError:
            if path == "live/u/":
                raise
            continue
        return {
            "kuaishou_initial_state.json": {"liveroom": {"activeIndex": 0, "playList": [data]}},
            "kuaishou_room_info.json": {"result": 1, "data": data},
            "kuaishou_room_offline.json": {
                "result": 1,
                "data": {
                    "liveStream": {"living": False},
                    "author": data["author"],
                    "isLiving": False,
                },
            },
        }
