#!/usr/bin/env python3
"""Refresh the recorder's real API samples, one complete platform at a time."""

import argparse
import json
import os
import re
import shutil
import sys
from pathlib import Path

from platform_fixtures import bilibili, douyin, huya, kuaishou
from platform_fixtures.common import FixtureError, RateLimited, redact

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "src-tauri/crates/recorder/tests/fixtures"
PLATFORMS = {"bilibili": bilibili, "douyin": douyin, "huya": huya, "kuaishou": kuaishou}


def render(fixtures: dict[str, object], cookie: str) -> dict[str, str]:
    # Reject echoed credentials even in otherwise public fields or text files.
    secrets = set()
    for pair in cookie.split(";"):
        if pair.strip():
            secrets.add(pair.strip())
            value = pair.partition("=")[2].strip()
            if len(value) >= 8:
                secrets.add(value)

    files = {}
    for name, data in fixtures.items():
        if name.endswith(".json"):
            data = json.dumps(redact(data), ensure_ascii=False, indent=2, allow_nan=False) + "\n"
        if not isinstance(data, str) or not data.strip():
            raise FixtureError("empty fixture")
        if any(secret in data for secret in secrets):
            raise FixtureError("refusing to save possible Cookie echo")
        files[name] = data
    return files


def publish(directory: Path, files: dict[str, str]) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    # Stage on the same filesystem, so each replacement is atomic. Backups
    # also let us undo earlier replacements if a later file is locked.
    stage = directory / ".fixture-refresh"
    try:
        stage.mkdir(mode=0o700)
    except FileExistsError:
        raise FixtureError("another writer or interrupted update; check .fixture-refresh") from None
    keep_backup = False
    try:
        for name, text in files.items():
            (stage / name).write_text(text, encoding="utf-8", newline="\n")
            if (directory / name).exists():
                shutil.copy2(directory / name, stage / (name + ".bak"))
        replaced = []
        try:
            for name in files:
                (stage / name).replace(directory / name)
                replaced.append(name)
        except (OSError, KeyboardInterrupt):
            for name in replaced:
                backup = stage / (name + ".bak")
                try:
                    if backup.exists():
                        backup.replace(directory / name)
                    else:
                        (directory / name).unlink()
                except OSError:
                    keep_backup = True
            if keep_backup:
                raise FixtureError("restore failed; recover backups in .fixture-refresh") from None
            raise
    finally:
        if not keep_backup:
            shutil.rmtree(stage)


def collect(platform: str) -> dict[str, str]:
    collector = PLATFORMS[platform]
    prefix = f"TEST_{platform.upper()}"
    cookie = os.environ.get(prefix + "_COOKIE", "").strip()
    raw = os.environ.get(prefix + "_ROOM_IDS")
    rooms = collector.public_rooms() if raw is None else [item.strip() for item in raw.split(",")]
    if not rooms:
        raise FixtureError(f"no public room candidates; set {prefix}_ROOM_IDS")
    rooms = list(dict.fromkeys(rooms))
    pattern = r"[a-zA-Z0-9_-]+" if platform == "kuaishou" else r"[0-9]+"
    if not all(re.fullmatch(pattern, room) for room in rooms):
        raise FixtureError(f"invalid {prefix}_ROOM_IDS (expected comma-separated IDs)")

    for index, room in enumerate(rooms, 1):
        try:
            return render(collector.fetch(room, cookie), cookie)
        except RateLimited:
            raise
        except FixtureError as exc:
            reason = str(exc)
        except (ValueError, KeyError, IndexError, AttributeError, TypeError):
            # JSON errors and missing fields can include private response data.
            reason = "unexpected response format"
        print(f"{platform} candidate {index}/{len(rooms)}: {reason}", file=sys.stderr)
    raise FixtureError(f"no usable sample; see candidate errors or set {prefix}_ROOM_IDS")


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--platform",
        choices=PLATFORMS,
        nargs="+",
        default=list(PLATFORMS),
        help="refresh only these platforms (default: all)",
    )
    parser.add_argument("--dry-run", action="store_true", help="fetch and validate without writing")
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=FIXTURES,
        help="destination (default: recorder/tests/fixtures)",
    )
    args = parser.parse_args(argv)
    selected = list(dict.fromkeys(args.platform))
    failures = []
    for platform in selected:
        try:
            files = collect(platform)
            if not args.dry_run:
                publish(args.output_dir, files)
            action = "validated" if args.dry_run else "updated"
            print(f"{platform}: {action} {', '.join(files)}")
            continue
        except FixtureError as exc:
            reason = str(exc)
        except OSError:
            reason = "could not write fixtures; check output directory"
        except Exception as exc:
            # Never log an arbitrary exception message: it can contain headers.
            reason = f"unexpected {type(exc).__name__}"
        print(f"{platform}: FAILED: {reason}", file=sys.stderr)
        failures.append(platform)
    action = "validated" if args.dry_run else "updated"
    print(f"{len(selected) - len(failures)}/{len(selected)} platforms {action}", flush=True)
    if failures:
        print(f"Retry failed platforms with: --platform {' '.join(failures)}", file=sys.stderr)
    return int(bool(failures))


if __name__ == "__main__":
    raise SystemExit(main())
