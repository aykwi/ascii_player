//! One frame in flight: decode/rasterize -> GPU bloom -> H.264 -> next frame.
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};

use crate::{
    ascii::AsciiRasterizer,
    encoding::VideoEncoder,
    media::{self, VideoInfo},
    options::Options,
    video::VideoReader,
};

pub enum JobEvent {
    Frame {
        rgba: Vec<u8>,
        number: u64,
        seconds: f64,
    },
    Finalizing,
    Complete(PathBuf),
    Failed(String),
}

pub type CapturedFrame = std::result::Result<Vec<u8>, String>;

pub struct Job {
    pub events: Receiver<JobEvent>,
    pub captures: Sender<CapturedFrame>,
    pub cancel: Arc<AtomicBool>,
    pub handle: JoinHandle<Result<PathBuf>>,
}

pub fn start(options: Options, info: VideoInfo) -> Job {
    let (events_tx, events) = mpsc::channel();
    let (captures, captures_rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let handle = thread::spawn(move || {
        let result = render(&options, &info, &events_tx, &captures_rx, &worker_cancel);
        let event = match &result {
            Ok(path) => JobEvent::Complete(path.clone()),
            Err(error) => JobEvent::Failed(crate::localize::message(error)),
        };
        let _ = events_tx.send(event);
        result
    });
    Job {
        events,
        captures,
        cancel,
        handle,
    }
}

fn render(
    options: &Options,
    info: &VideoInfo,
    events: &Sender<JobEvent>,
    captures: &Receiver<CapturedFrame>,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    let destination = options.output_path();
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    fs::create_dir_all(parent).context("Не удалось создать папку для результата")?;
    let work = tempfile::Builder::new()
        .prefix(".ascii-render-")
        .tempdir_in(parent)?;
    let silent = work.path().join("video.mp4");
    let finalized = work.path().join("finished.mp4");
    let raster = AsciiRasterizer::new(
        info.width,
        info.height,
        options.cell_width,
        options.cell_height,
        options.font_size,
    )?;
    let mut decoder = VideoReader::open(&options.input, info, raster.columns, raster.rows)?;
    let mut encoder = VideoEncoder::new(&silent, info, options)?;
    let mut count = 0_u64;
    while let Some(frame) = decoder.next_frame()? {
        ensure!(!cancel.load(Ordering::Relaxed), "Подготовка отменена");
        count += 1;
        let rgba = raster.rasterize(&frame.rgb)?;
        events
            .send(JobEvent::Frame {
                rgba,
                number: count,
                seconds: frame.pts as f64 * f64::from(info.time_base),
            })
            .context("Интерфейс подготовки закрыт")?;
        let deadline = Instant::now() + Duration::from_secs(180);
        let captured = loop {
            ensure!(!cancel.load(Ordering::Relaxed), "Подготовка отменена");
            match captures.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => break result.map_err(anyhow::Error::msg)?,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    ensure!(
                        Instant::now() < deadline,
                        "Видеокарта не вернула кадр за отведённое время"
                    );
                }
                Err(_) => bail!("Интерфейс подготовки закрыт"),
            }
        };
        encoder.write(&captured, frame.pts, frame.duration)?;
    }
    ensure!(count > 0, "В исходном видео нет декодированных кадров");
    ensure!(!cancel.load(Ordering::Relaxed), "Подготовка отменена");
    encoder.finish()?;
    events
        .send(JobEvent::Finalizing)
        .context("Интерфейс подготовки закрыт")?;
    media::mux_audio(&silent, &options.input, &finalized, info, cancel)?;
    ensure!(!cancel.load(Ordering::Relaxed), "Подготовка отменена");
    crate::publish::completed_file(&finalized, &destination, options.overwrite)?;
    eprintln!(
        "Сохранено кадров: {}. Файл: {}",
        count,
        destination.display()
    );
    Ok(destination)
}
