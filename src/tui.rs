//! Terminal control panel. Bevy runs in a child process so its event loop and
//! diagnostics cannot take over the terminal or prevent a second render.
use std::{
    collections::VecDeque,
    fs,
    io::{self, BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Gauge, List, ListItem, ListState, Paragraph, Wrap},
};
use serde_json::Value;

use crate::{
    media::{self, VideoInfo},
    options::Options,
};

const ACCENT: Color = Color::Rgb(114, 211, 184);
const MUTED: Color = Color::Rgb(130, 145, 158);
const BG: Color = Color::Rgb(16, 20, 25);
const FIELD_NAMES: [&str; 10] = [
    "Выходной MP4",
    "Ширина ячейки",
    "Высота ячейки",
    "Размер шрифта",
    "Свечение",
    "Яркость",
    "CRF / качество",
    "Цвет 4:4:4",
    "Автовоспроизведение",
    "Перезапись файла",
];

pub fn run(options: Options) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Нужен интерактивный терминал. Для запуска без интерфейса укажи путь к видео"
    );
    ffmpeg_next::init()?;
    ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Quiet);
    let mut app = Panel::new(options)?;
    let mut terminal = ratatui::try_init()?;
    let _restore = RestoreTerminal;
    execute!(io::stdout(), EnableBracketedPaste)?;
    loop {
        app.poll()?;
        terminal.draw(|frame| app.draw(frame))?;
        if app.quit && app.task.is_none() {
            break;
        }
        if event::poll(Duration::from_millis(80))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
                Event::Paste(text) => {
                    if let Some(edit) = &mut app.edit {
                        edit.push_str(&text.replace(['\r', '\n'], ""));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

struct RestoreTerminal;
impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        ratatui::restore();
    }
}

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    label: String,
    directory: bool,
}

enum EngineMessage {
    Progress(Value),
    Log(String),
}

struct Task {
    child: Child,
    events: Receiver<EngineMessage>,
    reader: Option<JoinHandle<()>>,
    output: PathBuf,
    cancelled: Option<Instant>,
    forced: bool,
    autoplay: bool,
}

