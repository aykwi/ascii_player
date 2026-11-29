#!/usr/bin/env python3
"""Собрать переносимый архив с программой, FFmpeg, библиотеками и лицензиями."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
CONFIG = json.loads((ROOT / "ci/dependencies.json").read_text())


def run(*args, env=None):
    return subprocess.check_output([str(a) for a in args], text=True, errors="replace", env=env)


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def copy(source, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, destination)


def x64_binary(path, windows):
    with path.open("rb") as stream:
        header = stream.read(64)
        if windows:
            if header[:2] != b"MZ":
                raise RuntimeError(f"Это не исполняемый файл Windows: {path}")
            stream.seek(struct.unpack_from("<I", header, 0x3C)[0])
            pe = stream.read(6)
            valid = pe[:4] == b"PE\0\0" and struct.unpack_from("<H", pe, 4)[0] == 0x8664
        else:
            valid = header[:5] == b"\x7fELF\x02" and struct.unpack_from("<H", header, 18)[0] == 62
    if not valid:
        raise RuntimeError(f"Нужен исполняемый файл x86-64: {path}")


def dependency_paths(path, env):
    output = run("ldd", path, env=env)
    if "not found" in output:
        raise RuntimeError(f"Не найдены библиотеки {path}:\n{output}")
    result = []
    for line in output.splitlines():
        if "=>" in line:
            name, rest = line.strip().split("=>", 1)
            source = rest.rsplit(" (", 1)[0].strip()
            if source.startswith("/"):
                result.append((Path(name.strip()).name, Path(source)))
    return result


def system_library(name):
    # Не подменяем glibc и графический стек/драйверы системы пользователя.
    return bool(re.match(r"^(lib(c|m|mvec|dl|pthread|rt|resolv|util|anl|gcc_s|stdc\+\+|nss_[^.]+)\.so|ld-linux|"
                         r"lib(GL|EGL|GLX|OpenGL|vulkan|drm|gbm|X11|Xext|Xcursor|Xi|Xfixes|"
                         r"Xrandr|Xrender|Xss|Xxf86vm|Xau|Xdmcp|xcb|wayland|xkbcommon|decor|nvidia))", name))


def library_license(source, directory):
    if shutil.which("dpkg-query"):
        for candidate in (source, source.resolve()):
            found = subprocess.run(["dpkg-query", "-S", str(candidate)], text=True, capture_output=True)
            if found.returncode == 0:
                package = found.stdout.split(": ", 1)[0].split(":", 1)[0]
                copyright_file = Path("/usr/share/doc") / package / "copyright"
                if copyright_file.is_file():
                    copy(copyright_file, directory / f"{package}.txt")
                return
    elif shutil.which("pacman"):
        found = subprocess.run(["pacman", "-Qqo", str(source)], text=True, capture_output=True)
        if found.returncode == 0:
            package = found.stdout.strip()
            licenses = Path("/usr/share/licenses") / package
            if licenses.is_dir():
                shutil.copytree(licenses, directory / package, dirs_exist_ok=True)


def linux_bundle(binary, sdk, destination, baseline):
    bindir, libdir = destination / "bin", destination / "lib"
    libdir.mkdir(parents=True)
    roots = [binary, *[sdk / "bin" / name for name in ("ffmpeg", "ffprobe", "ffplay")]]
    copy(binary, bindir / "ascii_player")
    for source in roots[1:]:
        x64_binary(source, False)
        copy(source, bindir / source.name)
    env = dict(os.environ, LD_LIBRARY_PATH=str(sdk / "lib"))
    pending = roots[:]
    included, external = {}, set()
    while pending:
        source = pending.pop()
        for name, dependency in dependency_paths(source, env):
            if system_library(name):
                external.add(name)
            elif name not in included:
                included[name] = dependency.resolve()
                copy(dependency.resolve(), libdir / name)
                library_license(dependency, destination / "licenses/system")
                pending.append(dependency.resolve())
    if not any(name.startswith("libavcodec.so") for name in included):
        raise RuntimeError("В пакет не попали библиотеки FFmpeg")
    for path in bindir.iterdir():
        subprocess.run(["patchelf", "--set-rpath", "$ORIGIN/../lib", str(path)], check=True)
    for path in libdir.iterdir():
        subprocess.run(["patchelf", "--set-rpath", "$ORIGIN", str(path)], check=True)
    required = (0, 0)
    clean_env = dict(os.environ)
    clean_env.pop("LD_LIBRARY_PATH", None)
    for path in [*bindir.iterdir(), *libdir.iterdir()]:
        versions = re.findall(r"GLIBC_(\d+\.\d+)", run("readelf", "--version-info", path))
        required = max(required, *(tuple(map(int, v.split("."))) for v in versions)) if versions else required
        dependency_paths(path, clean_env)
    maximum = tuple(map(int, baseline.split(".")))
    if required > maximum:
        raise RuntimeError(f"Пакету нужна glibc {'.'.join(map(str, required))}, а предел — {baseline}. "
                           "Собирай релиз в Ubuntu 22.04, а не на свежем дистрибутиве.")
    launcher = destination / "ascii_player"
    launcher.write_text('#!/bin/sh\nset -eu\ncase "$0" in\n  */*) app_dir=${0%/*} ;;\n  *) app_dir=. ;;\nesac\n'
                        'app_dir=$(CDPATH= cd -- "$app_dir" && pwd)\nexec "$app_dir/bin/ascii_player" "$@"\n')
    launcher.chmod(0o755)
    return {"glibc_min": baseline, "glibc_symbols_required": ".".join(map(str, required)),
            "system_libraries": sorted(external)}


def pe_imports(path):
    reader = shutil.which("llvm-readobj")
    if not reader and os.name == "nt":
        candidate = Path(os.environ.get("ProgramFiles", "C:/Program Files")) / "LLVM/bin/llvm-readobj.exe"
        if candidate.is_file():
            reader = str(candidate)
    if reader:
        return re.findall(r"Name:\s*([^\r\n]+\.dll)", run(reader, "--coff-imports", path), re.I)
    return re.findall(r"DLL Name:\s*([^\r\n]+)", run("objdump", "-p", path), re.I)


def windows_bundle(binary, sdk, destination):
    x64_binary(binary, True)
    copy(binary, destination / "ascii_player.exe")
    for source in (sdk / "bin").iterdir():
        if source.suffix.lower() in (".exe", ".dll"):
            copy(source, destination / source.name)
    names = {p.name.lower() for p in destination.iterdir()}
    system = set()
    for path in destination.iterdir():
        if path.suffix.lower() not in (".exe", ".dll"):
            continue
        for imported in pe_imports(path):
            name = imported.strip().lower()
            if name in names:
                continue
            if re.match(r"^(vcruntime|msvcp|concrt|vcomp).*\.dll$", name):
                raise RuntimeError(f"Не упакована библиотека среды MSVC: {name}. Собирай с +crt-static.")
            if os.name == "nt" and not name.startswith(("api-ms-", "ext-ms-")):
                if not (Path(os.environ["SystemRoot"]) / "System32" / name).is_file():
                    raise RuntimeError(f"Не найдена DLL {name}, необходимая {path.name}")
            system.add(name)
    return {"windows_min": "10", "system_libraries": sorted(system)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=["linux-x86_64", "windows-x86_64"])
    parser.add_argument("--sdk", type=Path, required=True)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    parser.add_argument("--glibc-baseline", default="2.35")
    args = parser.parse_args()
    windows = args.platform.startswith("windows")
    target = ROOT / "target"
    if os.environ.get("CARGO_BUILD_TARGET"):
        target /= os.environ["CARGO_BUILD_TARGET"]
    binary = (args.binary or target / "release" / ("ascii_player.exe" if windows else "ascii_player")).resolve()
    sdk = args.sdk.resolve()
    sdk_environment = dict(os.environ)
    if not windows:
        sdk_environment["LD_LIBRARY_PATH"] = str(sdk / "lib")
    sdk_version = run(sdk / "bin" / ("ffmpeg.exe" if windows else "ffmpeg"), "-version", env=sdk_environment).splitlines()[0]
    if not re.search(r"version n?" + re.escape(CONFIG["ffmpeg"]) + r"(?:[-\s]|$)", sdk_version):
        raise RuntimeError(f"SDK не совпадает с закреплённой версией FFmpeg {CONFIG['ffmpeg']}: {sdk_version}")
    for path in [binary, *[sdk / "bin" / (name + (".exe" if windows else "")) for name in ("ffmpeg", "ffprobe", "ffplay")]]:
        if not path.is_file():
            raise RuntimeError(f"Не найден обязательный файл: {path}")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    name = f"ascii-player-{version}-{args.platform}"
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".package-", dir=output) as temporary:
        directory = Path(temporary) / name
        directory.mkdir()
        metadata = windows_bundle(binary, sdk, directory) if windows else linux_bundle(binary, sdk, directory, args.glibc_baseline)
        license_dir = directory / "licenses"
        license_dir.mkdir(exist_ok=True)
        if (sdk / "licenses").is_dir():
            shutil.copytree(sdk / "licenses", license_dir / "FFmpeg", dirs_exist_ok=True)
        for filename in ("LICENSE", "README.txt"):
            if (sdk / filename).is_file():
                copy(sdk / filename, license_dir / f"FFmpeg-{filename}")
        copy(ROOT / "assets/fonts/LICENSE-Noto.txt", license_dir / "Noto.txt")
        copy(ROOT / "ci/dependencies.json", directory / "DEPENDENCIES.json")
        copy(ROOT / "Cargo.lock", directory / "Cargo.lock")
        copy(ROOT / "README.md", directory / "README.md")
        portable = (ROOT / "docs/PORTABLE.txt").read_text(encoding="utf-8")
        if not windows:
            portable = portable.replace("glibc 2.35", f"glibc {metadata['glibc_min']}")
        (directory / "ЗАПУСК.txt").write_text(portable, encoding="utf-8")
        copy(ROOT / "docs/THIRD_PARTY.md", directory / "THIRD_PARTY.md")
        manifest = {"schema": 1, "version": version, "platform": args.platform,
                    "rust": CONFIG["rust"], "ffmpeg": CONFIG["ffmpeg"], **metadata,
                    "files": {str(p.relative_to(directory)).replace(os.sep, "/"): sha256(p)
                              for p in sorted(directory.rglob("*")) if p.is_file()}}
        (directory / "MANIFEST.json").write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        if windows:
            archive = output / f"{name}.zip"
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as bundle:
                for path in sorted(directory.rglob("*")):
                    if path.is_file():
                        bundle.write(path, path.relative_to(directory.parent))
        else:
            archive = output / f"{name}.tar.gz"
            with tarfile.open(archive, "w:gz") as bundle:
                bundle.add(directory, arcname=name)
        archive.with_suffix(archive.suffix + ".sha256").write_text(f"{sha256(archive)}  {archive.name}\n")
        print(f"Готовый архив: {archive}")


if __name__ == "__main__":
    main()
