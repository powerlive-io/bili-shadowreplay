import json
import unittest
from unittest.mock import patch

import fetch_test_fixtures as cli
from platform_fixtures import bilibili
from platform_fixtures.common import FixtureError, RateLimited

PLAYLIST = """#EXTM3U
#EXT-X-VERSION:7
#EXT-X-TARGETDURATION:1
#EXT-X-MEDIA-SEQUENCE:123
#EXT-X-MAP:URI="init.m4s?sign=private"
#EXT-BILI-AUX:private
#EXTINF:1.00,private
seg-1.m4s?sign=private
#EXTINF:1.00,private
https://cdn-a.example/seg-2.m4s?token=private
"""


class BilibiliTests(unittest.TestCase):
    def setUp(self):
        self.room = {
            "room_id": 123,
            "short_id": 6,
            "uid": 456,
            "live_status": 1,
            "title": "Sample title",
            "user_cover": "https://example.org/cover.jpg?token=private",
            "keyframe": "https://example.org/keyframe.jpg",
            "live_time": "2026-09-18 11:58:38",
            "description": "private",
        }
        self.codec = {
            "codec_name": "avc",
            "base_url": "/live/index.m3u8?",
            "url_info": [
                {"host": "https://cdn-a.example", "extra": "sign=private"},
                {"host": "https://cdn-a.example", "extra": "sign=duplicate"},
                {"host": "not-a-url", "extra": "sign=bad"},
                {"host": "https://cdn-b.example", "extra": "?sign=private"},
            ],
            "session": "private",
        }
        fmt = {"format_name": "fmp4", "codec": [{"codec_name": "hevc"}, self.codec]}
        stream = {"protocol_name": "http_hls", "format": [fmt]}
        self.play = {
            "room_id": 123,
            "uid": 456,
            "live_status": 1,
            "playurl_info": {"playurl": {"stream": [{"protocol_name": "http_stream"}, stream]}},
        }
        self.anchor = {
            "uid": "456",
            "uname": "Sample anchor",
            "face": "https://example.org/face.jpg",
            "official_verify": "private",
        }

    def fetch(self, *playlists):
        responses = [
            json.dumps({"code": 0, "data": data})
            for data in (self.room, self.play, {"info": self.anchor})
        ]
        with patch.object(bilibili, "http_get", side_effect=[*responses, *playlists]) as get:
            self.get = get
            cookie = "SESSDATA=fake"
            return cli.render(bilibili.fetch("6", cookie), cookie)

    def test_short_room_id_and_redaction(self):
        files = self.fetch(PLAYLIST)
        self.assertNotIn("private", str(files))
        room = json.loads(files["bilibili_room_info.json"])["data"]
        play = json.loads(files["bilibili_play_url.json"])["data"]
        user = json.loads(files["bilibili_user_info.json"])["data"]
        self.assertEqual(room["uid"], user["mid"])
        self.assertEqual(user["name"], "Sample anchor")
        self.assertEqual(user["sign"], "")
        self.assertIn("get_anchor_in_room?roomid=123", self.get.call_args_list[2].args[0])
        self.assertEqual(play["room_id"], 123)
        self.assertIn("room_id=123&", self.get.call_args_list[1].args[0])
        codec = play["playurl_info"]["playurl"]["stream"][0]["format"][0]["codec"][0]
        self.assertEqual(
            codec["base_url"] + codec["url_info"][0]["extra"], "/live/index.m3u8?redacted=1"
        )
        playlist = files["test_playlist.m3u8"]
        self.assertIn('#EXT-X-MAP:URI="init.m4s"', playlist)
        self.assertIn("#EXTINF:1.00,\n/seg-2.m4s", playlist)
        self.assertNotIn("?", playlist)
        self.assertNotIn("cdn-a.example", playlist)

    def test_cdn_fallback_uses_original_signature_but_never_cookies(self):
        for failure in ("<html>blocked</html>", FixtureError("HTTP 403")):
            self.fetch(failure, PLAYLIST)
            calls = self.get.call_args_list
            for request in calls[:3]:
                self.assertEqual(request.kwargs["cookie"], "SESSDATA=fake")
            for request, cdn in zip(calls[3:], ("a", "b"), strict=True):
                self.assertFalse(request.kwargs.get("cookie"))
                self.assertEqual(
                    request.args[0], f"https://cdn-{cdn}.example/live/index.m3u8?sign=private"
                )
        with self.assertRaises(RateLimited):
            self.fetch(RateLimited("HTTP 429"))

    def test_invalid_room_stream_or_anchor_prevents_download(self):
        for target, changes in (
            (self.room, {"live_status": 0}),
            (self.room, {"short_id": 9}),
            (self.room, {"keyframe": ""}),
            (self.play, {"room_id": 999}),
            (self.play, {"uid": 999}),
            (self.codec, {"codec_name": "hevc"}),
            (self.codec, {"url_info": []}),
            (self.anchor, {"uid": "999"}),
            (self.anchor, {"uname": ""}),
            (self.anchor, {"face": "relative.jpg"}),
        ):
            with self.subTest(changes=changes), patch.dict(target, changes):
                with self.assertRaises(FixtureError):
                    self.fetch()

    def test_api_error_identifies_endpoint_and_code_only(self):
        with patch.object(bilibili, "http_get", return_value='{"code":-352,"message":"private"}'):
            with self.assertRaisesRegex(FixtureError, "^get_anchor_in_room: code=-352$"):
                bilibili._user_info(123, 456, "secret")

    def test_anonymous_room_discovery(self):
        data = {"recommend_room_list": [{"roomid": n} for n in (0, True, 12, 12, 34, 56, 78)]}
        with patch.object(
            bilibili, "http_get", return_value=json.dumps({"code": 0, "data": data})
        ) as get:
            self.assertEqual(bilibili.public_rooms(), ["12", "34", "56"])
            self.assertFalse(get.call_args.kwargs["cookie"])

    def test_rejects_incomplete_or_invalid_playlists(self):
        for playlist in (
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nmaster.m3u8\n",
            PLAYLIST.replace("SEQUENCE:123", "SEQUENCE:0"),
            PLAYLIST.replace("TARGETDURATION:1", "TARGETDURATION:0"),
            PLAYLIST.replace("1.00,", "0,"),
            PLAYLIST.replace(".m4s", ".jpg"),
            PLAYLIST + "#EXTINF:1.00,\n",
        ):
            with self.subTest(playlist=playlist), self.assertRaises(FixtureError):
                bilibili._clean_playlist(playlist)

    def test_truncates_only_at_complete_segments(self):
        result = bilibili._clean_playlist(PLAYLIST + "#EXTINF:1,\nseg.ts\n" * 10)
        self.assertEqual(result.count("#EXTINF:"), bilibili.MAX_PLAYLIST_SEGMENTS)
        self.assertTrue(result.endswith("seg.ts\n"))
