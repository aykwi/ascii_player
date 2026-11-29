#!/usr/bin/env python3
"""Настроить единые версии и пути SDK в GitHub Actions."""
import json
import os
from pathlib import Path
import tomllib

root = Path(__file__).resolve().parents[1]
config = json.loads((root / "ci/dependencies.json").read_text())
toolchain = tomllib.loads((root / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
if toolchain != config["rust"]:
    raise RuntimeError("Версии Rust в rust-toolchain.toml и ci/dependencies.json расходятся")
sdk = root / ".deps/ffmpeg"
environment = {"RUSTUP_TOOLCHAIN": toolchain, "FFMPEG_DIR": str(sdk), "PYTHONUTF8": "1",
               "CARGO_BUILD_JOBS": "2"}
if os.name == "nt":
    llvm = Path(os.environ.get("ProgramFiles", "C:/Program Files")) / "LLVM/bin"
    if not (llvm / "libclang.dll").is_file():
        raise RuntimeError(f"Не найден libclang: {llvm}")
    environment.update(LIBCLANG_PATH=str(llvm), RUSTFLAGS="-C target-feature=+crt-static",
                       CARGO_BUILD_TARGET="x86_64-pc-windows-msvc")
    # bindgen в ffmpeg-sys-next переполняет стандартный стек главного потока.
    # RUSTFLAGS с явным target не передаются сборочным программам, а _LINK_
    # применяется MSVC также при их линковке. Добавляем после прежних опций.
    environment["_LINK_"] = (os.environ.get("_LINK_", "") + " /STACK:16777216").strip()
else:
    environment.update(PKG_CONFIG_PATH=str(sdk / "lib/pkgconfig"), LD_LIBRARY_PATH=str(sdk / "lib"),
                       CARGO_BUILD_TARGET="x86_64-unknown-linux-gnu")
with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as output:
    for name, value in environment.items():
        output.write(f"{name}={value}\n")
with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as output:
    output.write(str(sdk / "bin") + "\n")
    if os.name == "nt":
        output.write(str(llvm) + "\n")
print("Версии Rust и FFmpeg закреплены; пути SDK настроены.")
