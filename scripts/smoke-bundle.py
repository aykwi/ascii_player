#!/usr/bin/env python3
"""Проверить распакованный релиз отдельно от среды сборки."""
import argparse
from contextlib import contextmanager, ExitStack
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]


@contextmanager
def windows_ci_driver(environment):
    import ctypes
    # Повышенный Windows runner игнорирует VK_DRIVER_FILES. Регистрируем только
    # свой ICD на одноразовой машине CI и восстанавливаем значение после проверки.
    if environment.get("GITHUB_ACTIONS") != "true" or not ctypes.windll.shell32.IsUserAnAdmin():
        yield
        return
    import winreg
    name = environment["VK_DRIVER_FILES"]
    access = winreg.KEY_SET_VALUE | winreg.KEY_QUERY_VALUE | winreg.KEY_WOW64_64KEY
    with winreg.CreateKeyEx(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Khronos\Vulkan\Drivers", 0, access) as key:
        try:
            previous = winreg.QueryValueEx(key, name)
        except FileNotFoundError:
            previous = None
        winreg.SetValueEx(key, name, 0, winreg.REG_DWORD, 0)
        print("Lavapipe временно зарегистрирован для повышенного Windows runner.", flush=True)
        try:
            yield
        finally:
            if previous is None:
                winreg.DeleteValue(key, name)
            else:
                winreg.SetValueEx(key, name, 0, previous[1], previous[0])


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--hardware", action="store_true", help="Проверить на настоящей видеокарте вместо программного адаптера")
    parser.add_argument("--skip-gpu", action="store_true", help="Только проверить состав и запуск, без рендера")
    args = parser.parse_args()
    windows = os.name == "nt"
    archives = list(args.artifacts.glob("*.zip" if windows else "*.tar.gz"))
    if len(archives) != 1:
        raise RuntimeError(f"Ожидался один архив, найдено {len(archives)}")
    archive = archives[0].resolve()
    expected = archive.with_suffix(archive.suffix + ".sha256").read_text().split()[0]
    if sha256(archive) != expected:
        raise RuntimeError("Контрольная сумма архива не совпала")
    if platform.machine().lower() not in ("x86_64", "amd64"):
        raise RuntimeError("Эта сборка предназначена для x86-64")
    ROOT.joinpath(".smoke").mkdir(exist_ok=True)
    with ExitStack() as cleanup, tempfile.TemporaryDirectory(prefix="проверка архива ", dir=ROOT / ".smoke") as temporary:
        unpacked = Path(temporary)
        if windows:
            import ctypes
            ctypes.windll.kernel32.SetErrorMode(0x0001 | 0x0002 | 0x8000)
            with zipfile.ZipFile(archive) as bundle:
                for entry in bundle.namelist():
                    if not (unpacked / entry).resolve().is_relative_to(unpacked.resolve()):
                        raise RuntimeError("Недопустимый путь в архиве")
                bundle.extractall(unpacked)
        else:
            with tarfile.open(archive) as bundle:
                bundle.extractall(unpacked, filter="data")
        directories = list(unpacked.iterdir())
        if len(directories) != 1:
            raise RuntimeError("В архиве должна быть одна корневая папка")
        directory = directories[0]
        manifest = json.loads((directory / "MANIFEST.json").read_text(encoding="utf-8"))
        if manifest["platform"] != ("windows-x86_64" if windows else "linux-x86_64"):
            raise RuntimeError("Архив предназначен для другой системы")
        for filename, expected_hash in manifest["files"].items():
            path = directory / filename
            if not path.is_file() or sha256(path) != expected_hash:
                raise RuntimeError(f"Не совпал состав архива: {filename}")
        executable = directory / ("ascii_player.exe" if windows else "ascii_player")
        tools = directory if windows else directory / "bin"
        isolated = dict(os.environ, PATH=str(Path(os.environ["SystemRoot"]) / "System32") if windows else "")
        for name in ("FFMPEG_DIR", "ASCII_PLAYER_FFMPEG_DIR", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"):
            isolated.pop(name, None)
        check = subprocess.run([str(executable), "--check"], capture_output=True, timeout=45,
                               text=True, encoding="utf-8", env=isolated)
        if check.returncode:
            raise RuntimeError(f"Архив не запускается в очищенном окружении:\n{check.stdout}\n{check.stderr}")
        print("ПРОЙДЕНО: состав архива, контрольные суммы и запуск без системного FFmpeg", flush=True)
        if args.skip_gpu:
            return
        environment = dict(os.environ)
        for name in ("FFMPEG_DIR", "ASCII_PLAYER_FFMPEG_DIR", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"):
            environment.pop(name, None)
        environment["WGPU_BACKEND"] = "dx12" if windows and args.hardware else "vulkan"
        if windows and not args.hardware:
            loader = Path(environment.get("ASCII_PLAYER_TEST_VULKAN_LOADER", ""))
            if not loader.is_file() or not environment.get("VK_DRIVER_FILES"):
                raise RuntimeError("Сначала выполни scripts/prepare-software-vulkan.py")
            # Loader требуется только виртуальной машине CI. Архив релиза не меняем.
            shutil.copy2(loader, executable.parent / "vulkan-1.dll")
            environment["VK_LOADER_DEBUG"] = "error,warn"
            cleanup.enter_context(windows_ci_driver(environment))
            probe = subprocess.run([environment["ASCII_PLAYER_TEST_VULKANINFO"], "--summary"],
                                   env=environment, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=45)
            print(probe.stdout, flush=True)
            if probe.returncode:
                raise RuntimeError(f"Программный Vulkan не видит адаптер:\n{probe.stderr}")
        elif not windows and not args.hardware:
            if not environment.get("VK_ICD_FILENAMES"):
                candidates = list(Path("/usr/share/vulkan/icd.d").glob("*lvp*.json"))
                if not candidates:
                    raise RuntimeError("Не найден программный Vulkan-драйвер Mesa lavapipe")
                environment["VK_ICD_FILENAMES"] = str(candidates[0])
        extra = [] if args.hardware else ["--software-renderer"]
        subprocess.run([sys.executable, str(ROOT / "tools/check-export.py"), "--binary", str(executable),
                        "--tools-dir", str(tools), *extra], env=environment, check=True, timeout=600)
        if not windows:
            subprocess.run([sys.executable, str(ROOT / "tools/check-tui.py"), "--binary", str(executable),
                            "--tools-dir", str(tools), *extra], env=environment, check=True, timeout=240)
        print("ПРОЙДЕНО: полный экспорт и проверки распакованного приложения", flush=True)


if __name__ == "__main__":
    main()
