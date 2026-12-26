//! Клиентская телеметрия: один отчёт на запуск игры.
//!
//! Мод пишет внутриигровые метрики (FPS, настройки графики, шейдеры) в файл
//! в `gameDir`, лаунчер после сессии добавляет окружение (железо, Java,
//! сборку) и отправляет отчёт в auth-server по сессии игрока. Схема полей —
//! `protocol::ClientTelemetryReport`; типизированы только ключи агрегации
//! (железо, FPS, шейдеры), настройки графики остаются свободным JSONB —
//! их состав меняется между версиями Minecraft.

use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::{normalize_uuid, Store, StoreError};

use super::server_telemetry::format_recorded_at;

/// Ретеншн клиентских отчётов, дней. Как у server_telemetry_samples.
const CLIENT_TELEMETRY_RETENTION_DAYS: i32 = 30;

/// Максимум отчётов в одной выборке (защита ответов админки от разрастания).
const MAX_LIST_ROWS: i64 = 5_000;

/// Строка отчёта для списка в админке. Содержимое `hardware`/`fps`/`shaders`
/// типизировано (`protocol`), `video_settings` — свободный JSONB.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientTelemetryEntry {
    pub id: i64,
    pub recorded_at: String,
    pub username: Option<String>,
    pub launcher_version: Option<String>,
    pub manifest_sha: Option<String>,
    pub selected_profile: Option<String>,
    pub player_choices: Option<serde_json::Value>,
    pub duration_seconds: Option<i64>,
    pub hardware: Option<protocol::HardwareInfo>,
    pub fps: Option<protocol::FpsMetrics>,
    pub video_settings: Option<serde_json::Value>,
    pub shaders: Option<protocol::ShaderTelemetry>,
}

impl Store {
    /// Сохраняет отчёт телеметрии одного запуска. Отчёты без FPS (мод не
    /// успел записать файл) тоже полезны — они показывают факты запуска
    /// и окружение, поэтому не отбрасываются.
    pub async fn record_client_telemetry(
        &self,
        account_uuid: &str,
        report: &protocol::ClientTelemetryReport,
    ) -> Result<(), StoreError> {
        let hardware = report
            .hardware
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        let fps = report
            .fps
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        let player_choices = report
            .player_choices
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        sqlx::query(
            "INSERT INTO client_telemetry_samples
                (account_uuid, launcher_version, manifest_sha, selected_profile,
                 player_choices, duration_seconds, hardware, fps, video_settings, shaders)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(normalize_uuid(account_uuid))
        .bind(report.launcher_version.as_deref())
        .bind(report.manifest_sha.as_deref())
        .bind(report.selected_profile.as_deref())
        .bind(player_choices)
        .bind(report.duration_seconds.map(|s| s as i64))
        .bind(hardware)
        .bind(fps)
        .bind(report.video_settings.clone())
        .bind(
            report
                .shaders
                .as_ref()
                .map(serde_json::to_value)
                .transpose()
                .map_err(|e| StoreError::Backend(e.to_string()))?,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Список отчётов (свежие сверху) — для админки. Джойнит username
    /// по текущему нику аккаунта.
    pub async fn list_client_telemetry(
        &self,
        limit: i64,
    ) -> Result<Vec<ClientTelemetryEntry>, StoreError> {
        let limit = limit.min(MAX_LIST_ROWS);
        let rows = sqlx::query(
            "SELECT t.id, t.recorded_at, a.username, t.launcher_version, t.manifest_sha,
                    t.selected_profile, t.player_choices, t.duration_seconds,
                    t.hardware, t.fps, t.video_settings, t.shaders
             FROM client_telemetry_samples t
             LEFT JOIN accounts a ON a.uuid = t.account_uuid
             ORDER BY t.recorded_at DESC LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(entry_from_row).collect()
    }

    /// Ретеншн клиентских отчётов — вызывается из общего purge_old_telemetry.
    pub async fn purge_old_client_telemetry(&self) -> Result<u64, StoreError> {
        let result = sqlx::query(
            "DELETE FROM client_telemetry_samples WHERE recorded_at < now() - ($1 || ' days')::interval",
        )
        .bind(CLIENT_TELEMETRY_RETENTION_DAYS.to_string())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

fn entry_from_row(
    row: sqlx::postgres::PgRow,
) -> Result<ClientTelemetryEntry, StoreError> {
    use sqlx::Row;
    Ok(ClientTelemetryEntry {
        id: row.get("id"),
        recorded_at: format_recorded_at(row.get::<OffsetDateTime, _>("recorded_at")),
        username: row.get("username"),
        launcher_version: row.get("launcher_version"),
        manifest_sha: row.get("manifest_sha"),
        selected_profile: row.get("selected_profile"),
        player_choices: row.get("player_choices"),
        duration_seconds: row.get("duration_seconds"),
        hardware: row
            .try_get::<Option<serde_json::Value>, _>("hardware")
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok()),
        fps: row
            .try_get::<Option<serde_json::Value>, _>("fps")
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok()),
        video_settings: row.try_get("video_settings").ok(),
        shaders: row
            .try_get::<Option<serde_json::Value>, _>("shaders")
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok()),
    })
}

/// RFC3339-форматтер для будущих агрегатов (средний FPS и т. п.).
#[allow(dead_code)]
fn format_rfc3339(value: OffsetDateTime) -> String {
    value.format(&Rfc3339).unwrap_or_else(|_| value.to_string())
}

/// Агрегат по свежим отчётам: средний FPS, средняя прорисовка, число
/// отчётов и активных игроков. Основание для карточек витрины админки.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientTelemetryAggregate {
    pub reports_count: i64,
    pub distinct_players: i64,
    pub avg_fps: Option<f64>,
    pub avg_render_distance: Option<f64>,
}

impl Store {
    /// Средние значения по JSONB-секциям: FPS из `fps.avgFps`, прорисовка
    /// из `videoSettings.renderDistance`. Отчёты без метрик не искажают
    /// средние (участвуют только с ненулевым значением).
    pub async fn client_telemetry_aggregate(
        &self,
        since: OffsetDateTime,
    ) -> Result<ClientTelemetryAggregate, StoreError> {
        // COUNT всегда возвращает строку — Option-обёртка не нужна.
        let (reports_count, distinct_players, avg_fps, avg_render_distance): (
            i64,
            i64,
            Option<f64>,
            Option<f64>,
        ) = sqlx::query_as(
            "SELECT COUNT(*)::bigint,
                    COUNT(DISTINCT account_uuid)::bigint,
                    AVG((fps->>'avgFps')::double precision) FILTER (WHERE (fps->>'avgFps') IS NOT NULL AND (fps->>'avgFps')::double precision > 0),
                    AVG((video_settings->>'renderDistance')::double precision) FILTER (WHERE (video_settings->>'renderDistance') IS NOT NULL)
             FROM client_telemetry_samples WHERE recorded_at >= $1",
        )
        .bind(since)
        .fetch_one(&self.pool)
        .await?;
        Ok(ClientTelemetryAggregate {
            reports_count,
            distinct_players,
            avg_fps,
            avg_render_distance,
        })
    }
}
