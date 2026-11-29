mod ascii;
mod encoding;
mod job;
mod localize;
mod media;
mod options;
mod platform;
mod publish;
mod tui;
mod video;

use std::{
    io::BufRead,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, TryRecvError},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use bevy::{
    app::{AppExit, ScheduleRunnerPlugin},
    asset::RenderAssetUsages,
    camera::{Hdr, RenderTarget, ScalingMode, visibility::RenderLayers},
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    log::{Level, LogPlugin},
    post_process::bloom::{Bloom, BloomCompositeMode},
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{Extent3d, TextureDimension, TextureFormat},
        settings::{RenderCreation, WgpuSettings},
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    window::{ExitCondition, PresentMode, PrimaryWindow},
    winit::WinitPlugin,
};

use crate::{
    job::{CapturedFrame, JobEvent},
    media::VideoInfo,
    options::Options,
};

#[derive(Resource)]
struct RenderConfig {
    options: Options,
    info: VideoInfo,
}

#[derive(Resource)]
struct CaptureChannel(Sender<CapturedFrame>);

#[derive(Resource, Default)]
struct CancelInput(Arc<AtomicBool>);

#[derive(Resource)]
struct FrameTextures {
    source: Handle<Image>,
    target: Handle<Image>,
}

#[derive(Component)]
struct ProgressText;

struct Progress {
    events: Receiver<JobEvent>,
    pending_capture: bool,
    warmup: u8,
    started: Instant,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Ошибка: {}", localize::message(&error));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let options = Options::parse_localized();
    if options.check {
        return platform::check_dependencies();
    }
    if options.tui || options.input.as_os_str().is_empty() {
        ensure!(
            options.tui || (!options.headless && !options.progress_json),
            "Для запуска без интерфейса нужно указать видеофайл"
        );
        return tui::run(options);
    }
    validate(&options)?;
    let info = media::probe(&options.input)?;
    ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Warning);
    if !options.progress_json {
        eprintln!(
            "Исходник: {}×{}, {} кадр/с, {:.2} с, звук: {}",
            info.width,
            info.height,
            info.frame_rate,
            info.duration,
            if info.has_audio { "есть" } else { "нет" }
        );
    }
    let worker = job::start(options.clone(), info.clone());
    let mut app = App::new();
    let cancel_input = CancelInput::default();
    if options.progress_json {
        let flag = cancel_input.0.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                match line {
                    Ok(line) if line.trim() != "cancel" => continue,
                    _ => break,
                }
            }
            flag.store(true, Ordering::Relaxed);
        });
    }
    let plugins = DefaultPlugins
        .set(LogPlugin {
            level: Level::ERROR,
            filter: "error".into(),
            ..default()
        })
        .set(RenderPlugin {
            render_creation: RenderCreation::Automatic(Box::new(WgpuSettings {
                force_fallback_adapter: options.software_renderer,
                ..default()
            })),
            synchronous_pipeline_compilation: true,
            ..default()
        })
        .set(WindowPlugin {
            primary_window: (!options.headless).then(|| Window {
                title: "АСКИ-плеер — подготовка видео".into(),
                resolution: (1100, 720).into(),
                present_mode: PresentMode::AutoNoVsync,
                ..default()
            }),
            exit_condition: if options.headless {
                ExitCondition::DontExit
            } else {
                ExitCondition::OnAllClosed
            },
            ..default()
        });
    if options.headless {
        app.add_plugins(plugins.disable::<WinitPlugin>())
            .add_plugins(ScheduleRunnerPlugin::run_loop(Duration::from_millis(2)));
    } else {
        app.add_plugins(plugins);
    }
    app.insert_resource(RenderConfig {
        options: options.clone(),
        info,
    })
    .insert_resource(cancel_input)
    .insert_resource(CaptureChannel(worker.captures))
    .insert_resource(ClearColor(Color::BLACK))
    .insert_non_send(Progress {
        events: worker.events,
        pending_capture: false,
        warmup: 4,
        started: Instant::now(),
    })
    .add_systems(Startup, setup)
    .add_systems(
        Update,
        (poll_worker, capture_next_frame, cancel_on_escape).chain(),
    );
    app.run();
    worker.cancel.store(true, Ordering::Relaxed);
    drop(app);
    let path = worker
        .handle
        .join()
        .map_err(|_| anyhow::anyhow!("Поток подготовки видео аварийно завершился"))??;
    if !options.no_play {
        let status = anyhow::Context::context(
            platform::tool("ffplay")?
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-autoexit",
                    "-window_title",
                    "АСКИ-плеер",
                ])
                .arg(&path)
                .status(),
            "MP4 сохранён, но плеер не запустился. Открой готовый файл в любом видеоплеере",
        )?;
        ensure!(
            status.success(),
            "MP4 сохранён, но плеер завершился с кодом {}",
            status.code().unwrap_or(-1)
        );
    }
    Ok(())
}

