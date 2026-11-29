#!/usr/bin/env python3
"""Exercise the actual Ratatui process in a PTY, including rendering and cancellation."""
import argparse
import fcntl
import json
import os
import pathlib
import pty
import select
import shutil
import signal
import struct
import subprocess
import tempfile
import termios
import time


class Session:
    def __init__(self, binary, args, env):
        self.master, self.slave = pty.openpty()
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", 34, 120, 0, 0))
        self.original = termios.tcgetattr(self.slave)
        self.output = bytearray()
        self.status = None
        self.pid = os.fork()
        if self.pid == 0:
            os.close(self.master)
            os.setsid()
            fcntl.ioctl(self.slave, termios.TIOCSCTTY, 0)
            for fd in (0, 1, 2):
                os.dup2(self.slave, fd)
            if self.slave > 2:
                os.close(self.slave)
            os.execve(str(binary), [str(binary), *[str(a) for a in args]], env)

    def pump(self):
        if select.select([self.master], [], [], 0.03)[0]:
            try:
                self.output.extend(os.read(self.master, 65536))
            except OSError:
                pass

    def until(self, predicate, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.pump()
            if predicate():
                return
        raise AssertionError("PTY check timed out:\n" + self.output[-12000:].decode(errors="replace"))

    def send(self, value):
        os.write(self.master, value.encode() if isinstance(value, str) else value)

    def settle(self, seconds=0.25):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            self.pump()

    def exit(self):
        self.send("q")
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            self.pump()
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                self.status = status
                break
        assert self.status is not None, "TUI did not exit"
        assert os.waitstatus_to_exitcode(self.status) == 0, self.output[-5000:].decode(errors="replace")
        restored = termios.tcgetattr(self.slave)
        flags = termios.ECHO | termios.ICANON
        assert restored[3] & flags == self.original[3] & flags, "Terminal was left in raw mode"
        assert b"\x1b[?1049l" in self.output, "Alternate screen was not restored"

    def close(self):
        if self.status is None:
            try:
                os.killpg(self.pid, signal.SIGKILL)
                os.waitpid(self.pid, 0)
            except ProcessLookupError:
                pass
        os.close(self.master)
        os.close(self.slave)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=pathlib.Path,
                        default=pathlib.Path(__file__).resolve().parents[1] / "target/release/ascii_player")
    parser.add_argument("--tools-dir", type=pathlib.Path)
    parser.add_argument("--software-renderer", action="store_true")
    args = parser.parse_args()
    if args.tools_dir:
        os.environ["PATH"] = str(args.tools_dir.resolve()) + os.pathsep + os.environ.get("PATH", "")
    render_args = ["--software-renderer"] if args.software_renderer else []
    with tempfile.TemporaryDirectory(prefix="ascii-tui-check-") as directory:
        root = pathlib.Path(directory)
        source = root / "источник с пробелами.mp4"
        output = root / "готовое видео.mp4"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "testsrc2=size=320x180:rate=30:duration=1", "-f", "lavfi", "-i",
                        "sine=frequency=440:sample_rate=48000:duration=1", "-c:v", "libx264",
                        "-c:a", "aac", "-shortest", str(source)], check=True)
        # Check the player launch without opening a window or playing a test tone.
        stub = root / "bin"
        stub.mkdir()
        for tool in ("ffmpeg", "ffprobe"):
            resolved = shutil.which(tool)
            assert resolved, f"Не найдена программа {tool}"
            (stub / tool).symlink_to(pathlib.Path(resolved).resolve())
        player = stub / "ffplay"
        player.write_text("#!/usr/bin/env python3\nimport os,json,sys,time\n"
                          "with open(os.environ['ASCII_TUI_PLAYER_MARKER'],'w') as f: json.dump(sys.argv,f)\n"
                          "time.sleep(0.2)\n")
        player.chmod(0o755)
        marker = root / "player.json"
        env = dict(os.environ, TERM="xterm-256color",
                   PATH=str(stub) + os.pathsep + os.environ.get("PATH", ""),
                   ASCII_TUI_PLAYER_MARKER=str(marker), ASCII_PLAYER_FFMPEG_DIR=str(stub))
        session = Session(args.binary, ["--tui", source, "--no-play", *render_args], env)
        try:
            session.until(lambda: "Выбор видео".encode() in session.output)
            session.send("\t\r\x15")
            session.send("\x1b[200~" + str(output) + "\x1b[201~\r")
            session.until(lambda: "Настройка сохранена".encode() in session.output)
            session.send("\x1b[B\r\x158\r")
            session.settle()
            # Resize while the interface is active.
            fcntl.ioctl(session.slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 75, 0, 0))
            os.kill(session.pid, signal.SIGWINCH)
            session.settle()
            session.send("r")
            session.until(output.exists)
            session.until(lambda: "Готово".encode() in session.output)
            session.send("p")
            session.until(marker.exists)
            assert json.loads(marker.read_text())[-1] == str(output)
            session.exit()
        finally:
            session.close()
        data = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-show_streams", "-of", "json", str(output)]))
        video = next(s for s in data["streams"] if s["codec_type"] == "video")
        assert video["nb_frames"] == "30" and video["avg_frame_rate"] == "30/1"
        assert any(s["codec_type"] == "audio" for s in data["streams"])
        print("PASS TUI: Unicode paths, paste/edit, resize, render/progress, playback launch, terminal restoration")

        long_source = root / "long.mp4"
        subprocess.run(["ffmpeg", "-v", "error", "-stream_loop", "9", "-i", str(source),
                        "-c", "copy", str(long_source)], check=True)
        cancelled = root / "cancelled.mp4"
        session = Session(args.binary, ["--tui", long_source, "--output", cancelled, "--no-play", *render_args], env)
        try:
            session.until(lambda: "Выбор видео".encode() in session.output)
            session.send("r")
            session.until(lambda: bool(list(root.glob(".ascii-render-*"))))
            session.send("\x1b")
            # Ratatui emits changed cells, so words need not be contiguous in raw output.
            session.until(lambda: not list(root.glob(".ascii-render-*")))
            assert not cancelled.exists()
            assert not list(root.glob(".ascii-render-*"))
            session.exit()
        finally:
            session.close()
        print("PASS TUI: graceful render cancellation, temporary-file cleanup, terminal restoration")

        # With no arguments the entry point must open Ratatui rather than fail CLI parsing.
        session = Session(args.binary, [], env)
        try:
            session.until(lambda: "Выбор видео".encode() in session.output)
            session.exit()
        finally:
            session.close()
        print("PASS TUI: no-argument entry point")


if __name__ == "__main__":
    main()
