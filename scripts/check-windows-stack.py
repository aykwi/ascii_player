#!/usr/bin/env python3
"""Проверить размер стека сборочных программ на Windows до запуска bindgen."""
import os
from pathlib import Path
import struct
import subprocess
import tempfile


def main():
    if os.name != "nt":
        raise RuntimeError("Эта проверка предназначена для Windows")
    with tempfile.TemporaryDirectory(prefix="ascii-stack-") as temporary:
        executable = Path(temporary) / "probe.exe"
        # Как и build.rs, собираем для хоста без --target и без target-RUSTFLAGS.
        subprocess.run(["rustc", "--crate-name", "stack_probe", "-", "-o", str(executable)],
                       input="fn main() {}", text=True, check=True)
        data = executable.read_bytes()
        pe_offset = struct.unpack_from("<I", data, 0x3C)[0]
        optional_header = pe_offset + 24
        if data[pe_offset:pe_offset + 4] != b"PE\0\0" or struct.unpack_from("<H", data, optional_header)[0] != 0x20B:
            raise RuntimeError("Проверочная программа должна иметь формат PE32+")
        reserve = struct.unpack_from("<Q", data, optional_header + 72)[0]
        if reserve < 16 * 1024 * 1024:
            raise RuntimeError(f"Стек сборочной программы слишком мал: {reserve} байт. Проверь _LINK_.")
        print(f"Стек сборочных программ: {reserve // (1024 * 1024)} МБ — проверено по заголовку EXE.")


if __name__ == "__main__":
    main()
