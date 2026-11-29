#!/usr/bin/env bash
set -euo pipefail

# Аргументы: папка SDK, папка исходников, дополнительные параметры configure.
sdk_dir=$(realpath -m "$1")
source_dir=$(realpath "$2")
shift 2
if [[ -f "$sdk_dir/.ascii-sdk-ready" ]]; then
    printf 'SDK FFmpeg уже подготовлен: %s\n' "$sdk_dir"
    exit 0
fi
mkdir -p "$sdk_dir" "$source_dir/build-ascii"
cd "$source_dir/build-ascii"
../configure \
    --prefix="$sdk_dir" \
    --disable-static --enable-shared \
    --disable-debug --disable-doc --disable-autodetect \
    --enable-gpl --enable-libx264 --enable-sdl2 \
    --enable-ffmpeg --enable-ffprobe --enable-ffplay \
    "$@"
make -j "${ASCII_BUILD_JOBS:-2}"
make install
mkdir -p "$sdk_dir/licenses"
cp "$source_dir"/COPYING* "$sdk_dir/licenses/"
cp "$source_dir/RELEASE" "$sdk_dir/licenses/FFmpeg-RELEASE.txt"
# Относительный prefix позволяет переносить SDK в кэше GitHub Actions.
for pc_file in "$sdk_dir"/lib/pkgconfig/*.pc; do
    sed -i 's|^prefix=.*|prefix=${pcfiledir}/../..|' "$pc_file"
done
LD_LIBRARY_PATH="$sdk_dir/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" "$sdk_dir/bin/ffmpeg" -hide_banner -encoders > "$sdk_dir/encoders.txt" 2>&1
grep -q libx264 "$sdk_dir/encoders.txt"
test -x "$sdk_dir/bin/ffplay"
printf 'FFmpeg SDK готов\n' > "$sdk_dir/.ascii-sdk-ready"
