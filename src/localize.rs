//! Читаемые сообщения для интерфейса без англоязычных цепочек ошибок библиотек.
use std::io;

pub fn message(error: &anyhow::Error) -> String {
    let outer = error.to_string();
    if outer
        .chars()
        .any(|c| ('\u{0400}'..='\u{04ff}').contains(&c))
    {
        return outer;
    }
    if let Some(error) = error.downcast_ref::<io::Error>() {
        return match error.kind() {
            io::ErrorKind::NotFound => "Файл или необходимая программа не найдены.",
            io::ErrorKind::PermissionDenied => {
                "Недостаточно прав для доступа к файлу или устройству."
            }
            io::ErrorKind::AlreadyExists => "Выходной файл уже существует.",
            io::ErrorKind::BrokenPipe => "Соединение с процессом рендера прервано.",
            io::ErrorKind::InvalidData => "Получены некорректные данные.",
            io::ErrorKind::OutOfMemory => "Недостаточно оперативной памяти.",
            _ => "Ошибка чтения, записи или запуска процесса.",
        }
        .into();
    }
    if let Some(error) = error.downcast_ref::<ffmpeg_next::Error>() {
        return match error {
            ffmpeg_next::Error::StreamNotFound => "В файле нет подходящей видеодорожки.",
            ffmpeg_next::Error::DecoderNotFound => "Не найден декодер этого видеоформата.",
            ffmpeg_next::Error::EncoderNotFound => "Не найден кодировщик видео.",
            ffmpeg_next::Error::InvalidData => {
                "Медиафайл повреждён или имеет неподдерживаемый формат."
            }
            _ => "Не удалось обработать видеоданные.",
        }
        .into();
    }
    "Не удалось выполнить операцию. Проверь файл, параметры и доступное место на диске.".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ab_glyph::{Font, FontArc};

    #[test]
    fn native_errors_have_russian_user_messages() {
        let error = anyhow::Error::from(ffmpeg_next::Error::InvalidData);
        assert!(message(&error).contains("повреждён"));
        assert!(!message(&error).contains("Invalid"));
        let error = anyhow::Error::from(io::Error::from(io::ErrorKind::NotFound));
        assert!(message(&error).contains("не найдены"));
    }

    #[test]
    fn embedded_ui_font_contains_russian_letters() {
        let font =
            FontArc::try_from_slice(include_bytes!("../assets/fonts/NotoSansMono-Regular.ttf"))
                .unwrap();
        for letter in "АБВЖЯабвжяЁё".chars() {
            assert_ne!(font.glyph_id(letter).0, 0);
        }
    }
}
