"""Collect a consistent Bilibili room, anchor, HLS stream and media playlist."""

import json
import re
from datetime import datetime
from urllib.parse import urlsplit

from .common import FixtureError, RateLimited, http_get

LIVE = "https://live.bilibili.com/"
API = "https://api.live.bilibili.com"
MAX_PLAYLIST_SEGMENTS = 6


def _data(path: str, cookie: str = "") -> dict:
    endpoint = urlsplit(path).path.rsplit("/", 1)[-1]
    try:
        response = json.loads(http_get(API + path, cookie=cookie, referer=LIVE))
    except RateLimited:
        raise
    except FixtureError as exc:
        raise FixtureError(f"{endpoint}: {exc}") from None
    except json.JSONDecodeError:
        raise FixtureError(f"{endpoint}: invalid JSON") from None
    code = response.get("code")
    if type(code) is not int or code != 0 or not isinstance(response.get("data"), dict):
        raise FixtureError(
            f"{endpoint}: code={code}" if type(code) is int else f"{endpoint}: invalid response"
        )
    return response["data"]


def public_rooms() -> list[str]:
    data = _data("/xlive/web-interface/v1/webMain/getMoreRecList?platform=web")
    ids = [item.get("roomid") for item in data.get("recommend_room_list") or []]
    return list(dict.fromkeys(str(rid) for rid in ids if type(rid) is int and rid > 0))[:3]


def _room_info(room_id: str, cookie: str) -> dict:
    data = _data(f"/room/v1/Room/get_info?room_id={room_id}", cookie)
    if data.get("live_status") != 1 or type(data["live_status"]) is not int:
        raise FixtureError("room is not live")
    if any(type(data[k]) is not int or not 0 < data[k] < 2**63 for k in ("room_id", "uid")):
        raise FixtureError("invalid room or owner id")
    if int(room_id) not in (data["room_id"], data.get("short_id")):
        raise FixtureError("mismatched room info")
    fields = ("title", "user_cover", "keyframe", "live_time")
    if not all(isinstance(data[k], str) and data[k].strip() for k in fields):
        raise FixtureError("missing room metadata")
    if data["live_time"] != "0000-00-00 00:00:00":
        datetime.strptime(data["live_time"], "%Y-%m-%d %H:%M:%S")
    return {k: data[k] for k in ("room_id", "uid", "live_status", *fields)}


def _user_info(room_id: int, uid: int, cookie: str) -> dict:
    # Use the live room's anchor, not the unrelated space card endpoint.
    info = _data(f"/live_user/v1/UserInfo/get_anchor_in_room?roomid={room_id}", cookie)["info"]
    if str(info["uid"]) != str(uid):
        raise FixtureError("mismatched user info")
    if not all(isinstance(info[k], str) for k in ("uname", "face")):
        raise FixtureError("invalid user info")
    if not info["uname"].strip() or not info["face"].startswith(("http://", "https://")):
        raise FixtureError("missing user name or avatar")
    # The live endpoint has no profile bio. Match parse_user_info_response's default.
    return {"mid": uid, "name": info["uname"], "face": info["face"], "sign": ""}


def _select(items: list, field: str, value: str) -> dict:
    for item in items:
        if item.get(field) == value:
            return item
    raise FixtureError(f"missing {value} stream")


