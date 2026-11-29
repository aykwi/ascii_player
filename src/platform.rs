//! Поиск программ из переносимого архива и домашней папки на обеих ОС.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};

pub fn tool(name: &str) -> Result<Command> {
    let executable = std::env::current_exe().context("Не удалось определить папку программы")?;
    let directory = executable
        .parent()
        .context("Не удалось определить папку программы")?;
    Ok(Command::new(tool_path(
        directory,
        name,
        std::env::var_os("ASCII_PLAYER_FFMPEG_DIR").as_deref(),
    )?))
}

fn tool_path(
    directory: &Path,
    name: &str,
    override_dir: Option<&std::ffi::OsStr>,
) -> Result<PathBuf> {
    let filename = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    if let Some(path) = override_dir.filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path).join(&filename);
        ensure!(
            path.is_file(),
            "Не найдена программа из ASCII_PLAYER_FFMPEG_DIR: {}",
            path.display()
        );
        return Ok(path);
    }
    for path in [
        directory.join(&filename),
        directory.join("bin").join(&filename),
    ] {
        if path.is_file() {
            return Ok(path);
        }
    }
    Ok(PathBuf::from(filename))
}

pub fn home_dir() -> Option<PathBuf> {
    home_from_vars(cfg!(windows), |key| {
        std::env::var_os(key).filter(|v| !v.is_empty())
    })
}

fn home_from_vars(windows: bool, mut get: impl FnMut(&str) -> Option<OsString>) -> Option<PathBuf> {
    if windows {
        if let Some(path) = get("USERPROFILE") {
            return Some(path.into());
        }
        if let (Some(mut drive), Some(path)) = (get("HOMEDRIVE"), get("HOMEPATH")) {
            drive.push(path);
            return Some(drive.into());
        }
    }
    get("HOME").map(PathBuf::from)
}

pub fn expand_home(value: &str) -> PathBuf {
    if value == "~" {
        return home_dir().unwrap_or_else(|| value.into());
    }
    let suffix = value.strip_prefix("~/").or_else(|| {
        if cfg!(windows) {
            value.strip_prefix("~\\")
        } else {
            None
        }
    });
    if let Some(rest) = suffix
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    value.into()
}

pub fn check_dependencies() -> Result<()> {
    ffmpeg_next::init().context("Не удалось загрузить библиотеки FFmpeg")?;
    ensure!(
        ffmpeg_next::encoder::find_by_name("libx264").is_some(),
        "В библиотеках FFmpeg нет кодировщика libx264"
    );
    for name in ["ffmpeg", "ffprobe", "ffplay"] {
        let output = tool(name)?
            .arg("-version")
            .output()
            .with_context(|| format!("Не удалось запустить {name}. Проверь состав архива"))?;
        ensure!(
            output.status.success(),
            "Проверка {name} завершилась ошибкой"
        );
        println!("{name}: работает");
    }
    println!("Кодировщик H.264: доступен\nПроверка зависимостей успешно завершена.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_tools_take_precedence_and_explicit_override_is_checked() {
        let dir = tempfile::tempdir().unwrap();
        let filename = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
        std::fs::create_dir(dir.path().join("bin")).unwrap();
        std::fs::write(dir.path().join("bin").join(&filename), b"tool").unwrap();
        assert_eq!(
            tool_path(dir.path(), "ffmpeg", None).unwrap(),
            dir.path().join("bin").join(&filename)
        );
        std::fs::write(dir.path().join(&filename), b"tool").unwrap();
        assert_eq!(
            tool_path(dir.path(), "ffmpeg", None).unwrap(),
            dir.path().join(&filename)
        );
        assert!(tool_path(dir.path(), "missing", Some(dir.path().as_os_str())).is_err());
    }

    #[test]
    fn home_directory_uses_windows_profile_before_unix_home() {
        let vars = |key: &str| match key {
            "USERPROFILE" => Some(OsString::from("C:\\Users\\Тест")),
            "HOME" => Some(OsString::from("/home/test")),
            _ => None,
        };
        assert_eq!(
            home_from_vars(true, vars).unwrap(),
            PathBuf::from("C:\\Users\\Тест")
        );
        assert_eq!(
            home_from_vars(false, vars).unwrap(),
            PathBuf::from("/home/test")
        );
        let fallback = |key: &str| match key {
            "HOMEDRIVE" => Some(OsString::from("D:")),
            "HOMEPATH" => Some(OsString::from("\\Пользователи\\Тест")),
            _ => None,
        };
        assert_eq!(
            home_from_vars(true, fallback).unwrap(),
            PathBuf::from("D:\\Пользователи\\Тест")
        );
    }
}
