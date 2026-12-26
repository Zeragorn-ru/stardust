use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{QueryBuilder, Row};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::{normalize_uuid, Store, StoreError};
use protocol::{ExternalModAllowlistEntry, ExternalModBlockRule, ExternalModPolicy};

pub const SETTING_SERVER_TELEMETRY_TOKEN: &str = "server_telemetry_token";

/// Ключ настройки «режим непослушных игроков» (см. `Store::external_mod_policy`).
/// Значение "1" — включено. Пишется из админки (admin-server).
pub const SETTING_EXTERNAL_PURGE: &str = "external_purge";

/// Порог MSPT для уведомления админу о деградации сервера (default 50).
pub const SETTING_MSPT_ALERT_THRESHOLD: &str = "mspt_alert_threshold";

/// Секунды без телеметрии, после которых сервер считается недоступным (default 300).
pub const SETTING_SERVER_DOWN_AFTER_SECS: &str = "server_down_after_secs";

const MAX_TELEMETRY_24H_ROWS: i64 = 100_000;

/// Сколько попыток AI-анализа образца допускается, пока он не считается
/// окончательно провалившимся ('failed' больше не ретраится).
const EXTERNAL_AI_MAX_ATTEMPTS: i64 = 3;

/// Пауза перед повтором 'failed'-образца (временный сбой провайдера
/// должен пройти, прежде чем имеет смысл стучаться ещё раз).
const EXTERNAL_AI_RETRY_AFTER_SECS: i64 = 6 * 60 * 60;