def _play_info(room_id: int, uid: int, cookie: str) -> tuple[dict, list[str]]:
    data = _data(
        "/xlive/web-room/v2/index/getRoomPlayInfo"
        f"?room_id={room_id}&protocol=1&format=2&codec=0&qn=10000&platform=h5",
        cookie,
    )
    if data["room_id"] != room_id or data["uid"] != uid or data.get("live_status") != 1:
        raise FixtureError("mismatched or offline play info")
    streams = data["playurl_info"]["playurl"]["stream"]
    hls = _select(streams, "protocol_name", "http_hls")
    fmp4 = _select(hls["format"], "format_name", "fmp4")
    avc = _select(fmp4["codec"], "codec_name", "avc")
    base = avc["base_url"]
    if not base.startswith("/") or not urlsplit(base).path.endswith(".m3u8"):
        raise FixtureError("invalid playlist path")

    # Keep the signed URLs only in memory, separate from the public fixture.
    urls = {}
    for node in avc["url_info"]:
        host = urlsplit(node["host"])
        if host.scheme not in ("http", "https") or not host.hostname or host.username is not None:
            continue
        origin = f"{host.scheme}://{host.netloc}"
        extra = node["extra"].lstrip("?&")
        path = base.rstrip("?&")
        separator = "&" if "?" in path else "?"
        url = path + (separator + extra if extra else "")
        urls.setdefault(origin, origin + url)
        if len(urls) == 2:
            break
    if not urls:
        raise FixtureError("no usable CDN host")
    codec = {
        "codec_name": "avc",
        "base_url": urlsplit(base).path,
        "url_info": [{"host": host, "extra": "?redacted=1"} for host in urls],
        "drm": avc.get("drm") is True,
    }
    fmt = {"format_name": "fmp4", "codec": [codec]}
    stream = {"protocol_name": "http_hls", "format": [fmt]}
    play = {"room_id": room_id, "uid": uid, "playurl_info": {"playurl": {"stream": [stream]}}}
    return play, list(urls.values())


def _clean_playlist(body: str) -> str:
    """Keep complete media segments, not master playlists or opaque CDN tags."""
    lines = body.lstrip("\ufeff \n\r").splitlines()
    if not lines or lines[0].strip() != "#EXTM3U":
        raise FixtureError("not an HLS playlist")
    cleaned = ["#EXTM3U"]
    seen = set()
    pending = False
    segments = 0
    for raw in lines[1:]:
        line = raw.strip()
        if not line:
            continue
        tag, _, value = line.partition(":")
        if tag in ("#EXT-X-TARGETDURATION", "#EXT-X-MEDIA-SEQUENCE", "#EXT-X-VERSION"):
            if not value.isdecimal() or int(value) < 1:
                raise FixtureError("invalid playlist header")
            seen.add(tag)
        elif tag == "#EXT-X-MAP":
            uri = re.search(r'URI="([^"]+)"', value)
            if not uri:
                raise FixtureError("invalid initialization segment")
            line = f'#EXT-X-MAP:URI="{urlsplit(uri[1]).path}"'
        elif tag == "#EXTINF":
            duration = value.partition(",")[0]
            if pending or not re.fullmatch(r"\d+(?:\.\d+)?", duration) or float(duration) <= 0:
                raise FixtureError("invalid segment duration")
            pending = True
            line = f"#EXTINF:{duration},"
        elif line.startswith("#"):
            continue
        else:
            line = urlsplit(line).path
            if not pending or not line.endswith((".m4s", ".ts")):
                raise FixtureError("invalid media segment")
            segments += 1
            pending = False
        cleaned.append(line)
        if segments == MAX_PLAYLIST_SEGMENTS:
            break
    if not segments or pending or not {"#EXT-X-TARGETDURATION", "#EXT-X-MEDIA-SEQUENCE"} <= seen:
        raise FixtureError("incomplete media playlist")
    return "\n".join(cleaned) + "\n"


def _playlist(urls: list[str]) -> str:
    for url in urls:
        try:
            # Never forward the Bilibili account cookie to a CDN.
            return _clean_playlist(http_get(url, referer=LIVE))
        except RateLimited:
            raise
        except (FixtureError, ValueError):
            continue
    raise FixtureError("no usable media playlist")


def fetch(room_id: str, cookie: str) -> dict[str, object]:
    room = _room_info(room_id, cookie)
    play, urls = _play_info(room["room_id"], room["uid"], cookie)
    user = _user_info(room["room_id"], room["uid"], cookie)
    return {
        "bilibili_room_info.json": {"code": 0, "data": room},
        "bilibili_play_url.json": {"code": 0, "data": play},
        "bilibili_user_info.json": {"code": 0, "data": user},
        "test_playlist.m3u8": _playlist(urls),
    }
