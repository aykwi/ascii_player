#!/usr/bin/env python3
"""End-to-end export checks; requires the release binary, FFmpeg, and a GPU."""
import argparse
import json
import pathlib
import subprocess
import tempfile

RENDER_ARGS = []


def run(*args):
    command = [str(a) for a in args]
    try:
        return subprocess.run(command, check=True, capture_output=True, timeout=180)
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
        details = (error.stderr or b"").decode("utf-8", errors="replace")
        raise RuntimeError(f"Не удалось выполнить {command[0]}:\n{details[-12000:]}") from error


def probe(path):
    return json.loads(run("ffprobe", "-v", "error", "-show_streams", "-show_format",
                          "-show_frames", "-of", "json", path).stdout)


def video_stream(data):
    return next(s for s in data["streams"] if s["codec_type"] == "video")


def pts(data):
    origin = float(data["format"].get("start_time", 0))
    return [float(f["best_effort_timestamp_time"]) - origin
            for f in data["frames"] if f["media_type"] == "video"]


def export(binary, source, destination, *extra):
    result = run(binary, source, "--output", destination, "--headless", "--no-play", *RENDER_ARGS, *extra)
    before, after = probe(source), probe(destination)
    a, b = video_stream(before), video_stream(after)
    assert (a["width"], a["height"]) == (b["width"], b["height"]), (a, b)
    left, right = pts(before), pts(after)
    assert len(left) == len(right), (len(left), len(right), result.stderr.decode())
    assert all(abs(x - y) < 0.002 for x, y in zip(left, right)), (left, right)
    assert any(s["codec_type"] == "audio" for s in before["streams"]) == any(
        s["codec_type"] == "audio" for s in after["streams"])
    source_audio = next((s for s in before["streams"] if s["codec_type"] == "audio"), None)
    if source_audio:
        output_audio = next(s for s in after["streams"] if s["codec_type"] == "audio")
        original_start = float(source_audio.get("start_time", 0)) - float(before["format"].get("start_time", 0))
        output_start = float(output_audio.get("start_time", 0)) - float(after["format"].get("start_time", 0))
        assert abs(original_start - output_start) < 0.03, (original_start, output_start)
        if source_audio["codec_name"] == "aac":
            def audio_hash(path):
                return run("ffmpeg", "-v", "error", "-i", path, "-map", "0:a:0",
                           "-c", "copy", "-f", "hash", "-hash", "sha256", "-").stdout
            assert audio_hash(source) == audio_hash(destination), "AAC payload was changed"
    # Decode all output frames. Verify that the result is neither blank nor frozen.
    raw = run("ffmpeg", "-v", "error", "-i", destination, "-map", "0:v:0",
              "-f", "rawvideo", "-pix_fmt", "rgb24", "-").stdout
    size = b["width"] * b["height"] * 3
    frames = [raw[i:i + size] for i in range(0, len(raw), size)]
    assert any(max(frame) > 30 for frame in frames), "Export is blank"
    assert len(set(frames)) > 1, "Export is frozen"
    assert not list(destination.parent.glob(".ascii-render-*")), "Temporary files leaked"
    print(f"PASS {source.name}: {len(left)} frames, {b['width']}x{b['height']}, {b['avg_frame_rate']} FPS")
    return frames


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=pathlib.Path,
                        default=pathlib.Path(__file__).resolve().parents[1] / "target/release/ascii_player")
    parser.add_argument("--tools-dir", type=pathlib.Path)
    parser.add_argument("--software-renderer", action="store_true")
    args = parser.parse_args()
    if args.tools_dir:
        import os
        os.environ["PATH"] = str(args.tools_dir.resolve()) + os.pathsep + os.environ.get("PATH", "")
    if args.software_renderer:
        RENDER_ARGS.append("--software-renderer")
    with tempfile.TemporaryDirectory(prefix="ascii-player-check-") as directory:
        root = pathlib.Path(directory)
        cfr = root / "audio.mp4"
        run("ffmpeg", "-v", "error", "-f", "lavfi", "-i",
            "testsrc2=size=320x180:rate=30000/1001:duration=1.001", "-f", "lavfi", "-i",
            "sine=frequency=440:sample_rate=48000:duration=1.001", "-c:v", "libx264",
            "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", cfr)
        glowing = export(args.binary, cfr, root / "audio-out.mp4")
        plain = export(args.binary, cfr, root / "plain-out.mp4", "--glow", "0")
        assert glowing != plain, "Bloom does not change the exported image"

        vfr = root / "vfr.mp4"
        run("ffmpeg", "-v", "error", "-f", "lavfi", "-i",
            "testsrc2=size=192x108:rate=10:duration=1.2", "-vf",
            "setpts=if(lt(N\\,6)\\,N/(10*TB)\\,(0.6+(N-6)/5)/TB)",
            "-fps_mode", "vfr", "-c:v", "libx264", vfr)
        export(args.binary, vfr, root / "vfr-out.mp4")

        odd = root / "odd.mp4"
        run("ffmpeg", "-v", "error", "-f", "lavfi", "-i",
            "testsrc=size=161x97:rate=12:duration=0.5", "-c:v", "libx264",
            "-pix_fmt", "yuv444p", odd)
        export(args.binary, odd, root / "odd-out.mp4")

        # Detect an off-by-one GPU capture: each submitted texture must be captured
        # before the following texture replaces it, including the very first one.
        colors = root / "colors.mp4"
        pixels = b"".join(bytes(color) * (128 * 96)
                          for color in [(255, 255, 255), (255, 0, 0), (0, 255, 0)])
        subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pixel_format", "rgb24",
                        "-video_size", "128x96", "-framerate", "10", "-i", "-",
                        "-c:v", "libx264", "-pix_fmt", "yuv444p", str(colors)],
                       input=pixels, capture_output=True, check=True)
        frames = export(args.binary, colors, root / "colors-out.mp4", "--crf", "0")
        assert sum(frames[0][0::3]) > 100, "First captured frame is blank"
        assert sum(frames[1][0::3]) > 1.2 * sum(frames[1][1::3]), "Red frame is out of order"
        assert sum(frames[2][1::3]) > 1.2 * sum(frames[2][0::3]), "Green frame is out of order"
        print("PASS first-frame and texture/capture ordering")

        refused = subprocess.run([str(args.binary), str(cfr), "--output", str(cfr),
                                  "--overwrite", "--headless", "--no-play"], capture_output=True)
        assert refused.returncode != 0 and "должны быть разными".encode() in refused.stderr
        print("PASS source-overwrite protection")

        cancelled_path = root / "cancelled.mp4"
        process = subprocess.Popen([str(args.binary), str(cfr), "--output", str(cancelled_path),
                                    "--headless", "--no-play", "--progress-json", *RENDER_ARGS], stderr=subprocess.PIPE,
                                   stdin=subprocess.PIPE,
                                   stdout=subprocess.DEVNULL, text=True)
        try:
            for line in process.stderr:
                if line.startswith('{"') and json.loads(line).get("type") == "progress":
                    process.stdin.write("cancel\n")
                    process.stdin.flush()
                    break
            process.communicate(timeout=60 if args.software_renderer else 15)
            assert process.returncode != 0, "Cancelled render returned success"
            assert not cancelled_path.exists(), "Cancelled render published an output"
            assert not list(root.glob(".ascii-render-*")), "Cancelled render leaked temporary files"
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
        print("PASS cancellation and temporary-file cleanup")
    print("All export checks passed.")


if __name__ == "__main__":
    main()
