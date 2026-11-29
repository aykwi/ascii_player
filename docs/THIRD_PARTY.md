# Сторонние компоненты переносимой сборки

В архиве находятся FFmpeg с кодировщиком libx264 и, в Linux, необходимые
мультимедийные библиотеки. Сборка FFmpeg включает компоненты GPL. Оригинальные
лицензионные тексты из SDK и пакетов системы сохранены в `licenses/`.

- FFmpeg: https://ffmpeg.org/ и https://ffmpeg.org/legal.html
- Код FFmpeg закреплённой версии: https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz
- Windows SDK: https://github.com/GyanD/codexffmpeg/releases/tag/9.0.2
- libx264: https://code.videolan.org/videolan/x264
- SDL: https://www.libsdl.org/
- Встроенный шрифт Noto Sans Mono: лицензия в `licenses/Noto.txt`.

Точные версии Rust, FFmpeg и SHA-256 загрузок записаны в `DEPENDENCIES.json`.
Rust-зависимости зафиксированы в `Cargo.lock`. Скрипты сборки и упаковки находятся
в исходном репозитории в папке `scripts/`.

Этот файл описывает сторонние компоненты и не назначает лицензию исходному коду
самого проекта. Перед публичным распространением сборок нужно выбрать для своего
кода лицензию, совместимую с используемыми компонентами.
