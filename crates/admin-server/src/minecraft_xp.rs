//! Чтение уровня опыта из последнего сохранения игрока на сервере Minecraft.

use flate2::bufread::GzDecoder;
use russh_sftp::{client::SftpSession, protocol::StatusCode};
use std::io::{self, Read};
use tokio::io::AsyncReadExt;

const MAX_COMPRESSED_BYTES: usize = 2 * 1024 * 1024;
const MAX_NBT_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 128;

/// Читает `<uuid>.dat` рядом с настроенной папкой статистики.
/// `Ok(None)` — файла ещё нет; в сохранении без `XpLevel` Minecraft использует 0.
/// Принимает UUID с дефисами и компактный UUID из стора. `.dat_old` не читается:
/// это резервная копия, а не текущий снимок.
pub(crate) async fn read_xp_level(
    sftp: &SftpSession,
    stats_path: &str,
    uuid: &str,
) -> Result<Option<i32>, String> {
    let path = player_data_path(stats_path, uuid)?;
    let file = match sftp.open(path.as_str()).await {
        Ok(file) => file,
        Err(russh_sftp::client::error::Error::Status(status))
            if status.status_code == StatusCode::NoSuchFile =>
        {
            return Ok(None);
        }
        Err(err) => return Err(format!("открытие {path}: {err}")),
    };
    let mut compressed = Vec::new();
    file.take(MAX_COMPRESSED_BYTES as u64 + 1)
        .read_to_end(&mut compressed)
        .await
        .map_err(|err| format!("чтение {path}: {err}"))?;

    tokio::task::spawn_blocking(move || {
        parse_xp_level(&compressed)
            .map(Some)
            .map_err(|err| format!("разбор {path}: {err}"))
    })
    .await
    .map_err(|err| format!("задача разбора данных игрока: {err}"))?
}

fn player_data_path(stats_path: &str, uuid: &str) -> Result<String, String> {
    let mut compact = String::with_capacity(32);
    let hyphenated = uuid.len() == 36;
    if !hyphenated && uuid.len() != 32 {
        return Err("некорректный UUID игрока".into());
    }
    for (idx, byte) in uuid.bytes().enumerate() {
        if hyphenated && matches!(idx, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return Err("некорректный UUID игрока".into());
            }
        } else if byte.is_ascii_hexdigit() {
            compact.push(char::from(byte.to_ascii_lowercase()));
        } else {
            return Err("некорректный UUID игрока".into());
        }
    }
    let uuid = format!(
        "{}-{}-{}-{}-{}",
        &compact[..8],
        &compact[8..12],
        &compact[12..16],
        &compact[16..20],
        &compact[20..]
    );

    // Удалённые пути всегда POSIX; сохраняем абсолютность и относительность пути.
    let stats_path = stats_path.trim_end_matches('/');
    let parent = if stats_path == "stats" {
        ""
    } else {
        stats_path
            .strip_suffix("stats")
            .filter(|prefix| prefix.ends_with('/'))
            .ok_or_else(|| "sftpStatsPath должен указывать на папку stats".to_string())?
    };
    let folder = if parent.trim_end_matches('/').rsplit('/').next() == Some("players") {
        "data" // 26.2: players/stats → players/data
    } else {
        "playerdata" // старый формат: stats → playerdata
    };
    Ok(format!("{parent}{folder}/{uuid}.dat"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn parse_xp_level(compressed: &[u8]) -> io::Result<i32> {
    if compressed.len() > MAX_COMPRESSED_BYTES {
        return Err(invalid("слишком большой gzip-файл игрока"));
    }
    let mut gzip = GzDecoder::new(compressed);
    let mut nbt = Vec::new();
    (&mut gzip)
        .take(MAX_NBT_BYTES as u64 + 1)
        .read_to_end(&mut nbt)?;
    if nbt.len() > MAX_NBT_BYTES {
        return Err(invalid("слишком большой распакованный NBT"));
    }
    if !gzip.into_inner().is_empty() {
        return Err(invalid("лишние данные после gzip"));
    }

    let mut nbt = nbt.as_slice();
    if read_byte(&mut nbt)? != 10 {
        return Err(invalid("корень NBT не является TAG_Compound"));
    }
    read_string(&mut nbt)?; // Имя корневого тега.
    let mut level = None;
    loop {
        let tag = read_byte(&mut nbt)?;
        if tag == 0 {
            break;
        }
        if read_string(&mut nbt)? == b"XpLevel" {
            if tag != 3 || level.is_some() {
                return Err(invalid("некорректный тег XpLevel"));
            }
            level = Some(read_int(&mut nbt)?);
        } else {
            skip_payload(&mut nbt, tag, 1)?;
        }
    }
    if !nbt.is_empty() {
        return Err(invalid("лишние данные после корневого тега NBT"));
    }
    Ok(level.unwrap_or(0))
}

fn take<'a>(nbt: &mut &'a [u8], len: usize) -> io::Result<&'a [u8]> {
    let (bytes, rest) = nbt
        .split_at_checked(len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "неполный NBT"))?;
    *nbt = rest;
    Ok(bytes)
}

fn read_byte(nbt: &mut &[u8]) -> io::Result<u8> {
    Ok(take(nbt, 1)?[0])
}

fn read_int(nbt: &mut &[u8]) -> io::Result<i32> {
    Ok(i32::from_be_bytes(take(nbt, 4)?.try_into().unwrap()))
}

