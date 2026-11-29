#!/usr/bin/env python3
"""Опубликовать проверенные архивы в Releases; main — предварительная сборка, v* — релиз."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]


def checked_assets(directory, version):
    assets = []
    for suffix in ("windows-x86_64.zip", "linux-x86_64.tar.gz"):
        archive = directory / f"ascii-player-{version}-{suffix}"
        checksum = archive.with_suffix(archive.suffix + ".sha256")
        if not archive.is_file() or not checksum.is_file():
            raise RuntimeError(f"Не найден архив или его контрольная сумма: {archive.name}")
        expected = checksum.read_text(encoding="utf-8").split()
        with archive.open("rb") as source:
            actual = hashlib.file_digest(source, "sha256").hexdigest()
        if expected != [actual, archive.name]:
            raise RuntimeError(f"Не совпала контрольная сумма или имя архива {archive.name}")
        assets.extend([archive.resolve(), checksum.resolve()])
    return assets


def release_identity(ref, run_number, version):
    if ref.startswith("refs/tags/v"):
        tag = ref.removeprefix("refs/tags/")
        if not re.fullmatch(r"v[0-9][0-9A-Za-z.+_-]*", tag):
            raise RuntimeError("Недопустимый тег релиза")
        return tag, f"ascii-плеер {tag}", False
    if ref == "refs/heads/main" and re.fullmatch(r"[1-9][0-9]*", run_number):
        return f"build-{run_number}", f"ascii-плеер {version} · сборка {run_number}", True
    raise RuntimeError("Публикация разрешена только из main или версионного тега v…")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--dry-run", action="store_true", help="Проверить файлы и показать план без публикации")
    args = parser.parse_args()
    if os.environ.get("GITHUB_EVENT_NAME") not in ("push", "workflow_dispatch"):
        raise RuntimeError("Этот тип события не должен публиковать релиз")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    tag, title, prerelease = release_identity(os.environ["GITHUB_REF"], os.environ["GITHUB_RUN_NUMBER"], version)
    repository, commit = os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_SHA"]
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository) or not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise RuntimeError("Недопустимый репозиторий или идентификатор коммита")
    assets = checked_assets(args.artifacts, version)
    if args.dry_run:
        print(json.dumps({"tag": tag, "title": title, "prerelease": prerelease,
                          "commit": commit, "assets": [p.name for p in assets]}, indent=2, ensure_ascii=False))
        return
    existing = subprocess.run(["gh", "release", "view", tag, "--repo", repository,
                               "--json", "isDraft,targetCommitish"], capture_output=True, text=True, encoding="utf-8")
    if existing.returncode == 0:
        # Повторный запуск той же сборки может дозагрузить файлы, но не менять исходники релиза.
        reference = json.loads(subprocess.check_output(
            ["gh", "api", f"repos/{repository}/git/ref/tags/{tag}"], text=True))
        object_ = reference["object"]
        for _ in range(8):
            if object_["type"] == "commit":
                break
            if object_["type"] != "tag":
                raise RuntimeError("Тег релиза не указывает на коммит")
            object_ = json.loads(subprocess.check_output(
                ["gh", "api", f"repos/{repository}/git/tags/{object_['sha']}"], text=True))["object"]
        if object_["type"] != "commit" or object_["sha"] != commit:
            raise RuntimeError("Существующий релиз относится к другому коммиту; его файлы не изменены")
        subprocess.run(["gh", "release", "upload", tag, *map(str, assets), "--clobber", "--repo", repository], check=True)
        if json.loads(existing.stdout)["isDraft"]:
            subprocess.run(["gh", "release", "edit", tag, "--draft=false", "--repo", repository], check=True)
    else:
        notes = (
            "Готовые сборки для Windows x64 и Linux x86-64 (glibc 2.35+).\n\n"
            "Распакуй весь архив. Запуск: `ascii_player.exe` в Windows, `./ascii_player` в Linux.\n"
            "FFmpeg и библиотеки включены; видеодрайвер остаётся системным.\n\n"
            "Перед публикацией пройдены сборка, модульные тесты и полный экспорт со звуком "
            "на Ubuntu 22.04/24.04 и Windows Server 2022/2025.\n\n"
            f"Исходники: `{commit}`. "
            f"[Журнал проверок](https://github.com/{repository}/actions/runs/{os.environ['GITHUB_RUN_ID']}).\n"
        )
        if prerelease:
            notes = "Автоматическая предварительная сборка из `main`.\n\n" + notes
        with tempfile.TemporaryDirectory(prefix="ascii-release-") as temporary:
            body = Path(temporary) / "notes.txt"
            body.write_text(notes, encoding="utf-8")
            command = ["gh", "release", "create", tag, *map(str, assets), "--repo", repository,
                       "--target", commit, "--title", title, "--notes-file", str(body), "--draft"]
            if prerelease:
                command += ["--prerelease", "--latest=false"]
            else:
                command += ["--latest"]
            # Публичным релиз становится только после успешной загрузки всех четырёх файлов.
            subprocess.run(command, check=True)
            subprocess.run(["gh", "release", "edit", tag, "--draft=false", "--repo", repository], check=True)
    print(f"Готовые файлы опубликованы: https://github.com/{repository}/releases/tag/{tag}")


if __name__ == "__main__":
    main()
