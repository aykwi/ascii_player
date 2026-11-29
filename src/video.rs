//! Decode in presentation order, retaining timestamps and scaling straight to the grid.
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use ffmpeg_next as ffmpeg;

use crate::media::VideoInfo;

pub struct GridFrame {
    pub rgb: Vec<u8>,
    pub pts: i64,
    pub duration: i64,
}

pub struct VideoReader {
    input: ffmpeg::format::context::Input,
    decoder: ffmpeg::decoder::Video,
    stream_index: usize,
    eof_sent: bool,
    scaler: Option<ffmpeg::software::scaling::context::Context>,
    columns: u32,
    rows: u32,
    origin_ticks: i64,
    fallback_duration: i64,
    next_pts: i64,
    last_pts: Option<i64>,
}

impl VideoReader {
    pub fn open(path: &Path, info: &VideoInfo, columns: u32, rows: u32) -> Result<Self> {
        ffmpeg::init()?;
        let input = ffmpeg::format::input(path)?;
        let stream = input
            .streams()
            .best(ffmpeg::media::Type::Video)
            .context("В исходном файле нет видеодорожки")?;
        let stream_index = stream.index();
        let decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?
            .decoder()
            .video()?;
        let fallback_duration = (1.0 / f64::from(info.frame_rate) / f64::from(info.time_base))
            .round()
            .max(1.0) as i64;
        Ok(Self {
            input,
            decoder,
            stream_index,
            eof_sent: false,
            scaler: None,
            columns,
            rows,
            origin_ticks: (info.origin / f64::from(info.time_base)).round() as i64,
            fallback_duration,
            next_pts: 0,
            last_pts: None,
        })
    }

    pub fn next_frame(&mut self) -> Result<Option<GridFrame>> {
        let mut decoded = ffmpeg::frame::Video::empty();
        loop {
            match self.decoder.receive_frame(&mut decoded) {
                Ok(()) => {
                    let pts = decoded
                        .timestamp()
                        .map(|p| p - self.origin_ticks)
                        .unwrap_or(self.next_pts);
                    if let Some(previous) = self.last_pts {
                        ensure!(
                            pts > previous,
                            "Время кадров идёт в обратном порядке: {previous} → {pts}"
                        );
                    }
                    let duration = if decoded.duration() > 0 {
                        decoded.duration()
                    } else {
                        self.fallback_duration
                    };
                    self.last_pts = Some(pts);
                    self.next_pts = pts + duration;
                    let changed = self.scaler.as_ref().is_none_or(|s| {
                        s.input().format != decoded.format()
                            || s.input().width != decoded.width()
                            || s.input().height != decoded.height()
                    });
                    if changed {
                        self.scaler = Some(ffmpeg::software::scaling::context::Context::get(
                            decoded.format(),
                            decoded.width(),
                            decoded.height(),
                            ffmpeg::format::Pixel::RGB24,
                            self.columns,
                            self.rows,
                            ffmpeg::software::scaling::flag::Flags::AREA,
                        )?);
                    }
                    let mut rgb = ffmpeg::frame::Video::empty();
                    self.scaler.as_mut().unwrap().run(&decoded, &mut rgb)?;
                    let mut packed = Vec::with_capacity((self.columns * self.rows * 3) as usize);
                    for row in 0..self.rows as usize {
                        let start = row * rgb.stride(0);
                        packed.extend_from_slice(
                            &rgb.data(0)[start..start + self.columns as usize * 3],
                        );
                    }
                    return Ok(Some(GridFrame {
                        rgb: packed,
                        pts,
                        duration,
                    }));
                }
                Err(ffmpeg::Error::Eof) => return Ok(None),
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::error::EAGAIN => {}
                Err(error) => return Err(error.into()),
            }
            ensure!(
                !self.eof_sent,
                "Декодер запросил данные после завершения видео"
            );
            loop {
                let mut packet = ffmpeg::Packet::empty();
                match packet.read(&mut self.input) {
                    Ok(()) if packet.stream() == self.stream_index => {
                        self.decoder.send_packet(&packet)?;
                        break;
                    }
                    Ok(()) => {}
                    Err(ffmpeg::Error::Eof) => {
                        self.decoder.send_eof()?;
                        self.eof_sent = true;
                        break;
                    }
                    Err(_) => bail!("Не удалось прочитать пакет видеоданных"),
                }
            }
        }
    }
}