fn validate(options: &Options) -> Result<()> {
    ensure!(
        options.input.is_file(),
        "Исходный файл не существует: {}",
        options.input.display()
    );
    ensure!(
        options.font_size.is_finite() && options.font_size > 0.0 && options.font_size <= 512.0,
        "Размер шрифта --font-size должен быть больше 0 и не больше 512"
    );
    ensure!(
        options.glow.is_finite() && (0.0..=1.0).contains(&options.glow),
        "Свечение --glow должно быть от 0 до 1"
    );
    ensure!(
        options.exposure.is_finite() && options.exposure > 0.0 && options.exposure <= 16.0,
        "Яркость --exposure должна быть больше 0 и не больше 16"
    );
    let output = options.output_path();
    ensure!(
        output
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("mp4")),
        "Выходной файл должен иметь расширение .mp4"
    );
    ensure!(
        options.overwrite || !output.exists(),
        "Выходной файл уже существует: {}. Включи перезапись файла или укажи другой путь",
        output.display()
    );
    if output.exists() {
        ensure!(
            std::fs::canonicalize(&options.input)? != std::fs::canonicalize(&output)?,
            "Исходный и выходной файлы должны быть разными"
        );
    }
    Ok(())
}

fn setup(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut fonts: ResMut<Assets<Font>>,
    config: Res<RenderConfig>,
) {
    let (width, height) = (config.info.width, config.info.height);
    let source = images.add(Image::new_fill(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0, 0, 0, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    ));
    let target = images.add(Image::new_target_texture(
        width,
        height,
        TextureFormat::Rgba8UnormSrgb,
        None,
    ));
    let exposure = config.options.exposure;
    commands.spawn(Sprite {
        image: source.clone(),
        color: Color::linear_rgb(exposure, exposure, exposure),
        custom_size: Some(Vec2::new(width as f32, height as f32)),
        ..default()
    });
    let mut camera = commands.spawn((
        Camera2d,
        Camera {
            order: -1,
            ..default()
        },
        RenderTarget::Image(target.clone().into()),
        Hdr,
        Msaa::Off,
        Tonemapping::TonyMcMapface,
        DebandDither::Enabled,
    ));
    if config.options.glow > 0.0 {
        camera.insert(Bloom {
            intensity: config.options.glow,
            composite_mode: BloomCompositeMode::Additive,
            ..default()
        });
    }
    if !config.options.headless {
        let ui_font = fonts.add(Font::from_bytes(
            include_bytes!("../assets/fonts/NotoSansMono-Regular.ttf").to_vec(),
        ));
        let display_width = width as f32 * f64::from(config.info.sample_aspect) as f32;
        let camera = commands
            .spawn((
                Camera2d,
                Projection::Orthographic(OrthographicProjection {
                    scaling_mode: ScalingMode::AutoMin {
                        min_width: display_width,
                        min_height: height as f32,
                    },
                    ..OrthographicProjection::default_2d()
                }),
                RenderLayers::layer(1),
            ))
            .id();
        commands.spawn((
            Sprite {
                image: target.clone(),
                custom_size: Some(Vec2::new(display_width, height as f32)),
                ..default()
            },
            RenderLayers::layer(1),
        ));
        commands.spawn((
            Text::new("Подготовка видео…"),
            TextFont {
                font: ui_font.into(),
                font_size: FontSize::Px(20.0),
                ..default()
            },
            TextColor(Color::WHITE),
            TextBackgroundColor(Color::BLACK.with_alpha(0.8)),
            Node {
                position_type: PositionType::Absolute,
                left: px(18),
                bottom: px(18),
                padding: UiRect::all(px(10)),
                ..default()
            },
            UiTargetCamera(camera),
            ProgressText,
        ));
    }
    commands.insert_resource(FrameTextures { source, target });
}

