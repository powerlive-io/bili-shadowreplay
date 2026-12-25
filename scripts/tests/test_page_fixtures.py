import base64
import json
import unittest
from unittest.mock import patch

from platform_fixtures import huya, kuaishou
from platform_fixtures.common import FixtureError, page_state, redact


class HuyaTests(unittest.TestCase):
    def setUp(self):
        self.room = {
            "eLiveStatus": 2,
            "tProfileInfo": {"lUid": 1, "sNick": "nick", "lProfileRoom": 123},
            "tLiveInfo": {"sIntroduction": "title}</script>"},
        }

    def fetch(self, line=""):
        state = {
            "roomProfile": {"liveLineUrl": base64.b64encode(line.encode()).decode()},
            "roomInfo": self.room,
            "viewer": "private",
        }
        html = "window.HNF_GLOBAL_INIT = " + json.dumps(state) + ";track('private');"
        with patch.object(huya, "http_get", return_value=html):
            page = huya.fetch("123", "")["huya_room_page.html"]
        self.assertNotIn("private", page)
        self.assertEqual(page.count("</script>"), 1)
        return page_state(page, r"window\.HNF_GLOBAL_INIT")

    def test_strips_signed_query_inside_base64(self):
        state = self.fetch("//cdn.example/room.m3u8?token=private")
        self.assertEqual(
            base64.b64decode(state["roomProfile"]["liveLineUrl"]), b"//cdn.example/room.m3u8"
        )

    def test_flv_only_uses_dummy_anticode(self):
        entry = {
            "sFlvUrl": "https://cdn.example/live?token=private",
            "sFlvUrlSuffix": "flv",
            "sStreamName": "stream-1",
            "sFlvAntiCode": "wsSecret=private&wsTime=123&fm=private",
        }
        self.room["tLiveInfo"]["tLiveStreamInfo"] = {"vStreamInfo": {"value": [entry]}}
        live = self.fetch()["roomInfo"]["tLiveInfo"]
        stream = live["tLiveStreamInfo"]["vStreamInfo"]["value"][0]
        self.assertEqual(stream["sFlvUrl"], "https://cdn.example/live")
        self.assertIn("fm=", stream["sFlvAntiCode"])

    def test_only_offline_can_lack_streams_and_room_must_match(self):
        with self.assertRaises(FixtureError):
            self.fetch()
        self.room["eLiveStatus"] = 3
        self.assertEqual(self.fetch()["roomInfo"]["eLiveStatus"], 3)
        self.room["tProfileInfo"]["lProfileRoom"] = 456
        with self.assertRaises(FixtureError):
            self.fetch()


class KuaishouTests(unittest.TestCase):
    def test_public_room_discovery_and_js_undefined(self):
        html = (
            'window.__INITIAL_STATE__={"home":{"homeLiveStream":['
            '{"author":{"id":"undefined"},"label":undefined},{"author":{"id":"../other"}}]}};'
        )
        with patch.object(kuaishou, "http_get", return_value=html) as get:
            self.assertEqual(kuaishou.public_rooms(), ["undefined"])
            get.assert_called_once_with(kuaishou.LIVE, referer=kuaishou.LIVE)

    def test_fallback_and_active_entry_only(self):
        rep = {"url": "https://cdn.example/a.flv?sign=private", "bitrate": 2000, "qualityType": 1}
        entry = {
            "author": {"id": "room", "name": "主播", "cityName": "private"},
            "isLiving": True,
            "liveStream": {"playUrls": {"h264": {"adaptationSet": {"representation": [rep]}}}},
        }
        room = {"activeIndex": 1, "token": "private", "playList": [{"other": "private"}, entry]}
        html = "window['__INITIAL_STATE__']=" + json.dumps({"liveroom": room}) + ";</script>"
        with patch.object(
            kuaishou, "http_get", side_effect=["window.__INITIAL_STATE__={}", html]
        ) as get:
            files = redact(kuaishou.fetch("room", ""))
        self.assertEqual(get.call_count, 2)
        self.assertNotIn("private", str(files))
        data = files["kuaishou_room_info.json"]["data"]
        self.assertNotIn("qualityType", str(data))
        self.assertEqual(data["author"], {"id": "room", "name": "主播"})
        self.assertEqual(files["kuaishou_initial_state.json"]["liveroom"]["playList"], [data])
        self.assertNotIn("playUrls", str(files["kuaishou_room_offline.json"]))

    def test_rejects_error_state_and_missing_author_or_stream(self):
        for entry in (
            {"errorType": {"type": 22}, "isLiving": False},
            {"author": {}, "isLiving": False},
            {"author": {"id": "1", "name": "nick"}, "isLiving": False},
            {"author": {"id": "1", "name": "nick"}, "isLiving": True},
        ):
            with self.subTest(entry=entry), self.assertRaises(FixtureError):
                kuaishou._room_data({"liveroom": {"playList": [entry]}})