impl Task {
    fn start(options: &Options) -> Result<Self> {
        crate::validate(options)?;
        let output = options.output_path();
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--headless", "--no-play", "--progress-json", "--output"])
            .arg(&output)
            .arg("--cell-width")
            .arg(options.cell_width.to_string())
            .arg("--cell-height")
            .arg(options.cell_height.to_string())
            .arg("--font-size")
            .arg(options.font_size.to_string())
            .arg("--glow")
            .arg(options.glow.to_string())
            .arg("--exposure")
            .arg(options.exposure.to_string())
            .arg("--crf")
            .arg(options.crf.to_string());
        if options.chroma444 {
            command.arg("--chroma444");
        }
        if options.overwrite {
            command.arg("--overwrite");
        }
        if options.software_renderer {
            command.arg("--software-renderer");
        }
        let mut child = command
            .arg("--")
            .arg(&options.input)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("Не удалось запустить рендер")?;
        let stderr = child.stderr.take().context("Нет канала прогресса")?;
        let (sender, events) = mpsc::channel();
        let reader = thread::spawn(move || {
            for line in io::BufReader::new(stderr).lines() {
                let Ok(line) = line else {
                    break;
                };
                let message = match serde_json::from_str::<Value>(&line) {
                    Ok(value) if value["type"].is_string() => EngineMessage::Progress(value),
                    _ => EngineMessage::Log(clean_line(&line)),
                };
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            events,
            reader: Some(reader),
            output,
            cancelled: None,
            forced: false,
            autoplay: !options.no_play,
        })
    }

    fn cancel(&mut self) {
        if self.cancelled.is_none() {
            if let Some(input) = self.child.stdin.as_mut() {
                let _ = input.write_all(b"cancel\n");
                let _ = input.flush();
            }
            self.cancelled = Some(Instant::now());
        }
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            self.cancel();
            let deadline = Instant::now() + Duration::from_secs(8);
            while self.child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(30));
            }
            if self.child.try_wait().ok().flatten().is_none() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[derive(PartialEq)]
enum Phase {
    Idle,
    Rendering,
    Finalizing,
    Cancelling,
    Done,
    Cancelled,
    Error,
}

struct Panel {
    options: Options,
    info: Option<VideoInfo>,
    directory: PathBuf,
    entries: Vec<Entry>,
    selection: ListState,
    settings_focus: bool,
    field: usize,
    edit: Option<String>,
    notice: String,
    logs: VecDeque<String>,
    phase: Phase,
    ratio: f64,
    frame: u64,
    speed: f64,
    elapsed: f64,
    task: Option<Task>,
    player: Option<Child>,
    quit: bool,
}

impl Panel {
    fn new(mut options: Options) -> Result<Self> {
        let cwd = std::env::current_dir()?;
        if !options.input.as_os_str().is_empty() && options.input.is_relative() {
            options.input = cwd.join(&options.input);
        }
        let directory = options
            .input
            .parent()
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                if cwd.join("videos/input").is_dir() {
                    cwd.join("videos/input")
                } else {
                    cwd
                }
            });
        let mut panel = Self {
            options,
            info: None,
            directory,
            entries: Vec::new(),
            selection: ListState::default(),
            settings_focus: false,
            field: 0,
            edit: None,
            notice: "Выбери видео и нажми Enter. R — начать подготовку.".into(),
            logs: VecDeque::new(),
            phase: Phase::Idle,
            ratio: 0.0,
            frame: 0,
            speed: 0.0,
            elapsed: 0.0,
            task: None,
            player: None,
            quit: false,
        };
        panel.refresh()?;
        if !panel.options.input.as_os_str().is_empty() {
            panel.select_file(panel.options.input.clone());
            if let Some(index) = panel
                .entries
                .iter()
                .position(|e| e.path == panel.options.input)
            {
                panel.selection.select(Some(index));
            }
        }
        Ok(panel)
    }

    fn refresh(&mut self) -> Result<()> {
        self.entries = read_directory(&self.directory)?;
        self.selection
            .select((!self.entries.is_empty()).then_some(0));
        Ok(())
    }

    fn select_file(&mut self, path: PathBuf) {
        self.options.input = path;
        match media::probe(&self.options.input) {
            Ok(info) => {
                self.info = Some(info);
                self.phase = Phase::Idle;
                self.notice =
                    "Видео выбрано. Tab — настройки, R — подготовить, P — открыть готовый MP4."
                        .into();
            }
            Err(error) => {
                self.info = None;
                self.error(crate::localize::message(&error));
            }
        }
    }

    fn error(&mut self, message: String) {
        self.phase = Phase::Error;
        self.notice = message;
    }

    fn log(&mut self, message: String) {
        if !message.is_empty() {
            self.logs.push_back(message);
            while self.logs.len() > 8 {
                self.logs.pop_front();
            }
        }
    }

    fn poll(&mut self) -> Result<()> {
        let mut messages = Vec::new();
        let finished = if let Some(task) = &mut self.task {
            messages.extend(task.events.try_iter());
            if task
                .cancelled
                .is_some_and(|at| at.elapsed() > Duration::from_secs(15))
            {
                let _ = task.child.kill();
                task.forced = true;
            }
            task.child.try_wait()?
        } else {
            None
        };
        for message in messages {
            match message {
                EngineMessage::Progress(value) => match value["type"].as_str() {
                    Some("progress") => {
                        self.ratio = value["ratio"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
                        self.frame = value["frame"].as_u64().unwrap_or(0);
                        self.speed = value["fps"].as_f64().unwrap_or(0.0);
                        self.elapsed = value["elapsed"].as_f64().unwrap_or(0.0);
                        if self.phase != Phase::Cancelling {
                            self.phase = Phase::Rendering;
                        }
                    }
                    Some("finalizing") if self.phase != Phase::Cancelling => {
                        self.phase = Phase::Finalizing;
                        self.notice = "Добавляется звук и завершается MP4…".into();
                    }
                    Some("error") if self.phase != Phase::Cancelling => {
                        self.notice = value["message"].as_str().unwrap_or("Ошибка рендера").into();
                        self.log(format!("Ошибка: {}", self.notice));
                    }
                    _ => {}
                },
                EngineMessage::Log(line) => self.log(line),
            }
        }
        if let Some(status) = finished {
            let mut task = self.task.take().unwrap();
            if let Some(reader) = task.reader.take() {
                let _ = reader.join();
            }
            if status.success() {
                self.phase = Phase::Done;
                self.ratio = 1.0;
                self.notice = format!("Готово: {}", task.output.display());
                if task.autoplay
                    && !self.quit
                    && let Err(error) = self.play(&task.output)
                {
                    self.notice = format!("Файл сохранён. {}", crate::localize::message(&error));
                }
            } else if task.cancelled.is_some() {
                self.phase = Phase::Cancelled;
                self.notice = if task.forced {
                    "Процесс не ответил на отмену и был остановлен принудительно.".into()
                } else {
                    "Подготовка отменена. Временные файлы удалены.".into()
                };
            } else {
                self.phase = Phase::Error;
                // Read the last diagnostic even if it arrived just after try_iter.
                for event in task.events.try_iter() {
                    match event {
                        EngineMessage::Log(line) if !line.is_empty() => self.log(line),
                        EngineMessage::Progress(value) if value["type"] == "error" => {
                            self.notice =
                                value["message"].as_str().unwrap_or("Ошибка рендера").into();
                            self.log(format!("Ошибка: {}", self.notice));
                        }
                        _ => {}
                    }
                }
                self.notice = self
                    .logs
                    .iter()
                    .rev()
                    .find_map(|line| line.strip_prefix("Ошибка:").map(|s| s.trim().to_string()))
                    .unwrap_or_else(|| {
                        format!("Рендер завершился с кодом {}", status.code().unwrap_or(-1))
                    });
            }
        }
        if let Some(player) = &mut self.player
            && let Some(status) = player.try_wait()?
        {
            self.player = None;
            if !status.success() {
                self.notice = format!(
                    "Плеер завершился с кодом {}. MP4 сохранён.",
                    status.code().unwrap_or(-1)
                );
            }
        }
        Ok(())
    }

    fn play(&mut self, path: &Path) -> Result<()> {
        ensure!(
            path.is_file(),
            "Готовый MP4 ещё не существует: {}",
            path.display()
        );
        if self.player.is_some() {
            self.notice = "Плеер уже открыт. X — закрыть его.".into();
            return Ok(());
        }
        self.player = Some(
            crate::platform::tool("ffplay")?
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-autoexit",
                    "-window_title",
                    "ascii-плеер",
                ])
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .context("Не удалось открыть ffplay")?,
        );
        Ok(())
    }

    fn stop_player(&mut self) {
        if let Some(mut player) = self.player.take() {
            let _ = player.kill();
            let _ = player.wait();
        }
    }

    fn start_render(&mut self) {
        if self.info.is_none() {
            self.error("Сначала выбери видео клавишей Enter.".into());
            return;
        }
        match Task::start(&self.options) {
            Ok(task) => {
                self.task = Some(task);
                self.phase = Phase::Rendering;
                self.ratio = 0.0;
                self.frame = 0;
                self.speed = 0.0;
                self.elapsed = 0.0;
                self.logs.clear();
                self.notice = "Запуск подготовки… Esc — отменить.".into();
            }
            Err(error) => self.error(crate::localize::message(&error)),
        }
    }

    fn request_quit(&mut self) {
        self.quit = true;
        self.cancel();
    }

    fn cancel(&mut self) {
        if let Some(task) = &mut self.task {
            task.cancel();
            self.phase = Phase::Cancelling;
            self.notice = "Остановка рендера и очистка временных файлов…".into();
        }
    }

    fn key(&mut self, mut key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.request_quit();
            return;
        }
        if self.edit.is_some() {
            self.edit_key(key);
            return;
        }
        key.code = command_key(key.code);
        if key.code == KeyCode::Char('q') {
            self.request_quit();
            return;
        }
        if self.task.is_some() {
            if key.code == KeyCode::Esc {
                self.cancel();
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.request_quit(),
            KeyCode::Tab | KeyCode::BackTab => self.settings_focus = !self.settings_focus,
            KeyCode::Char('r') | KeyCode::F(5) => self.start_render(),
            KeyCode::Char('p') => {
                let path = self.options.output_path();
                if let Err(error) = self.play(&path) {
                    self.error(crate::localize::message(&error));
                }
            }
            KeyCode::Char('x') => self.stop_player(),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Home if self.settings_focus => self.field = 0,
            KeyCode::End if self.settings_focus => self.field = FIELD_NAMES.len() - 1,
            KeyCode::Left if self.settings_focus => self.adjust(-1),
            KeyCode::Right if self.settings_focus => self.adjust(1),
            KeyCode::Char(' ') if self.settings_focus && self.field >= 7 => self.adjust(1),
            KeyCode::Enter if self.settings_focus => {
                if self.field >= 7 {
                    self.adjust(1);
                } else {
                    self.edit = Some(self.value(self.field));
                }
            }
            KeyCode::Enter => {
                if let Some(entry) = self.selection.selected().and_then(|i| self.entries.get(i)) {
                    let path = entry.path.clone();
                    if entry.directory {
                        self.change_directory(path);
                    } else {
                        self.select_file(path);
                    }
                }
            }
            KeyCode::Backspace if !self.settings_focus => {
                if let Some(parent) = self.directory.parent() {
                    self.change_directory(parent.to_path_buf());
                }
            }
            KeyCode::Char('h') if !self.settings_focus => {
                if let Some(home) = crate::platform::home_dir() {
                    self.change_directory(home);
                }
            }
            _ => {}
        }
    }

    fn change_directory(&mut self, path: PathBuf) {
        match read_directory(&path) {
            Ok(entries) => {
                self.directory = path;
                self.entries = entries;
                self.selection
                    .select((!self.entries.is_empty()).then_some(0));
            }
            Err(error) => self.error(crate::localize::message(&error)),
        }
    }

    fn move_selection(&mut self, delta: i32) {
        if self.settings_focus {
            self.field =
                (self.field as i32 + delta).clamp(0, FIELD_NAMES.len() as i32 - 1) as usize;
        } else if !self.entries.is_empty() {
            let index = self.selection.selected().unwrap_or(0) as i32;
            self.selection.select(Some(
                (index + delta).clamp(0, self.entries.len() as i32 - 1) as usize,
            ));
        }
    }

    fn adjust(&mut self, delta: i32) {
        match self.field {
            1 => {
                self.options.cell_width =
                    (self.options.cell_width as i32 + delta).clamp(2, 256) as u32
            }
            2 => {
                self.options.cell_height =
                    (self.options.cell_height as i32 + delta).clamp(2, 256) as u32
            }
            3 => self.options.font_size = (self.options.font_size + delta as f32).clamp(1.0, 512.0),
            4 => {
                self.options.glow = ((self.options.glow * 100.0).round() + delta as f32 * 5.0)
                    .clamp(0.0, 100.0)
                    / 100.0
            }
            5 => {
                self.options.exposure = ((self.options.exposure * 100.0).round()
                    + delta as f32 * 10.0)
                    .clamp(10.0, 1600.0)
                    / 100.0
            }
            6 => self.options.crf = (self.options.crf as i32 + delta).clamp(0, 51) as u8,
            7 => self.options.chroma444 = !self.options.chroma444,
            8 => self.options.no_play = !self.options.no_play,
            9 => self.options.overwrite = !self.options.overwrite,
            _ => {}
        }
    }

    fn value(&self, field: usize) -> String {
        match field {
            0 => self.options.output_path().display().to_string(),
            1 => self.options.cell_width.to_string(),
            2 => self.options.cell_height.to_string(),
            3 => format!("{:.1}", self.options.font_size),
            4 => format!("{:.2}", self.options.glow),
            5 => format!("{:.2}", self.options.exposure),
            6 => self.options.crf.to_string(),
            7 => on_off(self.options.chroma444).into(),
            8 => on_off(!self.options.no_play).into(),
            9 => on_off(self.options.overwrite).into(),
            _ => String::new(),
        }
    }

    fn edit_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.edit = None,
            KeyCode::Enter => {
                let value = self.edit.as_ref().unwrap().trim().to_string();
                match self.set_value(&value) {
                    Ok(()) => {
                        self.edit = None;
                        self.notice = "Настройка сохранена. R — подготовить видео.".into();
                    }
                    Err(error) => self.notice = crate::localize::message(&error),
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.edit.as_mut().unwrap().clear()
            }
            KeyCode::Backspace => {
                self.edit.as_mut().unwrap().pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.edit.as_mut().unwrap().push(c)
            }
            _ => {}
        }
    }

    fn set_value(&mut self, value: &str) -> Result<()> {
        match self.field {
            0 => {
                self.options.output = if value.is_empty() {
                    None
                } else {
                    let path = crate::platform::expand_home(value);
                    ensure!(
                        path.extension()
                            .is_some_and(|s| s.eq_ignore_ascii_case("mp4")),
                        "Нужно расширение .mp4"
                    );
                    Some(path)
                }
            }
            1 | 2 => {
                let number: u32 = value.parse().context("Введи целое число от 2 до 256")?;
                ensure!((2..=256).contains(&number), "Введи число от 2 до 256");
                if self.field == 1 {
                    self.options.cell_width = number;
                } else {
                    self.options.cell_height = number;
                }
            }
            3..=5 => {
                let number: f32 = value.replace(',', ".").parse().context("Введи число")?;
                ensure!(number.is_finite(), "Нужно конечное число");
                match self.field {
                    3 => {
                        ensure!(number > 0.0 && number <= 512.0, "Размер: от 0 до 512");
                        self.options.font_size = number;
                    }
                    4 => {
                        ensure!((0.0..=1.0).contains(&number), "Свечение: от 0 до 1");
                        self.options.glow = number;
                    }
                    _ => {
                        ensure!(number > 0.0 && number <= 16.0, "Яркость: от 0 до 16");
                        self.options.exposure = number;
                    }
                }
            }
            6 => {
                let number: u8 = value.parse().context("CRF: целое число от 0 до 51")?;
                ensure!(number <= 51, "CRF: от 0 до 51");
                self.options.crf = number;
            }
            _ => bail!("Эта настройка переключается пробелом"),
        }
        Ok(())
    }

    fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        frame.render_widget(
            Block::default().style(Style::default().bg(BG).fg(Color::White)),
            area,
        );
        if area.width < 45 || area.height < 18 {
            frame.render_widget(
                Paragraph::new("ascii-плррр\nУвеличь терминал до 45×18.\nQ — выход")
                    .style(Style::default().fg(ACCENT)),
                area,
            );
            return;
        }
        let sections = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(7),
            Constraint::Length(6),
            Constraint::Length(2),
        ])
        .split(area);
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(vec![
                    Span::styled(
                        " ascii / плеер",
                        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("   цвет · свечение · MP4", Style::default().fg(MUTED)),
                ]),
                Line::from(Span::styled(
                    " Выбор видео → настройки → подготовка → воспроизведение",
                    Style::default().fg(MUTED),
                )),
            ]),
            sections[0],
        );
        let panels = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(sections[1]);
        if area.width >= 80 {
            self.draw_browser(frame, panels[0]);
            self.draw_settings(frame, panels[1]);
        } else if self.settings_focus {
            self.draw_settings(frame, sections[1]);
        } else {
            self.draw_browser(frame, sections[1]);
        }
        let info = self
            .info
            .as_ref()
            .map(|i| {
                format!(
                    "{}  ·  {}×{}  ·  {:.3} кадр/с  ·  {:.1} с  ·  звук: {}",
                    self.options
                        .input
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                    i.width,
                    i.height,
                    f64::from(i.frame_rate),
                    i.duration,
                    if i.has_audio { "есть" } else { "нет" }
                )
            })
            .unwrap_or_else(|| "Видео не выбрано".into());
        let details = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(Block::bordered().inner(sections[2]));
        frame.render_widget(
            Block::bordered()
                .title(" Подготовка ")
                .border_style(Style::default().fg(MUTED)),
            sections[2],
        );
        frame.render_widget(
            Paragraph::new(info).style(Style::default().fg(MUTED)),
            details[0],
        );
        let phase = match self.phase {
            Phase::Idle => "Ожидание",
            Phase::Rendering => "Рендер",
            Phase::Finalizing => "Звук / MP4",
            Phase::Cancelling => "Отмена",
            Phase::Done => "Готово",
            Phase::Cancelled => "Отменено",
            Phase::Error => "Ошибка",
        };
        frame.render_widget(
            Gauge::default()
                .ratio(self.ratio)
                .label(format!("{}  {:.1}%", phase, self.ratio * 100.0))
                .gauge_style(Style::default().fg(ACCENT).bg(Color::Rgb(33, 43, 49))),
            details[1],
        );
        let eta = if self.ratio > 0.0 && self.ratio < 1.0 && self.task.is_some() {
            format!(
                "  ·  осталось ~{:.0} с",
                self.elapsed * (1.0 - self.ratio) / self.ratio
            )
        } else {
            String::new()
        };
        frame.render_widget(
            Paragraph::new(format!(
                "Кадр {}  ·  {:.1} кадров/с  ·  {:.0} с{}{}",
                self.frame,
                self.speed,
                self.elapsed,
                eta,
                if self.player.is_some() {
                    "  ·  плеер открыт"
                } else {
                    ""
                }
            ))
            .style(Style::default().fg(MUTED)),
            details[2],
        );
        let notice_style = Style::default().fg(if self.phase == Phase::Error {
            Color::LightRed
        } else {
            Color::White
        });
        frame.render_widget(
            Paragraph::new(self.notice.as_str())
                .style(notice_style)
                .wrap(Wrap { trim: false }),
            details[3],
        );
        let hint = if self.task.is_some() {
            " Esc отменить  ·  Q отменить и выйти"
        } else {
            " Tab панель  ↑↓ выбор  ←→ значение  Enter открыть/изменить  R рендер  P плеер  X стоп  Q выход"
        };
        frame.render_widget(
            Paragraph::new(hint)
                .style(Style::default().fg(ACCENT))
                .wrap(Wrap { trim: true }),
            sections[3],
        );
        if let Some(edit) = &self.edit {
            let width = area.width.saturating_sub(8).min(100);
            let popup = Rect::new((area.width - width) / 2, area.height / 2 - 3, width, 6);
            frame.render_widget(Clear, popup);
            let block = Block::bordered()
                .title(format!(" {} ", FIELD_NAMES[self.field]))
                .border_style(Style::default().fg(ACCENT))
                .style(Style::default().bg(BG));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);
            let line_width = Line::from(edit.as_str()).width();
            let scroll = line_width.saturating_sub(inner.width.saturating_sub(1) as usize);
            frame.render_widget(
                Paragraph::new(edit.as_str()).scroll((0, scroll.min(u16::MAX as usize) as u16)),
                Rect { height: 1, ..inner },
            );
            frame.render_widget(
                Paragraph::new("Enter — сохранить  Esc — отменить  Ctrl+U — очистить")
                    .style(Style::default().fg(MUTED))
                    .wrap(Wrap { trim: true }),
                Rect {
                    y: inner.y + 2,
                    height: 2,
                    ..inner
                },
            );
            frame.set_cursor_position((
                inner.x + (line_width - scroll).min(inner.width.saturating_sub(1) as usize) as u16,
                inner.y,
            ));
        }
    }

    fn draw_browser(&mut self, frame: &mut Frame, area: Rect) {
        let entries = self.entries.iter().map(|entry| {
            ListItem::new(format!(
                "{} {}",
                if entry.directory { "▸" } else { " " },
                entry.label
            ))
            .style(Style::default().fg(if entry.directory {
                Color::LightBlue
            } else {
                Color::White
            }))
        });
        frame.render_stateful_widget(
            List::new(entries)
                .block(
                    Block::bordered()
                        .title(format!(" Файлы · {} ", self.directory.display()))
                        .border_style(Style::default().fg(if self.settings_focus {
                            MUTED
                        } else {
                            ACCENT
                        })),
                )
                .highlight_style(
                    Style::default()
                        .bg(Color::Rgb(36, 61, 62))
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("› "),
            area,
            &mut self.selection,
        );
    }

    fn draw_settings(&self, frame: &mut Frame, area: Rect) {
        let rows = FIELD_NAMES.iter().enumerate().map(|(i, label)| {
            ListItem::new(Line::from(vec![
                Span::styled(format!("{label:<22} "), Style::default().fg(MUTED)),
                Span::raw(self.value(i)),
            ]))
        });
        let mut state =
            ListState::default().with_selected(self.settings_focus.then_some(self.field));
        frame.render_stateful_widget(
            List::new(rows)
                .block(Block::bordered().title(" Настройки ").border_style(
                    Style::default().fg(if self.settings_focus { ACCENT } else { MUTED }),
                ))
                .highlight_style(Style::default().bg(Color::Rgb(36, 61, 62)))
                .highlight_symbol("› "),
            area,
            &mut state,
        );
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.stop_player();
    }
}

