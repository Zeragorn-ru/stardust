//! Подсчёт завершённых сверхвызовов из сохранения игрока.

use russh_sftp::{client::SftpSession, protocol::StatusCode};
use serde_json::Value;
use tokio::io::AsyncReadExt;

const MAX_PROGRESS_BYTES: u64 = 8 * 1024 * 1024;

// Категория tier:"super_challenge" из функций наград BlazeandCave (Fabric 26.2).
// Ветка challenges/ содержит также корень (tier:"task"), а один сверхвызов
// использует ванильный ID. Скрытый Farlander (tier:"hidden") включён в
// требования корня «Super Challenges» и учитывается как сверхвызов, хотя в
// моде и не имеет tier:"super_challenge". Поэтому проверяем точный список ID.
pub(crate) const SUPER_CHALLENGES: &[&str] = &[
    "blazeandcave:challenges/a_million_blocks_away",
    "blazeandcave:challenges/abyss_lord",
    "blazeandcave:challenges/ad_astra",
    "blazeandcave:challenges/all_the_blocks",
    "blazeandcave:challenges/all_the_items",
    "blazeandcave:challenges/at_the_rim_of_the_sky",
    "blazeandcave:challenges/biological_warfare",
    "blazeandcave:challenges/constellation",
    "blazeandcave:challenges/creepergeddon",
    "blazeandcave:challenges/death_from_all",
    "blazeandcave:challenges/dragon_army",
    "blazeandcave:challenges/dragon_vs_dragon_ii_electric_boogaloo",
    "blazeandcave:challenges/dragon_vs_wither_the_pre_sequel",
    "blazeandcave:challenges/endergeddon",
    "blazeandcave:challenges/explorer_of_worlds",
    "blazeandcave:challenges/farlander",
    "blazeandcave:challenges/global_vaccination",
    "blazeandcave:challenges/hearts_of_the_stack",
    "blazeandcave:challenges/highway_to_hell",
    "blazeandcave:challenges/i_am_loot",
    "blazeandcave:challenges/im_in_space",
    "blazeandcave:challenges/immortal",
    "blazeandcave:challenges/lets_take_it_up_a_notch",
    "blazeandcave:challenges/nuclear_fusion",
    "blazeandcave:challenges/overwarden",
    "blazeandcave:challenges/poglin",
    "blazeandcave:challenges/potion_master",
    "blazeandcave:challenges/riddle_me_this",
    "blazeandcave:challenges/rise_of_the_skeletons",
    "blazeandcave:challenges/stack_all_the_blocks",
    "blazeandcave:challenges/stack_all_the_items",
    "blazeandcave:challenges/stockbroker",
    "blazeandcave:challenges/telescopic",
    "blazeandcave:challenges/the_devils_distance",
    "blazeandcave:challenges/the_perfect_run",
    "blazeandcave:challenges/the_world_is_ending",
    "blazeandcave:challenges/ultimate_enchanter",
    "blazeandcave:challenges/warlock",
    "blazeandcave:challenges/were_in_the_endgame_now",
    "blazeandcave:challenges/zombie_apocalypse",
    "minecraft:nether/all_effects",
];

/// `file_name` — проверенное имя файла статистики `<uuid>.json`.
/// Возвращает количество завершённых сверхвызовов и список их ID (в порядке
/// `SUPER_CHALLENGES` — он же порядок отображения в лидерборде).
pub(crate) async fn read_super_challenges(
    sftp: &SftpSession,
    stats_path: &str,
    file_name: &str,
) -> Result<Option<(i64, Vec<String>)>, String> {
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
        collect_super_challenges(&bytes)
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

fn collect_super_challenges(bytes: &[u8]) -> Result<(i64, Vec<String>), serde_json::Error> {
    let entries: serde_json::Map<String, Value> = serde_json::from_slice(bytes)?;
    let completed: Vec<String> = SUPER_CHALLENGES
        .iter()
        .filter(|&&id| {
            entries
                .get(id)
                .and_then(|progress| progress.get("done"))
                .and_then(Value::as_bool)
                == Some(true)
        })
        .map(|&id| id.to_string())
        .collect();
    Ok((completed.len() as i64, completed))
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
    fn collects_only_completed_super_challenges() {
        let (count, ids) = collect_super_challenges(
            br#"{
            "DataVersion": 1,
            "blazeandcave:challenges/immortal": {"done": true},
            "minecraft:nether/all_effects": {"done": true},
            "blazeandcave:challenges/root": {"done": true},
            "blazeandcave:challenges/farlander": {"done": true},
            "blazeandcave:challenges/other": {"done": true},
            "blazeandcave:building/insomniac": {"done": true},
            "minecraft:recipes/decorations/crafting_table": {"done": true},
            "blazeandcave:challenges/warlock": {"done": false}
        }"#,
        )
        .unwrap();
        // Порядок — как в SUPER_CHALLENGES, а не порядок файла.
        assert_eq!(
            ids,
            vec![
                "blazeandcave:challenges/farlander".to_string(),
                "blazeandcave:challenges/immortal".to_string(),
                "minecraft:nether/all_effects".to_string()
            ]
        );
        assert_eq!(count, 3);
        let (empty_count, empty_ids) = collect_super_challenges(br#"{"DataVersion": 1}"#).unwrap();
        assert_eq!(empty_count, 0);
        assert!(empty_ids.is_empty());
        assert!(collect_super_challenges(b"{").is_err());
        assert!(collect_super_challenges(b"[]").is_err());
    }
}
