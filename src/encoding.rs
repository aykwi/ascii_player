//! H.264 writer retaining the source time base, per-frame PTS, and durations.
use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result, ensure};
use ffmpeg_next as ffmpeg;

use crate::{media::VideoInfo, options::Options};

pub struct VideoEncoder {
    output: ffmpeg::format::context::Output,
    encoder: ffmpeg::encoder::Video,
    scaler: ffmpeg::software::scaling::context::Context,
    input_time_base: ffmpeg::Rational,
    output_time_base: ffmpeg::Rational,
    durations: HashMap<i64, i64>,
    width: u32,
    height: u32,
}

impl VideoEncoder {
    pub fn new(path: &Path, info: &VideoInfo, options: &Options) -> Result<Self> {
        let mut output = ffmpeg::format::output(path)?;
        let codec = ffmpeg::encoder::find_by_name("libx264")
            .context("В установленном FFmpeg нет кодировщика libx264")?;
        let mut encoder = ffmpeg::codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()?;
        encoder.set_width(info.width);
        encoder.set_height(info.height);
        let full_chroma = options.chroma444
            || options.crf == 0
            || !info.width.is_multiple_of(2)
            || !info.height.is_multiple_of(2);
        let format = if full_chroma {
            ffmpeg::format::Pixel::YUV444P
        } else {
            ffmpeg::format::Pixel::YUV420P
        };
        encoder.set_format(format);
        encoder.set_time_base(info.time_base);
        encoder.set_frame_rate(Some(info.frame_rate));
        encoder.set_aspect_ratio(info.sample_aspect);
        encoder.set_max_b_frames(0);
        if output
            .format()
            .flags()
            .contains(ffmpeg::format::Flags::GLOBAL_HEADER)
        {
            encoder.set_flags(ffmpeg::codec::Flags::GLOBAL_HEADER);
        }
        let mut settings = ffmpeg::Dictionary::new();
        settings.set("preset", "medium");
        settings.set("crf", &options.crf.to_string());
        settings.set("tune", "animation");
        let encoder = encoder.open_with(settings)?;
        {
            let mut stream = output.add_stream(codec)?;
            stream.set_parameters(&encoder);
            stream.set_time_base(info.time_base);
            stream.set_avg_frame_rate(info.frame_rate);
        }
        output.write_header()?;
        let output_time_base = output.stream(0).unwrap().time_base();
        let scaler = ffmpeg::software::scaling::context::Context::get(
            ffmpeg::format::Pixel::RGBA,
            info.width,
            info.height,
            format,
            info.width,
            info.height,
            ffmpeg::software::scaling::flag::Flags::BILINEAR,
        )?;
        Ok(Self {
            output,
            encoder,
            scaler,
            input_time_base: info.time_base,
            output_time_base,
            durations: HashMap::new(),
            width: info.width,
            height: info.height,
        })
    }

    pub fn write(&mut self, pixels: &[u8], pts: i64, duration: i64) -> Result<()> {
        ensure!(
            pixels.len() == self.width as usize * self.height as usize * 4,
            "Некорректный размер захваченного кадра"
        );
        let mut rgba =
            ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBA, self.width, self.height);
        let stride = rgba.stride(0);
        let row_bytes = self.width as usize * 4;
        for y in 0..self.height as usize {
            rgba.data_mut(0)[y * stride..y * stride + row_bytes]
                .copy_from_slice(&pixels[y * row_bytes..(y + 1) * row_bytes]);
        }
        let mut yuv = ffmpeg::frame::Video::empty();
        self.scaler.run(&rgba, &mut yuv)?;
        yuv.set_pts(Some(pts));
        yuv.set_kind(ffmpeg::picture::Type::None);
        self.durations.insert(pts, duration);
        self.encoder.send_frame(&yuv)?;
        self.drain()?;
        Ok(())
    }

    fn drain(&mut self) -> Result<()> {
        loop {
            let mut packet = ffmpeg::Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    if let Some(duration) = packet.pts().and_then(|pts| self.durations.remove(&pts))
                    {
                        packet.set_duration(duration);
                    }
                    packet.set_stream(0);
                    packet.rescale_ts(self.input_time_base, self.output_time_base);
                    packet.set_position(-1);
                    packet.write_interleaved(&mut self.output)?;
                }
                Err(ffmpeg::Error::Eof) => break,
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::error::EAGAIN => break,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        self.encoder.send_eof()?;
        self.drain()?;
        ensure!(
            self.durations.is_empty(),
            "Кодировщик не выдал все переданные ему кадры"
        );
        self.output.write_trailer()?;
        Ok(())
    }
}