fn telemetry_limit_query(table: &str, columns: &str) -> String {
    format!(
        "SELECT {columns} FROM {table} WHERE recorded_at >= $1 ORDER BY recorded_at LIMIT {MAX_TELEMETRY_24H_ROWS}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_queries_include_the_row_limit() {
        let samples = telemetry_limit_query(
            "server_telemetry_samples",
            "recorded_at, online_count, players, tps, mspt",
        );
        let events = telemetry_limit_query("server_player_events", "recorded_at, username, event");

        assert!(samples.ends_with("LIMIT 100000"));
        assert!(events.ends_with("LIMIT 100000"));
        assert!(samples.contains("WHERE recorded_at >= $1 ORDER BY recorded_at"));
        assert!(events.contains("WHERE recorded_at >= $1 ORDER BY recorded_at"));
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelemetryHeartbeat {
    pub players: Vec<String>,
    pub tps: f64,
    pub mspt: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetrySample {
    #[serde(rename = "recordedAt")]
    pub recorded_at: String,
    #[serde(rename = "onlineCount")]
    pub online_count: i32,
    pub players: Vec<String>,
    pub tps: f64,
    pub mspt: f64,
}

/// Последняя телеметрия — внутренний тип для мониторинга здоровья
/// сервера (admin-server). Не сериализуется наружу.
#[derive(Debug, Clone)]
pub struct TelemetryLatest {
    pub recorded_at: OffsetDateTime,
    pub online_count: i32,
    pub tps: f64,
    pub mspt: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayerEvent {
    #[serde(rename = "recordedAt")]
    pub recorded_at: String,
    pub username: String,
    pub event: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerLogSummary {
    pub id: i64,
    #[serde(rename = "recordedAt")]
    pub recorded_at: String,
    #[serde(rename = "eventType")]
    pub event_type: String,
    pub username: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerLogEntry {
    pub id: i64,
    #[serde(rename = "recordedAt")]
    pub recorded_at: String,
    #[serde(rename = "eventType")]
    pub event_type: String,
    pub username: Option<String>,
    pub summary: String,
    pub details: serde_json::Value,
    /// Статус AI-анализа: `pending` / `done` / `failed` / `None` (не краш или
    /// анализ выключен).
    #[serde(rename = "aiStatus", skip_serializing_if = "Option::is_none")]
    pub ai_status: Option<String>,
    /// Вердикт AI-анализа (JSONB), если готов.
    #[serde(rename = "aiAnalysis", skip_serializing_if = "Option::is_none")]
    pub ai_analysis: Option<serde_json::Value>,
}

/// Краш, ожидающий AI-анализа. Воркер берёт пачку таких и прогоняет через
/// провайдера; `details` — сырой JSONB журнала (логи, стек, моды).
#[derive(Debug, Clone)]
pub struct PendingCrash {
    pub id: i64,
    pub event_type: String,
    pub username: Option<String>,
    pub summary: String,
    pub details: serde_json::Value,
    /// Версия лаунчера на момент краша (из details).
    pub launcher_version: Option<String>,
    /// SHA-1 кешированного манифеста сборки (из details).
    pub modpack_manifest_sha: Option<String>,
    /// Выборы игрока: опциональные моды «имя: вкл/выкл» (из details).
    pub player_choices: Option<Vec<String>>,
    /// Число прошлых попыток AI-анализа (0 — ещё не падал).
    pub ai_attempts: i64,
}

/// Образец стороннего файла (мод/ресурспак), скачанный от игрока:
/// метаданные без байтов (для списка в админке).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalModFileMeta {
    pub sha256: String,
    /// `mod` | `resourcepack` | `shader`.
    pub kind: String,
    pub filename: String,
    pub size_bytes: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_by: Option<String>,
    pub fetched_at: String,
    pub sample_available: bool,
    /// `pending` / `done` / `failed` / None — AI-проверка ещё не сделана.
    #[serde(rename = "aiStatus", skip_serializing_if = "Option::is_none")]
    pub ai_status: Option<String>,
    /// Вердикт AI-проверки (JSONB), если готов.
    #[serde(rename = "aiVerdict", skip_serializing_if = "Option::is_none")]
    pub ai_verdict: Option<serde_json::Value>,
}

/// Образец на AI-проверку: метаданные + байты (воркер распаковывает
/// манифесты/список файлов и отправляет модели).
#[derive(Debug, Clone)]
pub struct PendingExternalFile {
    pub sha256: String,
    pub kind: String,
    pub filename: String,
    pub bytes: Vec<u8>,
    /// Сколько попыток AI-анализа уже было (из `ai_verdict.attempts` у 'failed';
    /// для новых образцов 0). Воркер ретраит временные сбои до лимита.
    pub ai_attempts: i64,
}

/// Игрок с индивидуальным запретом сторонних файлов (админка).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalPurgePlayer {
    pub uuid: String,
    pub username: String,
    pub created_at: String,
}

impl Store {
    pub async fn is_external_mod_allowed(
        &self,
        mod_id: &str,
        jar_name: &str,
        sha256: &str,
    ) -> Result<bool, StoreError> {
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM external_mod_block_rules
                WHERE ($1 IS NOT NULL AND sha256 = $1)
                   OR ($2 <> '' AND name_substring IS NOT NULL AND position(lower(name_substring) in lower($2)) > 0)
            )",
        )
        .bind(sha256)
        .bind(jar_name)
        .fetch_one(&self.pool)
        .await?;
        if blocked {
            return Ok(false);
        }
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM external_mod_allowlist WHERE mod_id = $1 AND sha256 = $2)",
        )
        .bind(mod_id)
        .bind(sha256)
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn list_external_mod_allowlist(
        &self,
    ) -> Result<Vec<ExternalModAllowlistEntry>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, mod_id, jar_name, sha256, created_at
             FROM external_mod_allowlist ORDER BY mod_id, jar_name, sha256",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| ExternalModAllowlistEntry {
                id: row.get("id"),
                mod_id: row.get("mod_id"),
                jar_name: row.get("jar_name"),
                sha256: row.get("sha256"),
                created_at: format_recorded_at(row.get("created_at")),
            })
            .collect())
    }

    pub async fn add_external_mod_allowlist(
        &self,
        mod_id: &str,
        jar_name: &str,
        sha256: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO external_mod_allowlist (mod_id, jar_name, sha256)
             VALUES ($1, $2, $3) ON CONFLICT (mod_id, sha256) DO UPDATE SET jar_name = EXCLUDED.jar_name",
        )
        .bind(mod_id)
        .bind(jar_name)
        .bind(sha256)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn remove_external_mod_allowlist(&self, id: i64) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM external_mod_allowlist WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn list_external_mod_block_rules(
        &self,
    ) -> Result<Vec<ExternalModBlockRule>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, sha256, name_substring, created_at
             FROM external_mod_block_rules ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| ExternalModBlockRule {
                id: row.get("id"),
                sha256: row.get("sha256"),
                name_substring: row.get("name_substring"),
                created_at: format_recorded_at(row.get("created_at")),
            })
            .collect())
    }

    pub async fn add_external_mod_block_rule(
        &self,
        sha256: Option<&str>,
        name_substring: Option<&str>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO external_mod_block_rules (sha256, name_substring)
             VALUES ($1, $2)",
        )
        .bind(sha256)
        .bind(name_substring)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn remove_external_mod_block_rule(&self, id: i64) -> Result<(), StoreError> {
        let changed = sqlx::query("DELETE FROM external_mod_block_rules WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    pub async fn external_mod_policy(&self) -> Result<ExternalModPolicy, StoreError> {
        Ok(ExternalModPolicy {
            allowlist: self.list_external_mod_allowlist().await?,
            block_rules: self.list_external_mod_block_rules().await?,
        })
    }

    /// Включён ли для игрока индивидуальный запрет сторонних файлов
    /// (режим «непослушных игроков» — теперь per-player, см.
    /// `external_purge_players`).
    pub async fn external_purge_for(&self, uuid: &str) -> Result<bool, StoreError> {
        let known: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM external_purge_players WHERE uuid = $1)",
        )
        .bind(uuid)
        .fetch_one(&self.pool)
        .await?;
        Ok(known)
    }

    /// Список игроков с индивидуальным запретом (для админки).
    pub async fn list_external_purge_players(&self) -> Result<Vec<ExternalPurgePlayer>, StoreError> {
        let rows = sqlx::query_as(
            "SELECT uuid, username, created_at FROM external_purge_players ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(uuid, username, created_at): (String, String, OffsetDateTime)| {
                ExternalPurgePlayer {
                    uuid,
                    username,
                    created_at: format_recorded_at(created_at),
                }
            })
            .collect())
    }

    pub async fn add_external_purge_player(&self, uuid: &str, username: &str) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO external_purge_players (uuid, username) VALUES ($1, $2)
             ON CONFLICT (uuid) DO UPDATE SET username = EXCLUDED.username",
        )
        .bind(uuid)
        .bind(username)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn remove_external_purge_player(&self, uuid: &str) -> Result<bool, StoreError> {
        let deleted = sqlx::query("DELETE FROM external_purge_players WHERE uuid = $1")
            .bind(uuid)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(deleted > 0)
    }

    pub async fn record_telemetry(&self, heartbeat: &TelemetryHeartbeat) -> Result<(), StoreError> {
        let players = serde_json::to_value(&heartbeat.players)
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        let mut tx = self.pool.begin().await?;
        let previous: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT players FROM server_telemetry_samples ORDER BY recorded_at DESC LIMIT 1",
        )
        .fetch_optional(&mut *tx)
        .await?;

        // Keep the original iteration order (including duplicate names), while making
        // membership checks O(1) instead of scanning the other snapshot for every player.
        let mut events: Vec<(String, &'static str)> = Vec::new();
        if let Some(previous) = previous {
            let old: Vec<String> = serde_json::from_value(previous).unwrap_or_default();
            let old_set: HashSet<&str> = old.iter().map(String::as_str).collect();
            let current_set: HashSet<&str> = heartbeat.players.iter().map(String::as_str).collect();
            events.extend(
                heartbeat
                    .players
                    .iter()
                    .filter(|username| !old_set.contains(username.as_str()))
                    .map(|username| (username.clone(), "join")),
            );
            events.extend(
                old.iter()
                    .filter(|username| !current_set.contains(username.as_str()))
                    .map(|username| (username.clone(), "quit")),
            );
        } else {
            events.extend(
                heartbeat
                    .players
                    .iter()
                    .map(|username| (username.clone(), "join")),
            );
        }

        if !events.is_empty() {
            let mut player_events = QueryBuilder::<sqlx::Postgres>::new(
                "INSERT INTO server_player_events (username, event) ",
            );
            player_events.push_values(events.iter(), |mut row, (username, event)| {
                row.push_bind(username).push_bind(event);
            });
            player_events.build().execute(&mut *tx).await?;

            let mut logs = QueryBuilder::<sqlx::Postgres>::new(
                "INSERT INTO server_logs (event_type, username, summary, details) ",
            );
            logs.push_values(events.iter(), |mut row, (username, event)| {
                row.push_bind(event)
                    .push_bind(username)
                    .push_bind(if *event == "join" {
                        "Игрок вошёл на сервер"
                    } else {
                        "Игрок вышел с сервера"
                    })
                    .push_bind(serde_json::json!({}));
            });
            logs.build().execute(&mut *tx).await?;
        }

        sqlx::query(
            "INSERT INTO server_telemetry_samples (online_count, players, tps, mspt)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(heartbeat.players.len() as i32)
        .bind(players)
        .bind(heartbeat.tps.clamp(0.0, 20.0))
        .bind(heartbeat.mspt.max(0.0))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Владелец записи журнала: uuid аккаунта, либо `None`, если запись ни к
    /// кому не привязана (например, старые строки с изменённым ником).
    /// `Err(NotFound)` — записи нет.
    pub async fn server_log_account_uuid(&self, id: i64) -> Result<Option<String>, StoreError> {
        let row: Option<Option<String>> =
            sqlx::query_scalar("SELECT account_uuid FROM server_logs WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        row.ok_or(StoreError::NotFound)
    }

    /// Пишет запись журнала и возвращает её id (нужен auth-server'у, чтобы
    /// отдать его лаунчеру для опроса AI-разбора краша).
    ///
    /// `username` — для отображения в админке, `account_uuid` — ключ владельца.
    /// Привязка к аккаунту обязана идти по uuid: ник изменяем, и после смены
    /// ника запись по нику уже не найти (а после освобождения ника на неё
    /// наткнулся бы новый владелец).
    pub async fn record_server_log(
        &self,
        event_type: &str,
        username: Option<&str>,
        account_uuid: Option<&str>,
        summary: &str,
        details: serde_json::Value,
    ) -> Result<i64, StoreError> {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO server_logs (event_type, username, account_uuid, summary, details)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(event_type)
        .bind(username)
        .bind(account_uuid)
        .bind(summary)
        .bind(details)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// Возвращает ID записи и признак первой доставки. Уникальный индекс
    /// защищает и от одновременных повторов одного отчёта.
    pub async fn record_client_crash(
        &self,
        username: &str,
        account_uuid: &str,
        summary: &str,
        details: serde_json::Value,
        submission_id: Option<&str>,
    ) -> Result<(i64, bool), StoreError> {
        let inserted = sqlx::query_scalar::<_, i64>(
            "INSERT INTO server_logs (event_type, username, account_uuid, summary, details, crash_submission_id)
             VALUES ('client_crash', $1, $2, $3, $4, $5)
             ON CONFLICT (account_uuid, crash_submission_id) WHERE crash_submission_id IS NOT NULL
             DO NOTHING RETURNING id",
        )
        .bind(username)
        .bind(account_uuid)
        .bind(summary)
        .bind(details)
        .bind(submission_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(id) = inserted {
            return Ok((id, true));
        }
        // Отдельный запрос видит строку, которую параллельный INSERT мог
        // зафиксировать уже после начала нашего запроса.
        let id = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM server_logs WHERE account_uuid = $1 AND crash_submission_id = $2",
        )
        .bind(account_uuid)
        .bind(submission_id)
        .fetch_one(&self.pool)
        .await?;
        Ok((id, false))
    }

    pub async fn server_log_summaries_since(
        &self,
        since: OffsetDateTime,
    ) -> Result<Vec<ServerLogSummary>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, recorded_at, event_type, username, summary
             FROM server_logs WHERE recorded_at >= $1 ORDER BY recorded_at DESC LIMIT 500",
        )
        .bind(since)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| ServerLogSummary {
                id: row.get("id"),
                recorded_at: format_recorded_at(row.get("recorded_at")),
                event_type: row.get("event_type"),
                username: row.get("username"),
                summary: row.get("summary"),
            })
            .collect())
    }

    pub async fn server_log(&self, id: i64) -> Result<ServerLogEntry, StoreError> {
        let row = sqlx::query(
            "SELECT id, recorded_at, event_type, username, summary, details, ai_status, ai_analysis
             FROM server_logs WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        Ok(ServerLogEntry {
            id: row.get("id"),
            recorded_at: format_recorded_at(row.get("recorded_at")),
            event_type: row.get("event_type"),
            username: row.get("username"),
            summary: row.get("summary"),
            details: row.get("details"),
            ai_status: row.get("ai_status"),
            ai_analysis: row.get("ai_analysis"),
        })
    }

    /// История крашей ОДНОГО игрока (для экрана «История крашей» в лаунчере).
    /// Без полных логов (details): список лёгкий, вердикт AI прилагается.
    /// Свежие сверху, не более `limit`.
    ///
    /// Выборка по `account_uuid`, а не по нику: ник можно сменить, и прежняя
    /// история не должна от этого пропадать; равно как и доставаться тому, кто
    /// займёт освободившийся ник.
    pub async fn crash_history_for(
        &self,
        account_uuid: &str,
        limit: i64,
    ) -> Result<Vec<ServerLogEntry>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, recorded_at, event_type, username, summary, '{}'::jsonb AS details,
                    ai_status, ai_analysis
             FROM server_logs
             WHERE event_type = 'client_crash' AND account_uuid = $1
             ORDER BY id DESC LIMIT $2",
        )
        .bind(normalize_uuid(account_uuid))
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| ServerLogEntry {
                id: row.get("id"),
                recorded_at: format_recorded_at(row.get("recorded_at")),
                event_type: row.get("event_type"),
                username: row.get("username"),
                summary: row.get("summary"),
                details: row.get("details"),
                ai_status: row.get("ai_status"),
                ai_analysis: row.get("ai_analysis"),
            })
            .collect())
    }

    /// Краши без AI-вердикта (для фонового воркера). Берём только свежие —
    /// анализ старых записей после включения настройки не нужен и дорог.
    ///
    /// Условие совпадает с индексом server_logs_crash_ai_idx (миграция 0030):
    /// записи без статуса ИЛИ зависший 'pending' старше 30 минут (auth-server
    /// упал посреди немедленного разбора). Активный 'pending' не трогаем —
    /// его разбирает auth-server прямо сейчас.
    ///
    /// `'failed'` ретраится в том же окне (7 дней), пока попыток меньше
    /// `EXTERNAL_AI_MAX_ATTEMPTS` и с последней неудачи прошло не меньше
    /// `EXTERNAL_AI_RETRY_AFTER` — провалы чаще временные (квота/сеть
    /// провайдера), и без ретрая краш залипал без разбора навсегда.
    pub async fn pending_crashes(&self, limit: i64) -> Result<Vec<PendingCrash>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, event_type, username, summary, details,
                    COALESCE((ai_analysis->>'attempts')::int, 0)::bigint AS ai_attempts
             FROM server_logs
             WHERE event_type IN ('client_crash', 'server_crash')
               AND (ai_status IS NULL
                    OR (ai_status = 'pending' AND recorded_at < now() - INTERVAL '30 minutes')
                    OR (ai_status = 'failed'
                        AND COALESCE((ai_analysis->>'attempts')::int, 0) < $2
                        AND now() - COALESCE((ai_analysis->>'analyzedAt')::timestamptz, recorded_at)
                            > $3::interval))
               AND recorded_at >= now() - INTERVAL '7 days'
             ORDER BY id LIMIT $1",
        )
        .bind(limit)
        .bind(EXTERNAL_AI_MAX_ATTEMPTS)
        .bind(format!("{EXTERNAL_AI_RETRY_AFTER_SECS} seconds"))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let details: serde_json::Value = row.get("details");
                PendingCrash {
                    id: row.get("id"),
                    event_type: row.get("event_type"),
                    username: row.get("username"),
                    summary: row.get("summary"),
                    launcher_version: details
                        .get("launcherVersion")
                        .and_then(|v| v.as_str())
                        .map(String::from),
                    modpack_manifest_sha: details
                        .get("manifestSha")
                        .and_then(|v| v.as_str())
                        .map(String::from),
                    player_choices: details
                        .get("playerChoices")
                        .and_then(|v| serde_json::from_value(v.clone()).ok()),
                    details,
                    ai_attempts: row.get("ai_attempts"),
                }
            })
            .collect())
    }

    /// Пишет результат AI-анализа (`status` = done/failed, `analysis` = вердикт
    /// или `{error}`). Возвращает Err(NotFound), если записи уже нет.
    pub async fn set_crash_ai(
        &self,
        id: i64,
        status: &str,
        analysis: &serde_json::Value,
    ) -> Result<(), StoreError> {
        let result =
            sqlx::query("UPDATE server_logs SET ai_status = $2, ai_analysis = $3 WHERE id = $1")
                .bind(id)
                .bind(status)
                .bind(analysis)
                .execute(&self.pool)
                .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Сбрасывает AI-статус записи, чтобы воркер (или ручной запуск)
    /// проанализировал её заново.
    pub async fn reset_crash_ai(&self, id: i64) -> Result<(), StoreError> {
        sqlx::query("UPDATE server_logs SET ai_status = NULL, ai_analysis = NULL WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Сохраняет образец. Первый приславший выигрывает: файл с известным
    /// хэшем не перезаписывается, даже после удаления байтов по TTL.
    /// Исключение — 'failed'-образцы: повторный репорт оживляет их (свежие
    /// байты + сброс вердикта), чтобы воркер проверил файл заново; иначе
    /// временный сбой провайдера запирал вердикт навсегда.
    /// Проверяем хеш, чтобы нельзя было записать разные копии одних байтов
    /// под выдуманными хешами или подменить образец другого файла.
    pub async fn put_external_mod_file(
        &self,
        sha256: &str,
        kind: &str,
        filename: &str,
        bytes: &[u8],
        reported_by: Option<&str>,
    ) -> Result<(), StoreError> {
        let computed = crate::to_hex(&Sha256::digest(bytes));
        if sha256 != computed {
            return Err(StoreError::Backend("SHA-256 образца не совпадает с содержимым".into()));
        }
        sqlx::query(
            "INSERT INTO external_mod_files (sha256, kind, filename, size_bytes, bytes, reported_by)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (sha256) DO UPDATE SET
                 kind = EXCLUDED.kind,
                 filename = EXCLUDED.filename,
                 size_bytes = EXCLUDED.size_bytes,
                 bytes = EXCLUDED.bytes,
                 reported_by = EXCLUDED.reported_by,
                 fetched_at = now(),
                 ai_status = NULL,
                 ai_verdict = NULL
             WHERE external_mod_files.ai_status = 'failed'",
        )
        .bind(sha256)
        .bind(kind)
        .bind(filename)
        .bind(bytes.len() as i32)
        .bind(bytes)
        .bind(reported_by)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Оставляет хеш и вердикт, чтобы не принимать тот же файл после TTL.
    pub async fn purge_expired_external_sample_bytes(&self) -> Result<u64, StoreError> {
        let result = sqlx::query(
            "UPDATE external_mod_files SET bytes = NULL
             WHERE bytes IS NOT NULL AND fetched_at <= now() - INTERVAL '168 hours'",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Список образцов (метаданные, без байтов).
    pub async fn list_external_mod_files(&self) -> Result<Vec<ExternalModFileMeta>, StoreError> {
        let rows = sqlx::query(
            "SELECT sha256, kind, filename, size_bytes, reported_by, fetched_at,
                    ai_status, ai_verdict,
                    (bytes IS NOT NULL AND fetched_at > now() - INTERVAL '168 hours') AS sample_available
             FROM external_mod_files ORDER BY fetched_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| ExternalModFileMeta {
                sha256: row.get("sha256"),
                kind: row.get("kind"),
                filename: row.get("filename"),
                size_bytes: row.get("size_bytes"),
                reported_by: row.get("reported_by"),
                fetched_at: format_recorded_at(row.get("fetched_at")),
                sample_available: row.get("sample_available"),
                ai_status: row.get("ai_status"),
                ai_verdict: row.get("ai_verdict"),
            })
            .collect())
    }

    /// Байты одного образца (для скачивания и ручной проверки из админки).
    /// Последний элемент — число прошлых попыток AI-анализа.
    pub async fn external_mod_file_bytes(
        &self,
        sha256: &str,
    ) -> Result<Option<(String, String, Vec<u8>, i64)>, StoreError> {
        let row = sqlx::query_as::<_, (String, String, Vec<u8>, i64)>(
            "SELECT kind, filename, bytes,
                    COALESCE((ai_verdict::jsonb->>'attempts')::int, 0)::bigint
             FROM external_mod_files
             WHERE sha256 = $1 AND bytes IS NOT NULL
               AND fetched_at > now() - INTERVAL '168 hours'",
        )
        .bind(sha256)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Есть ли у образца уже готовый AI-вердикт. Повторные запуски с
    /// уже известным модом не должны шуметь в Telegram: вердикт не
    /// изменился, админы его уже видели.
    pub async fn external_file_has_verdict(&self, sha256: &str) -> Result<bool, StoreError> {
        let known: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM external_mod_files
                WHERE sha256 = $1 AND ai_status = 'done'
            )",
        )
        .bind(sha256)
        .fetch_one(&self.pool)
        .await?;
        Ok(known)
    }

    /// Автоматический block rule по вердикту «запрещён»: лаунчер
    /// удаляет такой файл до запуска игры (правила едут в манифесте).
    /// Правило без имени — только по sha256, ложных срабатываний нет.
    pub async fn add_auto_block_rule(&self, sha256: &str, reason: &str) -> Result<bool, StoreError> {
        let inserted = sqlx::query(
            "INSERT INTO external_mod_block_rules (sha256, name_substring)
             SELECT $1, NULL
             WHERE NOT EXISTS (
                 SELECT 1 FROM external_mod_block_rules WHERE sha256 = $1
             )",
        )
        .bind(sha256)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if inserted > 0 {
            tracing::info!("[external-ai] авто-блок файла {sha256}: {reason}");
        }
        Ok(inserted > 0)
    }

    /// Образцы без AI-вердикта. Активный 'pending' не трогаем (его
    /// разбирает воркер прямо сейчас), зависший старше 30 минут — берём.
    ///
    /// `'failed'` ретраится, пока попыток меньше `EXTERNAL_AI_MAX_ATTEMPTS`
    /// и с последней неудачи прошло не меньше `EXTERNAL_AI_RETRY_AFTER`:
    /// типовая причина провала — временный сбой провайдера (квота, сеть),
    /// и без ретрая образец залипал в 'failed' навсегда: вердикт не
    /// приходил ни воркером, ни повторным репортом того же файла (см.
    /// `put_external_mod_file`).
    pub async fn pending_external_files(
        &self,
        limit: i64,
    ) -> Result<Vec<PendingExternalFile>, StoreError> {
        let rows = sqlx::query(
            "SELECT sha256, kind, filename, bytes,
                    COALESCE((ai_verdict::jsonb->>'attempts')::int, 0)::bigint AS ai_attempts
             FROM external_mod_files
             WHERE bytes IS NOT NULL AND fetched_at > now() - INTERVAL '168 hours'
               AND (ai_status IS NULL
                    OR (ai_status = 'pending' AND fetched_at < now() - INTERVAL '30 minutes')
                    OR (ai_status = 'failed'
                        AND COALESCE((ai_verdict::jsonb->>'attempts')::int, 0) < $2
                        AND now() - COALESCE(
                                (ai_verdict::jsonb->>'analyzedAt')::timestamptz, fetched_at
                            ) > $3::interval))
             ORDER BY fetched_at LIMIT $1",
        )
        .bind(limit)
        .bind(EXTERNAL_AI_MAX_ATTEMPTS)
        .bind(format!("{EXTERNAL_AI_RETRY_AFTER_SECS} seconds"))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| PendingExternalFile {
                sha256: row.get("sha256"),
                kind: row.get("kind"),
                filename: row.get("filename"),
                bytes: row.get("bytes"),
                ai_attempts: row.get("ai_attempts"),
            })
            .collect())
    }

    /// Пишет результат AI-проверки образца (done/failed + вердикт).
    pub async fn set_external_mod_file_ai(
        &self,
        sha256: &str,
        status: &str,
        verdict: &serde_json::Value,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE external_mod_files SET ai_status = $2, ai_verdict = $3 WHERE sha256 = $1",
        )
        .bind(sha256)
        .bind(status)
        .bind(verdict)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    pub async fn telemetry_samples_since(
        &self,
        since: OffsetDateTime,
    ) -> Result<Vec<TelemetrySample>, StoreError> {
        let sql = telemetry_limit_query(
            "server_telemetry_samples",
            "recorded_at, online_count, players, tps, mspt",
        );
        let rows = sqlx::query(&sql).bind(since).fetch_all(&self.pool).await?;
        rows.into_iter()
            .map(|row| {
                Ok(TelemetrySample {
                    recorded_at: format_recorded_at(row.get("recorded_at")),
                    online_count: row.get("online_count"),
                    players: serde_json::from_value(row.get("players")).unwrap_or_default(),
                    tps: row.get("tps"),
                    mspt: row.get("mspt"),
                })
            })
            .collect()
    }

    /// Средний онлайн. `since = None` — за всё время накопленного архива
    /// (использует LogsView с честной подписью «за всё время»); с окном
    /// — среднее только по свежим сэмплам (дашборд подписывает «за сутки»).
    pub async fn telemetry_average_online(
        &self,
        since: Option<OffsetDateTime>,
    ) -> Result<f64, StoreError> {
        let sql = "SELECT COALESCE(AVG(online_count), 0)::double precision
                   FROM server_telemetry_samples
                   WHERE ($1::timestamptz IS NULL OR recorded_at >= $1)";
        let average: f64 = sqlx::query_scalar(sql)
            .bind(since)
            .fetch_one(&self.pool)
            .await?;
        Ok(average)
    }

    /// Последняя телеметрическая выборка — для мониторинга MSPT и
    /// доступности сервера. `None` — телеметрии ещё не было.
    pub async fn latest_telemetry_sample(&self) -> Result<Option<TelemetryLatest>, StoreError> {
        let row = sqlx::query(
            "SELECT recorded_at, online_count, tps, mspt
             FROM server_telemetry_samples ORDER BY recorded_at DESC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| TelemetryLatest {
            recorded_at: row.get("recorded_at"),
            online_count: row.get("online_count"),
            tps: row.get("tps"),
            mspt: row.get("mspt"),
        }))
    }

    /// Состояние игрового сервера для публичного статуса на сайте: последняя
    /// выборка телеметрии + сколько секунд прошло с момента записи.
    /// Свежесть (по порогу из настроек) оценивает admin-server — он же
    /// рассылает алерты по тому же правилу.
    pub async fn latest_telemetry_with_age(
        &self,
    ) -> Result<Option<(TelemetryLatest, Vec<String>, i64)>, StoreError> {
        let row: Option<(OffsetDateTime, i32, f64, f64, serde_json::Value)> = sqlx::query_as(
            "SELECT recorded_at, online_count, tps, mspt, players
             FROM server_telemetry_samples ORDER BY recorded_at DESC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        let Some((recorded_at, online_count, tps, mspt, players_json)) = row else {
            return Ok(None);
        };
        let players: Vec<String> = serde_json::from_value(players_json).unwrap_or_default();
        let age_secs = (OffsetDateTime::now_utc() - recorded_at).whole_seconds();
        Ok(Some((
            TelemetryLatest {
                recorded_at,
                online_count,
                tps,
                mspt,
            },
            players,
            age_secs,
        )))
    }

    pub async fn player_events_since(
        &self,
        since: OffsetDateTime,
    ) -> Result<Vec<PlayerEvent>, StoreError> {
        let sql = telemetry_limit_query("server_player_events", "recorded_at, username, event");
        let rows = sqlx::query(&sql).bind(since).fetch_all(&self.pool).await?;
        Ok(rows
            .into_iter()
            .map(|row| PlayerEvent {
                recorded_at: format_recorded_at(row.get("recorded_at")),
                username: row.get("username"),
                event: row.get("event"),
            })
            .collect())
    }

    /// Ретеншн телеметрии: срезы онлайн-статистики и события игроков
    /// старше 30 дней, журналы сервера старше 90 дней. Без этой чистки
    /// таблицы и ответы /api/server/telemetry растут бесконечно —
    /// record_telemetry пишет новые строки каждое сердцебиение сервера.
    pub async fn purge_old_telemetry(&self) -> Result<u64, StoreError> {
        let mut changed = 0u64;
        for (table, days) in [
            ("server_telemetry_samples", 30i32),
            ("server_player_events", 30),
            ("server_logs", 90),
        ] {
            let sql = format!(
                "DELETE FROM {table} WHERE recorded_at < now() - ($1 || ' days')::interval"
            );
            let res = sqlx::query(&sql)
                .bind(days.to_string())
                .execute(&self.pool)
                .await?;
            changed += res.rows_affected();
        }
        // Клиентские отчёты чистятся отдельно: их ретеншн живёт в
        // client_telemetry, а не в этом списке таблиц.
        changed += self.purge_old_client_telemetry().await?;
        Ok(changed)
    }
}

pub fn format_recorded_at(value: OffsetDateTime) -> String {
    value.format(&Rfc3339).unwrap_or_else(|_| value.to_string())
}
