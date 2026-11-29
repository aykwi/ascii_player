#!/usr/bin/env python3
"""Подготовить закреплённый программный Vulkan для проверок Windows без видеокарты."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def download(settings, cache):
    archive = cache / settings["url"].rsplit("/", 1)[1]
    if archive.is_file():
        with archive.open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() == settings["sha256"]:
                return archive
    temporary = archive.with_suffix(archive.suffix + ".part")
    request = urllib.request.Request(settings["url"], headers={"User-Agent": "ascii-player-ci"})
    try:
        with urllib.request.urlopen(request, timeout=120) as source, temporary.open("wb") as target:
            shutil.copyfileobj(source, target)
        with temporary.open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() != settings["sha256"]:
                raise RuntimeError(f"Не совпала контрольная сумма {archive.name}")
        temporary.replace(archive)
    finally:
        temporary.unlink(missing_ok=True)
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / ".deps/software-vulkan")
    parser.add_argument("--cache", type=Path, default=ROOT / ".cache/software-vulkan")
    args = parser.parse_args()
    settings = json.loads((ROOT / "ci/software-vulkan.json").read_text())
    directory, cache = args.output.resolve(), args.cache.resolve()
    directory.mkdir(parents=True, exist_ok=True)
    cache.mkdir(parents=True, exist_ok=True)
    mesa = download(settings["mesa"], cache)
    loader = download(settings["loader"], cache)
    seven_zip = shutil.which("7z") or str(Path(os.environ.get("ProgramFiles", "C:/Program Files")) / "7-Zip/7z.exe")
    subprocess.run([seven_zip, "x", "-y", f"-o{directory}", str(mesa),
                    "x64/vulkan_lvp.dll", "x64/lvp_icd.x86_64.json"], check=True)
    driver = directory / "x64/vulkan_lvp.dll"
    icd = directory / "x64/lvp_icd.x86_64.json"
    if not driver.is_file():
        raise RuntimeError("Не найден драйвер lavapipe в скачанном архиве")
    document = json.loads(icd.read_text(encoding="utf-8"))
    document["ICD"]["library_path"] = str(driver)
    icd.write_text(json.dumps(document, indent=2), encoding="utf-8")
    runtime = directory / "vulkan-1.dll"
    with zipfile.ZipFile(loader) as archive:
        with archive.open(settings["loader"]["member"]) as source, runtime.open("wb") as target:
            shutil.copyfileobj(source, target)
        with archive.open(settings["loader"]["probe_member"]) as source, (directory / "vulkaninfo.exe").open("wb") as target:
            shutil.copyfileobj(source, target)
    environment = {"VK_DRIVER_FILES": str(icd), "VK_ICD_FILENAMES": str(icd),
                   "ASCII_PLAYER_TEST_VULKAN_LOADER": str(runtime),
                   "ASCII_PLAYER_TEST_VULKANINFO": str(directory / "vulkaninfo.exe")}
    if os.environ.get("GITHUB_ENV"):
        with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as output:
            for key, value in environment.items():
                output.write(f"{key}={value}\n")
    else:
        print(json.dumps(environment, indent=2, ensure_ascii=False))
    print("Программный Vulkan для Windows готов. Системные драйверы не изменялись.")


if __name__ == "__main__":
    main()