fn poll_worker(
    mut progress: NonSendMut<Progress>,
    config: Res<RenderConfig>,
    textures: Res<FrameTextures>,
    mut images: ResMut<Assets<Image>>,
    mut text: Query<&mut Text, With<ProgressText>>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut exit: MessageWriter<AppExit>,
) {
    loop {
        match progress.events.try_recv() {
            Ok(JobEvent::Frame {
                rgba,
                number,
                seconds,
            }) => {
                images.get_mut(&textures.source).unwrap().data = Some(rgba);
                progress.pending_capture = true;
                let fraction = config
                    .info
                    .total_frames
                    .map(|n| number as f64 / n as f64)
                    .unwrap_or_else(|| seconds / config.info.duration.max(0.001))
                    .clamp(0.0, 1.0);
                let elapsed = progress.started.elapsed().as_secs_f64();
                let speed = number as f64 / elapsed.max(0.001);
                let label = format!(
                    "Подготовка видео: {:.1}%\nКадр {}  |  {:.1} кадров/с  |  прошло {:.0} с\nEsc — отменить",
                    fraction * 100.0,
                    number,
                    speed,
                    elapsed
                );
                for mut text in &mut text {
                    text.0.clone_from(&label);
                }
                for mut window in &mut windows {
                    window.title = format!("АСКИ-плеер — {:.1}%", fraction * 100.0);
                }
                if number == 1 || number % 30 == 0 {
                    if config.options.progress_json {
                        eprintln!(
                            "{}",
                            serde_json::json!({"type":"progress", "frame":number,
                            "ratio":fraction, "fps":speed, "elapsed":elapsed})
                        );
                    } else {
                        eprintln!(
                            "Подготовка: {:.1}% | кадр {} | {:.1} кадров/с",
                            fraction * 100.0,
                            number,
                            speed
                        );
                    }
                }
            }
            Ok(JobEvent::Finalizing) => {
                for mut text in &mut text {
                    text.0 = "Добавление звука и завершение MP4…".into();
                }
                if config.options.progress_json {
                    eprintln!("{}", serde_json::json!({"type":"finalizing"}));
                } else {
                    eprintln!("Добавление звука и завершение MP4…");
                }
            }
            Ok(JobEvent::Complete(path)) => {
                if config.options.progress_json {
                    eprintln!("{}", serde_json::json!({"type":"complete", "path":path}));
                } else {
                    eprintln!("Готово: {}", path.display());
                }
                exit.write(AppExit::Success);
                break;
            }
            Ok(JobEvent::Failed(error)) => {
                if config.options.progress_json {
                    eprintln!("{}", serde_json::json!({"type":"error", "message":error}));
                } else {
                    eprintln!("Ошибка подготовки: {error}");
                }
                exit.write(AppExit::Success);
                break;
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                exit.write(AppExit::Success);
                break;
            }
        }
    }
}

fn capture_next_frame(
    mut commands: Commands,
    mut progress: NonSendMut<Progress>,
    textures: Res<FrameTextures>,
) {
    if !progress.pending_capture {
        return;
    }
    if progress.warmup > 0 {
        progress.warmup -= 1;
        return;
    }
    progress.pending_capture = false;
    commands
        .spawn(Screenshot::image(textures.target.clone()))
        .observe(capture_finished);
}

fn capture_finished(event: On<ScreenshotCaptured>, channel: Res<CaptureChannel>) {
    let result = if event.image.texture_descriptor.format == TextureFormat::Rgba8UnormSrgb {
        event
            .image
            .data
            .clone()
            .ok_or_else(|| "Видеокарта не вернула изображение кадра".to_string())
    } else {
        event
            .image
            .clone()
            .try_into_dynamic()
            .map(|image| image.into_rgba8().into_raw())
            .map_err(|_| "Не удалось прочитать захваченный кадр".to_string())
    };
    let _ = channel.0.send(result);
}

fn cancel_on_escape(
    keys: Res<ButtonInput<KeyCode>>,
    control: Res<CancelInput>,
    mut exit: MessageWriter<AppExit>,
) {
    if keys.just_pressed(KeyCode::Escape) || control.0.load(Ordering::Relaxed) {
        exit.write(AppExit::Success);
    }
}
