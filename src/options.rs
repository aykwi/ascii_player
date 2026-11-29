use std::path::PathBuf;

use clap::Parser;

/// Цветное АСКИ-видео со свечением: подготовка, сохранение в MP4 и воспроизведение.
#[derive(Parser, Debug, Clone)]
#[command(
    version,
    about,
    display_name = "АСКИ-плеер",
    override_usage = "ascii_player [ПАРАМЕТРЫ] [ВИДЕО]",
    help_template = "{about-with-newline}\nИспользование: {usage}\n\n{all-args}",
    next_help_heading = "Параметры",
    disable_help_flag = true,
    disable_version_flag = true
)]
pub struct Options {
    /// Исходное видео. Без файла откроется терминальный интерфейс.
    #[arg(
        default_value = "",
        hide_default_value = true,
        value_name = "ВИДЕО",
        help_heading = "Видео",
        value_parser = input_path
    )]
    pub input: PathBuf,

    /// Открыть терминальный интерфейс; можно сразу указать видео.
    #[arg(long)]
    pub tui: bool,

    /// Проверить наличие библиотек, программ FFmpeg и кодировщика H.264.
    #[arg(long)]
    pub check: bool,

    /// Использовать программный графический адаптер вместо видеокарты.
    #[arg(long)]
    pub software_renderer: bool,

    /// Внутренний протокол прогресса и управления терминальным интерфейсом.
    #[arg(long, hide = true)]
    pub progress_json: bool,

    /// Выходной MP4. По умолчанию — <имя>.ascii.mp4 рядом с исходником.
    #[arg(short, long, value_name = "ФАЙЛ")]
    pub output: Option<PathBuf>,

    /// Ширина ячейки: 2–256 пикселей, по умолчанию 9.
    #[arg(long, default_value_t = 9, hide_default_value = true, value_name = "ПИКСЕЛИ", value_parser = clap::value_parser!(u32).range(2..=256))]
    pub cell_width: u32,

    /// Высота ячейки: 2–256 пикселей, по умолчанию 12.
    #[arg(long, default_value_t = 12, hide_default_value = true, value_name = "ПИКСЕЛИ", value_parser = clap::value_parser!(u32).range(2..=256))]
    pub cell_height: u32,

    /// Размер шрифта в пикселях, по умолчанию 16. Вписывается в ячейку.
    #[arg(
        long,
        default_value_t = 16.0,
        hide_default_value = true,
        value_name = "РАЗМЕР"
    )]
    pub font_size: f32,

    /// Интенсивность свечения: 0–1, по умолчанию 0.2. Ноль отключает эффект.
    #[arg(
        long,
        default_value_t = 0.2,
        hide_default_value = true,
        value_name = "ЧИСЛО"
    )]
    pub glow: f32,

    /// Яркость символов до свечения: до 16, по умолчанию 1.5.
    #[arg(
        long,
        default_value_t = 1.5,
        hide_default_value = true,
        value_name = "ЧИСЛО"
    )]
    pub exposure: f32,

    /// Качество H.264: 0–51, по умолчанию 16. Меньше — лучше и больше файл.
    #[arg(long, default_value_t = 16, hide_default_value = true, value_name = "КАЧЕСТВО", value_parser = clap::value_parser!(u8).range(0..=51))]
    pub crf: u8,

    /// Полное цветовое разрешение 4:4:4; поддерживается не всеми плеерами.
    #[arg(long)]
    pub chroma444: bool,

    /// Только сохранить результат, без запуска плеера.
    #[arg(long)]
    pub no_play: bool,

    /// Готовить видео без окна прогресса. Видеокарта по-прежнему нужна.
    #[arg(long)]
    pub headless: bool,

    /// Разрешить замену существующего выходного файла.
    #[arg(long)]
    pub overwrite: bool,

    /// Показать справку.
    #[arg(short = 'h', long, action = clap::ArgAction::Help)]
    pub help: Option<bool>,

    /// Показать версию.
    #[arg(short = 'V', long, action = clap::ArgAction::Version)]
    pub version: Option<bool>,
}

fn input_path(value: &str) -> Result<PathBuf, std::convert::Infallible> {
    Ok(PathBuf::from(value))
}

impl Options {
    pub fn parse_localized() -> Self {
        match Self::try_parse() {
            Ok(options) => options,
            Err(error) => {
                use clap::error::{ContextKind, ErrorKind};
                if matches!(
                    error.kind(),
                    ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
                ) {
                    error.exit();
                }
                let argument = error
                    .get(ContextKind::InvalidArg)
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let message = match error.kind() {
                    ErrorKind::UnknownArgument => format!("Неизвестный параметр: {argument}"),
                    ErrorKind::InvalidValue | ErrorKind::ValueValidation => format!(
                        "Недопустимое значение параметра {argument}. Проверь диапазон в справке."
                    ),
                    ErrorKind::TooFewValues | ErrorKind::MissingRequiredArgument => {
                        "Не указано обязательное значение параметра.".into()
                    }
                    _ => "Не удалось разобрать параметры запуска.".into(),
                };
                eprintln!("Ошибка: {message}\nСправка: ascii_player --help");
                std::process::exit(2);
            }
        }
    }
    pub fn output_path(&self) -> PathBuf {
        self.output.clone().unwrap_or_else(|| {
            let stem = self.input.file_stem().unwrap_or_default().to_string_lossy();
            self.input.with_file_name(format!("{stem}.ascii.mp4"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn help_and_optional_input_are_localized() {
        let help = Options::command().render_help().to_string();
        assert!(help.contains("Использование:"));
        assert!(help.contains("Параметры:"));
        for english in ["Usage:", "Options:", "Arguments:", "default:"] {
            assert!(!help.contains(english));
        }
        assert!(
            Options::try_parse_from(["ascii_player"])
                .unwrap()
                .input
                .as_os_str()
                .is_empty()
        );
    }
}
