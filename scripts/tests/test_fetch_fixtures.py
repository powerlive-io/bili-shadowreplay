import io
import json
import os
import tempfile
import unittest
import urllib.request
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import call, patch

import fetch_test_fixtures as cli
from platform_fixtures import common, douyin
from platform_fixtures.common import FixtureError


class RefreshTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.output = Path(temp.name) / "fixtures"
        self.log = io.StringIO()

    def run_cli(self, *args, **env):
        with (
            patch.dict(os.environ, env, clear=True),
            redirect_stdout(self.log),
            redirect_stderr(self.log),
        ):
            return cli.main(["--output-dir", str(self.output), *args])

    def test_empty_discovery_does_not_block_another_platform(self):
        with (
            patch.object(cli.bilibili, "public_rooms", return_value=[]),
            patch.object(cli.bilibili, "fetch") as bili,
            patch.object(cli.huya, "fetch") as huya,
        ):
            huya.return_value = {"huya_room_page.html": "<html>public</html>"}
            self.assertEqual(self.run_cli("--platform", "bilibili", "huya"), 1)
            bili.assert_not_called()
            huya.assert_called_once_with("599934", "")
        self.assertIn("TEST_BILIBILI_ROOM_IDS", self.log.getvalue())
        self.assertIn("1/2 platforms updated", self.log.getvalue())
        self.assertIn("--platform bilibili", self.log.getvalue())
        self.assertEqual((self.output / "huya_room_page.html").read_text(), "<html>public</html>")

    def test_dynamic_candidates_can_refresh_anonymously(self):
        for name in ("bilibili", "douyin"):
            module = cli.PLATFORMS[name]
            with (
                self.subTest(platform=name),
                patch.object(module, "public_rooms", return_value=["1", "2"]),
                patch.object(module, "fetch") as fetch,
            ):
                fetch.side_effect = [FixtureError("offline"), {"sample.json": {"id": 2}}]
                self.assertEqual(self.run_cli("--platform", name, "--dry-run"), 0)
                self.assertEqual(fetch.call_args_list, [call("1", ""), call("2", "")])

    def test_fallback_and_dry_run(self):
        with (
            patch.object(cli.douyin, "public_rooms") as discover,
            patch.object(cli.douyin, "fetch") as fetch,
        ):
            fetch.side_effect = [FixtureError("offline"), {"sample.json": {"id": 2}}]
            result = self.run_cli(
                "--platform",
                "douyin",
                "--dry-run",
                TEST_DOUYIN_ROOM_IDS="1, 1, 2",
                TEST_DOUYIN_COOKIE="sessionid=fake",
            )
            self.assertEqual(result, 0)
            discover.assert_not_called()
            self.assertEqual(
                fetch.call_args_list, [call("1", "sessionid=fake"), call("2", "sessionid=fake")]
            )
        self.assertFalse(self.output.exists())

    def test_rejected_sample_and_exception_keep_previous_output_and_log_no_secrets(self):
        self.output.mkdir()
        path = self.output / "sample.json"
        path.write_text("previous")
        with patch.object(cli.huya, "fetch") as fetch:
            fetch.side_effect = [
                {"sample.json": {"title": "echo-private-value"}},
                ValueError("invalid header: private-value"),
            ]
            result = self.run_cli("--platform", "huya", TEST_HUYA_COOKIE="id=private-value")
        self.assertEqual(result, 1)
        self.assertEqual(path.read_text(), "previous")
        self.assertNotIn("private-value", self.log.getvalue())

    def test_replacement_failure_rolls_back_existing_and_new_files(self):
        self.output.mkdir()
        (self.output / "one").write_text("previous")
        replace = Path.replace

        def locked(path, target):
            if path.name == "three":
                raise PermissionError("locked")
            return replace(path, target)

        with patch.object(Path, "replace", locked), self.assertRaises(PermissionError):
            cli.publish(self.output, {"one": "1", "two": "2", "three": "3"})
        self.assertEqual(list(self.output.iterdir()), [self.output / "one"])
        self.assertEqual((self.output / "one").read_text(), "previous")

    def test_failed_rollback_keeps_backup_and_blocks_overlapping_writes(self):
        self.output.mkdir()
        (self.output / "one").write_text("previous")
        replace = Path.replace

        def locked(path, target):
            if path.name != "one":
                raise PermissionError("locked")
            return replace(path, target)

        with patch.object(Path, "replace", locked), self.assertRaises(FixtureError):
            cli.publish(self.output, {"one": "1", "two": "2"})
        with self.assertRaises(FixtureError):
            cli.publish(self.output, {"one": "next"})
        self.assertEqual((self.output / ".fixture-refresh/one.bak").read_text(), "previous")

    def test_rate_limit_stops_fallback(self):
        with patch.object(cli.huya, "fetch", side_effect=common.RateLimited("HTTP 429")) as fetch:
            self.assertEqual(self.run_cli("--platform", "huya"), 1)
            fetch.assert_called_once()

    def test_cookie_not_forwarded_on_redirect(self):
        with patch.object(urllib.request, "urlopen") as open_url:
            open_url.return_value.__enter__.return_value.read.return_value = b"ok"
            common.http_get("https://example.org/", "session=fake")
        request = open_url.call_args.args[0]
        self.assertEqual(request.get_header("Cookie"), "session=fake")
        redirected = urllib.request.HTTPRedirectHandler().redirect_request(
            request, None, 302, "Found", {}, "https://cdn.example.org/"
        )
        self.assertFalse(redirected.has_header("Cookie"))

    def test_redacts_queries_and_credentials_but_preserves_profile_bio(self):
        data = {
            "url_info": [{"host": "https://example.org", "extra": "expires=1&sign=private"}],
            "nested": {"accessToken": "private", "sFlvAntiCode": "wsSecret=private"},
            "user": {"mid": 5, "sign": "bio", "face": "//example.org/img?new_key=private"},
        }
        result = cli.render({"file.json": data}, "")["file.json"]
        self.assertNotIn("private", result)
        self.assertEqual(json.loads(result)["user"]["sign"], "bio")


