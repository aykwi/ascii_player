use std::{
    io::{Read, Seek},
    path::Path,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use ffmpeg_next as ffmpeg;
use serde_json::Value;

#[derive(Clone, Debug)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub time_base: ffmpeg::Rational,
    pub frame_rate: ffmpeg::Rational,
    pub sample_aspect: ffmpeg::Rational,
    pub duration: f64,
    pub total_frames: Option<u64>,
    pub origin: f64,
    pub has_audio: bool,
    pub copy_audio: bool,
}

pub fn probe(path: &Path) -> Result<VideoInfo> {
    ffmpeg::init()?;
    let input = ffmpeg::format::input(path).context("Не удалось открыть исходное видео")?;
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .context("В исходном файле нет видеодорожки")?;
    let decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?
        .decoder()
        .video()?;
    let output = crate::platform::tool("ffprobe")?
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .context("Не найдена программа ffprobe. Установи пакет FFmpeg")?;
    ensure!(
        output.status.success(),
        "Не удалось прочитать сведения о видео"
    );
    let json: Value = serde_json::from_slice(&output.stdout)?;
    let audio_codec = json["streams"]
        .as_array()
        .and_then(|streams| streams.iter().find(|s| s["codec_type"] == "audio"))
        .and_then(|s| s["codec_name"].as_str());
    let origin = json["format"]["start_time"]
        .as_str()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0);
    let duration = if stream.duration() > 0 {
        stream.duration() as f64 * f64::from(stream.time_base())
    } else {
        input.duration().max(0) as f64 / 1_000_000.0
    };
    let mut rate = stream.avg_frame_rate();
    if rate.numerator() <= 0 || rate.denominator() <= 0 {
        rate = stream.rate();
    }
    ensure!(
        rate.numerator() > 0 && rate.denominator() > 0,
        "Не удалось определить частоту кадров исходника"
    );
    let tb = stream.time_base();
    ensure!(
        tb.numerator() > 0 && tb.denominator() > 0,
        "Некорректная шкала времени видео"
    );
    let aspect = decoder.aspect_ratio();
    let aspect = if aspect.numerator() > 0 && aspect.denominator() > 0 {
        aspect
    } else {
        ffmpeg::Rational(1, 1)
    };
    let info = VideoInfo {
        width: decoder.width(),
        height: decoder.height(),
        time_base: tb,
        frame_rate: rate,
        sample_aspect: aspect,
        duration,
        total_frames: (stream.frames() > 0).then_some(stream.frames() as u64),
        origin,
        has_audio: input
            .streams()
            .any(|s| s.parameters().medium() == ffmpeg::media::Type::Audio),
        copy_audio: matches!(audio_codec, Some("aac" | "mp3" | "alac" | "ac3" | "eac3")),
    };
    ensure!(
        info.width > 0 && info.height > 0,
        "У видео нулевой размер кадра"
    );
    Ok(info)
}

pub fn mux_audio(
    silent: &Path,
    source: &Path,
    destination: &Path,
    info: &VideoInfo,
    cancel: &AtomicBool,
) -> Result<()> {
    // Keep a common origin instead of independently resetting audio and video.
    let mut command = crate::platform::tool("ffmpeg")?;
    command
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-n",
            "-copyts",
            "-i",
        ])
        .arg(silent)
        .arg("-itsoffset")
        .arg(format!("{:.9}", -info.origin))
        .arg("-i")
        .arg(source)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "1:a:0?",
            "-map_metadata",
            "1",
            "-c:v",
            "copy",
            "-avoid_negative_ts",
            "disabled",
            "-movflags",
            "+faststart",
        ]);
    if info.copy_audio {
        command.args(["-c:a", "copy"]);
    } else {
        command.args(["-c:a", "aac", "-b:a", "192k"]);
    }
    let mut log = tempfile::tempfile()?;
    let mut child = command
        .arg(destination)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log.try_clone()?))
        .spawn()
        .context("Не удалось запустить FFmpeg для добавления звука")?;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Подготовка отменена");
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        thread::sleep(Duration::from_millis(100));
    };
    if !status.success() {
        log.rewind()?;
        let mut message = String::new();
        log.read_to_string(&mut message)?;
        return Err(anyhow::anyhow!(message)).context(
            "Не удалось завершить MP4: проверь формат звука, права записи и свободное место",
        );
    }
    Ok(())
}