fn read_directory(path: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in
        fs::read_dir(path).with_context(|| format!("Не удалось открыть {}", path.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let directory = path.is_dir();
        let extension = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        if directory
            || (path.is_file()
                && matches!(
                    extension.as_str(),
                    "mp4"
                        | "mkv"
                        | "webm"
                        | "mov"
                        | "avi"
                        | "m4v"
                        | "gif"
                        | "ts"
                        | "m2ts"
                        | "mpeg"
                        | "mpg"
                        | "ogv"
                        | "flv"
                        | "wmv"
                ))
        {
            entries.push(Entry {
                label: entry.file_name().to_string_lossy().into_owned(),
                path,
                directory,
            });
        }
    }
    entries.sort_by_key(|e| (!e.directory, e.label.to_lowercase()));
    if let Some(parent) = path.parent() {
        entries.insert(
            0,
            Entry {
                path: parent.to_path_buf(),
                label: "..".into(),
                directory: true,
            },
        );
    }
    Ok(entries)
}

fn on_off(value: bool) -> &'static str {
    if value { "вкл" } else { "выкл" }
}

fn command_key(key: KeyCode) -> KeyCode {
    match key {
        KeyCode::Char(c) => KeyCode::Char(match c.to_ascii_lowercase() {
            'й' | 'Й' => 'q',
            'к' | 'К' => 'r',
            'з' | 'З' => 'p',
            'ч' | 'Ч' => 'x',
            'р' | 'Р' => 'h',
            'о' | 'О' => 'j',
            'л' | 'Л' => 'k',
            other => other,
        }),
        other => other,
    }
}

