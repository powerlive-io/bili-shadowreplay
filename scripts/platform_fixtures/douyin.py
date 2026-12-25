"""Collect a Douyin H5 reflow response using the public web room ID."""

import json
import re
from urllib.parse import urlencode

from .common import FixtureError, http_get, redact

REFERER = "https://live.douyin.com/"
SOURCE = "webcast.amemv.com/webcast/room/reflow/info"


def public_rooms() -> list[str]:
    # The home page also contains stale webRid values in site configuration.
    # The category feed embeds actual room entries in JSON string chunks.
    page = http_get(REFERER + "categorynew/4_101", referer=REFERER)
    ids = re.findall(r'\\"web_rid\\"\s*:\s*\\"([0-9]+)\\"', page)
    return list(dict.fromkeys(ids))[:3]


def _image(image: dict) -> dict:
    urls = image.get("url_list")
    if not isinstance(urls, list) or not all(isinstance(url, str) for url in urls):
        raise FixtureError("invalid image URL list")
    return {"url_list": urls}


def pull_urls(stream: dict) -> dict:
    # Only retain the two sources read by get_room_info_h5. In particular, the
    # SDK payload is JSON *inside a string* and can contain signed URLs too.
    result = {}
    hls = stream.get("hls_pull_url")
    if isinstance(hls, str) and hls.startswith(("https://", "http://")):
        result["hls_pull_url"] = hls
    pull = stream.get("live_core_sdk_data", {}).get("pull_data", {})
    if pull.get("stream_data"):
        sdk = json.loads(pull["stream_data"])
        data = {}
        for quality, variants in sdk.get("data", sdk).items():
            for name, urls in variants.items():
                if not isinstance(urls, dict):
                    continue
                media = {
                    key: url
                    for key, url in urls.items()
                    if key in ("hls", "flv")
                    and isinstance(url, str)
                    and url.startswith(("https://", "http://"))
                }
                if media:
                    data.setdefault(quality, {})[name] = media
        if data.keys() - {"ao"}:
            result["live_core_sdk_data"] = {
                "pull_data": {"stream_data": json.dumps({"data": redact(data)})}
            }
    if not result:
        raise FixtureError("no video pull URL")
    return result


def fetch(room_id: str, cookie: str) -> dict[str, object]:
    page = http_get(REFERER + room_id, cookie=cookie, referer=REFERER)
    uid = re.search(r'\\"sec_uid\\":\\"([\w.-]+)\\"', page)
    room = re.search(r'\\"roomId\\":\\"([0-9]+)\\"', page)
    if not uid or not room:
        raise FixtureError("room page missing sec_uid or roomId")
    query = urlencode(
        {
            "type_id": 0,
            "live_id": 1,
            "version_code": "99.99.99",
            "app_id": 1128,
            "room_id": room[1],
            "sec_user_id": uid[1],
            "aid": 6383,
            "device_platform": "web",
        }
    )
    h5 = json.loads(http_get(f"https://{SOURCE}/?{query}", cookie=cookie, referer=REFERER))
    code = h5.get("status_code")
    if type(code) is not int or code != 0:
        raise FixtureError(
            f"H5 reflow: status_code={code}" if type(code) is int else "invalid H5 response"
        )
    raw = h5["data"]["room"]
    if raw.get("status") != 2:
        raise FixtureError("room is not live")
    owner = raw["owner"]
    if (
        raw["id_str"] != room[1]
        or type(raw["id"]) is not int
        or raw["id"] != int(room[1])
        or owner["sec_uid"] != uid[1]
        or not isinstance(raw["title"], str)
        or not isinstance(owner["nickname"], str)
        or type(h5["extra"]["now"]) is not int
    ):
        raise FixtureError("inconsistent H5 room or owner")

    # Keep the Rust H5 model's public fields, not the authenticated viewer,
    # other audience members, location, device IDs, or push endpoints.
    info = {
        "id": raw["id"],
        "id_str": raw["id_str"],
        "title": raw["title"],
        "owner": {
            "nickname": owner["nickname"],
            "sec_uid": owner["sec_uid"],
            "avatar_thumb": _image(owner["avatar_thumb"]),
        },
    }
    if raw.get("cover"):
        info["cover"] = _image(raw["cover"])

    def response(**fields):
        return {
            "status_code": 0,
            "extra": {"now": h5["extra"]["now"]},
            "data": {"room": {**info, **fields}, "user": {"nickname": "", "sec_uid": ""}},
        }

    return {
        "douyin_room_info.json": response(
            status=raw["status"], stream_url=pull_urls(raw["stream_url"])
        ),
        "douyin_room_offline.json": response(status=4),
        "douyin_meta.txt": (
            f"web_rid={room_id}\nroom_id={room[1]}\nsec_user_id={uid[1]}\nsource={SOURCE}\n"
        ),
    }
