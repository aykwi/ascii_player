#!/usr/bin/env python3
"""Загрузить закреплённые исходники/SDK FFmpeg с проверкой SHA-256."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import urllib.request

ROOT = Path(__file__).resolve().parents[1]


def download(url, destination, digest):
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.exists():
        with destination.open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() == digest:
                return
    temporary = destination.with_suffix(destination.suffix + ".part")
    request = urllib.request.Request(url, headers={"User-Agent": "ascii-player-build"})
    try:
        with urllib.request.urlopen(request, timeout=120) as response, temporary.open("wb") as output:
            shutil.copyfileobj(response, output)
        with temporary.open("rb") as source:
            actual = hashlib.file_digest(source, "sha256").hexdigest()
        if actual != digest:
            raise RuntimeError(f"Не совпала контрольная сумма {destination.name}: {actual}")
        temporary.replace(destination)
    finally:
        temporary.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=["linux", "windows"])
    parser.add_argument("--cache", type=Path, default=ROOT / ".cache/ffmpeg")
    parser.add_argument("--destination", type=Path, default=ROOT / ".deps")
    args = parser.parse_args()
    config = json.loads((ROOT / "ci/dependencies.json").read_text())
    settings = config["windows_sdk" if args.platform == "windows" else "linux_source"]
    archive = args.cache.resolve() / settings["url"].rsplit("/", 1)[1]
    download(settings["url"], archive, settings["sha256"])
    destination = args.destination.resolve()
    destination.mkdir(parents=True, exist_ok=True)
    if args.platform == "windows":
        sdk = destination / "ffmpeg"
        unpacked = destination / f"ffmpeg-{config['ffmpeg']}-full_build-shared"
        if not (sdk / "lib/avcodec.lib").is_file() and not (unpacked / "lib/avcodec.lib").is_file():
            seven_zip = shutil.which("7z") or str(Path(os.environ.get("ProgramFiles", "C:/Program Files")) / "7-Zip/7z.exe")
            subprocess.run([seven_zip, "x", "-y", f"-o{destination}", str(archive)], check=True)
        if not sdk.exists():
            unpacked.rename(sdk)
        for path in [sdk / "include/libavcodec/avcodec.h", sdk / "lib/avcodec.lib", sdk / "bin/ffplay.exe"]:
            if not path.is_file():
                raise RuntimeError(f"В SDK отсутствует {path}")
        print(sdk)
    else:
        source = destination / f"ffmpeg-{config['ffmpeg']}"
        if not (source / "configure").is_file():
            with tarfile.open(archive) as package:
                package.extractall(destination, filter="data")
        print(source)


if __name__ == "__main__":
    main()