fn clean_line(line: &str) -> String {
    let mut result = String::new();
    let mut escape = false;
    for c in line.chars() {
        if c == '\x1b' {
            escape = true;
            continue;
        }
        if escape {
            if c.is_ascii_alphabetic() {
                escape = false;
            }
            continue;
        }
        if !c.is_control() {
            result.push(c);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use ratatui::{Terminal, backend::TestBackend};

    fn panel() -> Panel {
        Panel::new(Options::parse_from(["ascii_player", "--tui"])).unwrap()
    }

    #[test]
    fn numeric_settings_reject_non_finite_and_keep_previous_value() {
        let mut p = panel();
        p.field = 4;
        assert!(p.set_value("NaN").is_err());
        assert!(p.set_value("1.5").is_err());
        p.set_value("0,35").unwrap();
        assert_eq!(p.options.glow, 0.35);
        p.field = 1;
        assert!(p.set_value("0").is_err());
        assert_eq!(p.options.cell_width, 9);
    }

    #[test]
    fn shortcuts_work_with_russian_layout_and_uppercase() {
        assert_eq!(command_key(KeyCode::Char('R')), KeyCode::Char('r'));
        assert_eq!(command_key(KeyCode::Char('к')), KeyCode::Char('r'));
        assert_eq!(command_key(KeyCode::Char('Й')), KeyCode::Char('q'));
    }

    #[test]
    fn edit_escape_and_unicode_backspace_do_not_modify_settings() {
        let mut p = panel();
        p.field = 0;
        p.edit = Some("тест.mp4".into());
        p.edit_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(p.edit.as_deref(), Some("тест.mp"));
        p.edit_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(p.edit.is_none());
        assert!(p.options.output.is_none());
    }

    #[test]
    fn terminal_layout_handles_resize_and_editor() {
        let mut p = panel();
        for (width, height) in [(120, 35), (60, 22), (20, 8)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| p.draw(frame)).unwrap();
            p.settings_focus = true;
            terminal.draw(|frame| p.draw(frame)).unwrap();
            p.edit = Some("новое видео.mp4".into());
            terminal.draw(|frame| p.draw(frame)).unwrap();
            p.edit = None;
        }
    }
}