class DouyinTests(unittest.TestCase):
    page = r"\"sec_uid\":\"owner-1\",\"roomId\":\"987\""

    def setUp(self):
        self.room = {
            "id": 987,
            "id_str": "987",
            "status": 2,
            "title": "room",
            "owner": {"nickname": "name", "sec_uid": "owner-1", "avatar_thumb": {"url_list": []}},
            "stream_url": {
                "rtmp_push_url": "rtmp://private",
                "live_core_sdk_data": {
                    "pull_data": {
                        "stream_data": json.dumps(
                            {
                                "data": {
                                    "origin": {
                                        "main": {
                                            "hls": "https://cdn/a?sign=private",
                                            "sdk_params": "private",
                                        }
                                    }
                                }
                            }
                        )
                    }
                },
            },
        }

    def test_public_room_discovery_ignores_unrelated_home_config(self):
        page = r"\"webRid\":\"99\",\"web_rid\":\"1\",\"web_rid\":\"1\",\"web_rid\":\"2\""
        with patch.object(douyin, "http_get", return_value=page) as get:
            self.assertEqual(douyin.public_rooms(), ["1", "2"])
            get.assert_called_once_with(
                douyin.REFERER + "categorynew/4_101", referer=douyin.REFERER
            )

    def fetch(self):
        h5 = {
            "status_code": 0,
            "extra": {"now": 1},
            "data": {"room": self.room, "user": {"nickname": "private"}},
        }
        with patch.object(douyin, "http_get", side_effect=[self.page, json.dumps(h5)]) as get:
            result = douyin.fetch("123", "sessionid=fake")
            self.assertIn("room_id=987&sec_user_id=owner-1", get.call_args.args[0])
            return cli.render(result, "sessionid=fake")

    def test_h5_projection_keeps_playable_shape_without_viewer_or_signatures(self):
        files = self.fetch()
        self.assertNotIn("private", str(files))
        room = json.loads(files["douyin_room_info.json"])["data"]["room"]
        sdk = room["stream_url"]["live_core_sdk_data"]["pull_data"]["stream_data"]
        self.assertEqual(json.loads(sdk)["data"]["origin"]["main"]["hls"], "https://cdn/a")
        self.assertEqual(room["status"], 2)
        offline = json.loads(files["douyin_room_offline.json"])["data"]["room"]
        self.assertNotIn("stream_url", offline)
        self.assertEqual(offline["status"], 4)
        self.assertIn("web_rid=123\nroom_id=987\n", files["douyin_meta.txt"])

    def test_reject_offline_mismatched_and_empty_streams(self):
        for field, value in (
            ("status", 4),
            ("id", 123),
            ("stream_url", {}),
            ("cover", {"url_list": [None]}),
        ):
            with self.subTest(field=field), patch.dict(self.room, {field: value}):
                with self.assertRaises(FixtureError):
                    self.fetch()
