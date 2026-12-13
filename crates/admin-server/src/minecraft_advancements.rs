//! Подсчёт завершённых достижений из сохранения игрока.

use russh_sftp::{client::SftpSession, protocol::StatusCode};
use serde_json::Value;
use tokio::io::AsyncReadExt;

const MAX_PROGRESS_BYTES: u64 = 8 * 1024 * 1024;

/// `file_name` — проверенное имя файла статистики `<uuid>.json`.
pub(crate) async fn read_completed_count(
    sftp: &SftpSession,
    stats_path: &str,
    file_name: &str,
) -> Result<Option<i64>, String> {
    let path = progress_path(stats_path, file_name)?;
    let file = match sftp.open(path.as_str()).await {
        Ok(file) => file,
        Err(russh_sftp::client::error::Error::Status(status))
            if status.status_code == StatusCode::NoSuchFile =>
        {
            return Ok(None);
        }
        Err(error) => return Err(format!("открытие {path}: {error}")),
    };
    let mut bytes = Vec::new();
    file.take(MAX_PROGRESS_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| format!("чтение {path}: {error}"))?;
    if bytes.len() as u64 > MAX_PROGRESS_BYTES {
        return Err(format!("файл {path} превышает допустимый размер"));
    }
    tokio::task::spawn_blocking(move || {
        count_completed(&bytes)
            .map(Some)
            .map_err(|error| format!("разбор {path}: {error}"))
    })
    .await
    .map_err(|error| format!("задача разбора достижений: {error}"))?
}

fn progress_path(stats_path: &str, file_name: &str) -> Result<String, String> {
    let stats_path = stats_path.trim_end_matches('/');
    let prefix = if stats_path == "stats" {
        ""
    } else {
        stats_path
            .strip_suffix("stats")
            .filter(|prefix| prefix.ends_with('/'))
            .ok_or_else(|| "sftpStatsPath должен указывать на папку stats".to_string())?
    };
    Ok(format!("{prefix}advancements/{file_name}"))
}

fn count_completed(bytes: &[u8]) -> Result<i64, serde_json::Error> {
    let entries: serde_json::Map<String, Value> = serde_json::from_slice(bytes)?;
    Ok(entries
        .iter()
        .filter(|(id, progress)| {
            id.split_once(':')
                .is_some_and(|(_, path)| !path.starts_with("recipes/"))
                && progress.get("done").and_then(Value::as_bool) == Some(true)
        })
        .count() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_a_sibling_of_stats_in_both_world_layouts() {
        for (stats, expected) in [
            ("stats", "advancements/player.json"),
            ("/stats", "/advancements/player.json"),
            ("/world/stats", "/world/advancements/player.json"),
            (
                "/world/players/stats/",
                "/world/players/advancements/player.json",
            ),
        ] {
            assert_eq!(progress_path(stats, "player.json").unwrap(), expected);
        }
        assert!(progress_path("/world/backups", "player.json").is_err());
    }

    #[test]
    fn counts_only_completed_non_recipe_advancements() {
        assert_eq!(
            count_completed(
                br#"{
            "DataVersion": 1,
            "minecraft:story/mine_stone": {"done": true},
            "blazeandcave:biomes/cold_feet": {"done": true},
            "mod:progression/root": {"done": true},
            "minecraft:recipes/decorations/crafting_table": {"done": true},
            "mod:recipes/something": {"done": true},
            "minecraft:adventure/kill_all_mobs": {"done": false},
            "mod:started": {"criteria": {"a": "timestamp"}}
        }"#
            )
            .unwrap(),
            3
        );
        assert_eq!(count_completed(br#"{"DataVersion": 1}"#).unwrap(), 0);
        assert!(count_completed(b"{").is_err());
        assert!(count_completed(b"[]").is_err());
    }
}