fn read_string<'a>(nbt: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    // NBT использует modified UTF-8; для ASCII-имени XpLevel декодирование не нужно.
    let len = u16::from_be_bytes(take(nbt, 2)?.try_into().unwrap());
    take(nbt, usize::from(len))
}

fn read_count(nbt: &mut &[u8]) -> io::Result<usize> {
    usize::try_from(read_int(nbt)?).map_err(|_| invalid("отрицательная длина в NBT"))
}

// Остальные теги не материализуем: пропускаем их, проверяя границы и глубину.
fn skip_payload(nbt: &mut &[u8], tag: u8, depth: usize) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(invalid("слишком глубокая вложенность NBT"));
    }
    let len = match tag {
        1 => 1,
        2 => 2,
        3 | 5 => 4,
        4 | 6 => 8,
        7 | 11 | 12 => {
            let width = match tag {
                7 => 1,
                11 => 4,
                _ => 8,
            };
            read_count(nbt)?
                .checked_mul(width)
                .ok_or_else(|| invalid("слишком длинный массив NBT"))?
        }
        8 => {
            read_string(nbt)?;
            return Ok(());
        }
        9 => {
            let element = read_byte(nbt)?;
            let count = read_count(nbt)?;
            // Каждый элемент, кроме TAG_End (допустим только в пустом списке), занимает ≥ 1 байта.
            if element > 12 || (element == 0 && count != 0) || count > nbt.len() {
                return Err(invalid("некорректный список NBT"));
            }
            for _ in 0..count {
                skip_payload(nbt, element, depth + 1)?;
            }
            return Ok(());
        }
        10 => {
            loop {
                let tag = read_byte(nbt)?;
                if tag == 0 {
                    break;
                }
                read_string(nbt)?;
                skip_payload(nbt, tag, depth + 1)?;
            }
            return Ok(());
        }
        _ => return Err(invalid("неизвестный тип тега NBT")),
    };
    take(nbt, len)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    fn gzip(nbt: &[u8]) -> Vec<u8> {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(nbt).unwrap();
        gzip.finish().unwrap()
    }

    #[test]
    fn resolves_both_layouts() {
        let compact = "ABCDEF0123456789ABCDEF0123456789";
        let uuid = "abcdef01-2345-6789-abcd-ef0123456789";
        for (stats, data) in [
            ("/srv/world/players/stats/", "/srv/world/players/data"),
            ("players/stats", "players/data"),
            ("/srv/world/stats", "/srv/world/playerdata"),
            ("/stats", "/playerdata"),
            ("stats", "playerdata"),
        ] {
            for input in [compact, uuid] {
                assert_eq!(
                    player_data_path(stats, input).unwrap(),
                    format!("{data}/{uuid}.dat")
                );
            }
        }
        assert!(player_data_path("stats", "../../other").is_err());
        assert!(player_data_path("/srv/world", uuid).is_err());
    }

    #[test]
    fn reads_only_root_xp_level() {
        // Вложенный compound внутри списка и строка с именем поля в содержимом.
        let nbt = b"\x0a\x00\x00\x09\x00\x01L\x0a\x00\x00\x00\x01\x03\x00\x07XpLevel\x00\x00\x00\x63\x00\x08\x00\x01S\x00\x07XpLevel\x03\x00\x07XpLevel\x00\x00\x01\x02\x00";
        assert_eq!(parse_xp_level(&gzip(nbt)).unwrap(), 258);
        assert_eq!(parse_xp_level(&gzip(b"\x0a\x00\x00\x00")).unwrap(), 0);
    }

    #[test]
    fn rejects_invalid_nbt() {
        for nbt in [
            b"\x03\x00\x00\x00\x00\x00\x00".as_slice(), // Не compound.
            b"\x0a\x00\x00\x01\x00\x07XpLevel\x01\x00", // Не TAG_Int.
            b"\x0a\x00\x00\x03\x00\x07XpLevel\x00\x00\x00\x01", // Нет TAG_End.
            b"\x0a\x00\x00\x0c\x00\x01A\x7f\xff\xff\xff\x00", // Огромный массив.
            b"\x0a\x00\x00\x09\x00\x01L\x00\x00\x00\x00\x01\x00", // TAG_End в списке.
            b"\x0a\x00\x00\x07\x00\x01A\xff\xff\xff\xff\x00", // Отрицательный размер.
        ] {
            assert!(parse_xp_level(&gzip(nbt)).is_err());
        }
    }

    #[test]
    fn rejects_bad_gzip_and_size_limits() {
        let mut truncated = gzip(b"\x0a\x00\x00\x00");
        truncated.pop();
        assert!(parse_xp_level(&truncated).is_err());
        let mut corrupt_crc = gzip(b"\x0a\x00\x00\x00");
        let crc_start = corrupt_crc.len() - 8;
        corrupt_crc[crc_start] ^= 1;
        assert!(parse_xp_level(&corrupt_crc).is_err());
        assert!(parse_xp_level(&vec![0; MAX_COMPRESSED_BYTES + 1]).is_err());
        let oversized = gzip(&vec![0; MAX_NBT_BYTES + 1]);
        assert!(oversized.len() < MAX_COMPRESSED_BYTES);
        assert!(parse_xp_level(&oversized).is_err());
    }

    #[test]
    fn rejects_deep_nesting() {
        let mut nbt = vec![10, 0, 0];
        for _ in 0..=MAX_DEPTH {
            nbt.extend_from_slice(&[10, 0, 0]);
        }
        nbt.resize(nbt.len() + MAX_DEPTH + 2, 0);
        assert!(parse_xp_level(&gzip(&nbt)).is_err());
    }
}
