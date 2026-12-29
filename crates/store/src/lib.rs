//! Общий слой хранилища платформы (PostgreSQL).
//!
//! Фасад `Store` скрывает за собой работу с БД. Им пользуются и
//! `auth-server` (аккаунты, сессии, скины), и `admin-server` (управление
//! аккаунтами и сборкой). Реализация — `sqlx` поверх `PgPool`.
//!
//! Записи `join` (Yggdrasil) остаются в памяти: они эфемерны (живут секунды)
//! и теряются при перезапуске без последствий.

use std::collections::HashMap;

/// Убирает Variation Selector 16 (U+FE0F) из строки.
/// Minecraft не понимает VS16 и отображает его как видимый символ "□".
fn strip_vs16(s: &str) -> String {
    s.chars().filter(|&c| c != '\u{FE0F}').collect()
}
use std::sync::RwLock;
use std::time::{Duration, Instant};

use protocol::{Badge, BanInfo, Gradient, PlayerProfile, SkinModel};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgPoolOptions, PgRow};
use sqlx::{PgPool, Row};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

mod api_token;
mod build;
pub mod client_telemetry;
mod maintenance;
pub mod server_telemetry;
pub mod xaero_sync;
mod telegram;
pub use api_token::{
    api_token_matches, generate_api_token, hash_api_token, token_prefix, ApiAuditEntry,
    ApiTokenOwner, ApiTokenRow, API_TOKEN_PREFIX,
};
pub use build::{
    BuildFileInput, BuildFileMeta, BuildFileRow, BuildHeader, BuildRecord, ModProfileInput,
    ModProfileRow, NewBuild, UpdateBuild,
};
pub use telegram::{
    ChallengeAnswer, ChallengeOutcome, OutboxMessage, CALLBACK_APPROVE, CALLBACK_BAN_HOUR,
    CALLBACK_DENY, CHALLENGE_LOGIN_2FA, CHALLENGE_PASSWORDLESS, CHALLENGE_PASSWORD_RESET,
    SETTING_ACHIEVEMENT_COIN_REWARD, SETTING_BACKUP_ACCESS_KEY, SETTING_BACKUP_BUCKET,
    SETTING_BACKUP_ENDPOINT, SETTING_BACKUP_PASSWORD, SETTING_BACKUP_PREFIX,
    SETTING_BACKUP_REGION, SETTING_BACKUP_SECRET_KEY,
    SETTING_CRASH_AI_API_KEY, SETTING_CRASH_AI_ENABLED, SETTING_CRASH_AI_ENDPOINT,
    SETTING_CRASH_AI_MODEL, SETTING_CURSEFORGE_API_KEY, SETTING_GITHUB_TOKEN, SETTING_SFTP_HOST,
    SETTING_SFTP_HOST_FINGERPRINT, SETTING_SFTP_PASSWORD, SETTING_SFTP_STATS_PATH,
    SETTING_SFTP_USERNAME, SETTING_TELEGRAM_TOKEN, SETTING_TELEGRAM_USERNAME,
};

/// Игрок, выбранный для витрины сайта (см. `random_site_showcase`).
#[derive(Debug, Clone)]
pub struct SiteShowcasePick {
    pub uuid: String,
    pub username: String,
    pub skin_png: Vec<u8>,
    pub model: SkinModel,
    /// Плащ, если загружен — 3D-модель на сайте надевает его же.
    pub cape_png: Option<Vec<u8>>,
}

/// Сырой ряд запроса витрины: (uuid, username, skin_png, skin_model, cape_png).
type ShowcaseRow = (String, String, Vec<u8>, Option<String>, Option<Vec<u8>>);

/// Скин игрока, хранимый сервером.
#[derive(Debug, Clone)]
pub struct StoredSkin {
    /// Сырые байты PNG.
    pub png: Vec<u8>,
    /// Модель (classic/slim). Пойдёт в метаданные текстуры Yggdrasil.
    pub model: SkinModel,
    /// SHA-256 содержимого PNG (hex). Имя файла текстуры в Yggdrasil-URL.
    pub sha256: String,
    /// PNG плаща и его SHA-256, если плащ задан.
    pub cape: Option<StoredCape>,
    /// Источник синхронизации (UUID Mojang без дефисов), если скин импортирован.
    pub sync_source: Option<String>,
}

/// Плащ игрока, хранимый рядом со скином.
#[derive(Debug, Clone)]
pub struct StoredCape {
    pub png: Vec<u8>,
    pub sha256: String,
}

impl StoredSkin {
    /// Создаёт скин, попутно вычисляя SHA-256 для Yggdrasil-URL.
    pub fn new(
        png: Vec<u8>,
        model: SkinModel,
        cape_png: Option<Vec<u8>>,
        sync_source: Option<String>,
    ) -> Self {
        let sha256 = to_hex(&Sha256::digest(&png));
        let cape = cape_png.map(|png| StoredCape {
            sha256: to_hex(&Sha256::digest(&png)),
            png,
        });
        Self {
            png,
            model,
            sha256,
            cape,
            sync_source,
        }
    }
}

/// Запись о входе игрока на сервер (Yggdrasil `join` → `hasJoined`).
#[derive(Debug, Clone)]
struct JoinRecord {
    access_token: String,
    created: Instant,
}

/// Сколько живёт запись о `join` до проверки сервером.
const JOIN_TTL: Duration = Duration::from_secs(30);
/// Потолок карты ожидания hasJoined: записи живут секунды, но флуд-клиент
/// с валидной сессией может набить их миллионами между TTL-чистками.
const MAX_PENDING_JOINS: usize = 10_000;

/// Время жизни сессии в днях. Токен — он же Yggdrasil `accessToken`, поэтому
/// бессрочные сессии означали бы вечный доступ к аккаунту при утечке токена.
const SESSION_TTL_DAYS: i64 = 30;

/// Один аккаунт.
#[derive(Debug, Clone)]
pub struct Account {
    /// UUID без дефисов — сгенерирован сервером при регистрации.
    pub uuid: String,
    pub username: String,
    /// Хеш пароля. Исторически мог быть `salt:sha256`, новые записи идут в Argon2.
    password_hash: String,
    pub skin: Option<StoredSkin>,
    /// Привязка Telegram для 2FA.
    pub telegram_chat_id: Option<String>,
    /// Роль аккаунта. `admin` имеет доступ к веб-админке.
    pub role: Role,
    /// Состояние блокировки аккаунта.
    pub ban: Option<Ban>,
    /// Активный бейдж (id).
    pub active_badge_id: Option<i32>,
    /// Активный градиент (id).
    pub active_gradient_id: Option<i32>,
    /// Разрешённый бейдж (заполняется find_*).
    pub active_badge: Option<Badge>,
    /// Разрешённый градиент (заполняется find_*).
    pub active_gradient: Option<Gradient>,
    /// Время последней прочитанной новости (ISO).
    pub news_seen_at: Option<String>,
    /// Согласие на показ скина и ника на публичном сайте. По умолчанию
    /// выключено, включает администратор — игрок может поставить сомнительный
    /// скин, поэтому показ только с явного разрешения.
    pub site_showcase: bool,
}

/// Поле сортировки страницы аккаунтов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountSortField {
    Username,
    Role,
    Playtime,
    LastJoined,
}

/// Направление сортировки страницы аккаунтов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    Desc,
}

/// Параметры серверной выборки страницы аккаунтов (админка).
#[derive(Debug, Clone)]
pub struct AccountPageRequest {
    /// Поиск по нику или UUID (без учёта регистра и дефисов у UUID).
    pub query: String,
    /// `Some(true)` — только админы, `Some(false)` — только игроки.
    pub admin_only: Option<bool>,
    /// `Some(true)` — только забаненные, `Some(false)` — активные.
    pub banned_only: Option<bool>,
    /// `Some(true)` — только с Telegram, `Some(false)` — без него.
    pub telegram_linked_only: Option<bool>,
    /// `Some(true)` — только с входами, `Some(false)` — без входов.
    pub joined_only: Option<bool>,
    pub sort: AccountSortField,
    pub dir: SortDirection,
    pub limit: i64,
    pub offset: i64,
}

/// Страница аккаунтов и счётчики для сводки админки.
#[derive(Debug, Clone)]
pub struct AccountPage {
    pub items: Vec<Account>,
    /// Число аккаунтов под текущими фильтрами (без пагинации).
    pub total: i64,
    /// Всего аккаунтов в базе.
    pub total_accounts: i64,
    pub admin_count: i64,
    pub telegram_count: i64,
    pub banned_count: i64,
}

/// Активная блокировка аккаунта.
#[derive(Debug, Clone)]
pub struct Ban {
    /// Момент окончания временного бана. `None` — бан навсегда.
    pub until: Option<OffsetDateTime>,
    /// Причина блокировки (показывается игроку и админу).
    pub reason: Option<String>,
}

/// Новость, сохранённая в базе. Временные поля сериализованы на границе Store,
/// поэтому все API получают одинаковый ISO-8601 формат.
#[derive(Debug, Clone)]
pub struct NewsPost {
    pub id: i64,
    pub title: String,
    pub markdown: String,
    pub author_name: String,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Публичный гайд, созданный администратором.
#[derive(Debug, Clone)]
pub struct Guide {
    pub id: i64,
    pub slug: String,
    pub title: String,
    pub excerpt: String,
    pub category: String,
    pub markdown: String,
    pub author_name: String,
    pub published: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct CoinTransaction {
    pub id: i64,
    pub amount: i64,
    pub reason: String,
    pub created_at: String,
}

/// Сезон. Времена сериализуются на границе Store в ISO-8601 (Rfc3339).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonRow {
    pub id: i32,
    pub name: String,
    /// `active` | `archived`.
    pub status: String,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    /// Число игроков в снимке (считается только для архивированных).
    pub accounts_count: Option<i64>,
}

/// Топы всех четырёх метрик по снимку сезона.
#[derive(Debug, Clone)]
pub struct SeasonLeaderboards {
    pub playtime: Vec<(i64, String, i64)>,
    pub deaths: Vec<(i64, String, i64)>,
    pub blocks_mined: Vec<(i64, String, i64)>,
    pub distance: Vec<(i64, String, i64)>,
}

impl Ban {
    /// Истёк ли временный бан к моменту `now`.
    pub fn is_expired(&self, now: OffsetDateTime) -> bool {
        matches!(self.until, Some(until) if until <= now)
    }
}

/// Роль аккаунта.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Admin,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Admin => "admin",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s {
            "admin" => Role::Admin,
            _ => Role::User,
        }
    }
}

impl Account {
    /// Профиль для отдачи лаунчеру.
    pub fn profile(&self) -> PlayerProfile {
        PlayerProfile {
            id: self.uuid.clone(),
            name: self.username.clone(),
            active_badge: self.active_badge.clone(),
            active_gradient: self.active_gradient.clone(),
            ban: self.active_ban_info(),
            news_seen_at: self.news_seen_at.clone(),
        }
    }

    fn active_ban_info(&self) -> Option<BanInfo> {
        let ban = self.ban.as_ref()?;
        if ban.is_expired(OffsetDateTime::now_utc()) {
            return None;
        }
        Some(BanInfo {
            banned_until: ban
                .until
                .map(|until| until.format(&Rfc3339).unwrap_or_else(|_| until.to_string())),
            reason: ban.reason.clone(),
        })
    }

    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }

    pub fn has_telegram(&self) -> bool {
        self.telegram_chat_id.is_some()
    }

    /// Действует ли блокировка прямо сейчас (с учётом истечения временного бана).
    pub fn is_banned(&self) -> bool {
        match &self.ban {
            Some(ban) => !ban.is_expired(OffsetDateTime::now_utc()),
            None => false,
        }
    }
}

/// Ошибки работы с хранилищем.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("имя уже занято")]
    NameTaken,
    #[error("не найдено")]
    NotFound,
    #[error("неверный пароль")]
    BadPassword,
    #[error("слишком часто, попробуйте позже")]
    TooMany,
    #[error("превышен лимит хранения")]
    Quota,
    #[error("сбой хранилища: {0}")]
    Backend(String),
}

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> Self {
        StoreError::Backend(e.to_string())
    }
}

/// Колонки аккаунта, которые мы всегда выбираем.
const ACCOUNT_COLUMNS: &str = "uuid, username, password_hash, telegram_chat_id, role, \
     skin_png, skin_model, skin_sha256, cape_png, cape_sha256, sync_source, \
     banned, banned_until, ban_reason, active_badge_id, active_gradient_id, news_seen_at, site_showcase";

/// Фасад хранилища.
pub struct Store {
    pool: PgPool,
    /// Записи `join`: serverId -> запись. Кратковременные (см. `JOIN_TTL`).
    joins: RwLock<HashMap<String, JoinRecord>>,
    rate_limiter:
        std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, Vec<std::time::Instant>>>,
}

impl Store {
    /// Подключается к Postgres по `database_url` и применяет миграции.
    pub async fn connect(database_url: &str) -> Result<Self, StoreError> {
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(database_url)
            .await?;
        Self::from_pool(pool).await
    }

    /// Создаёт хранилище поверх готового пула (миграции применяются здесь).
    pub async fn from_pool(pool: PgPool) -> Result<Self, StoreError> {
        let migrator = sqlx::migrate!("./migrations");
        // Repair checksums: for each migration that was already applied but whose
        // SQL content has changed since, delete the old record so that
        // sqlx::migrate!().run() can re-apply it. Only safe for idempotent
        // migrations (CREATE TABLE IF NOT EXISTS etc.).
        Self::repair_migration_checksums(&pool, &migrator).await?;
        migrator
            .run(&pool)
            .await
            .map_err(|e| StoreError::Backend(format!("миграции: {e}")))?;
        Ok(Self {
            pool,
            joins: RwLock::new(HashMap::new()),
            rate_limiter: std::sync::Mutex::new(HashMap::new()),
        })
    }

    /// Выполняет `job`, удерживая сессионную advisory-блокировку SFTP на
    /// выделенном из пула соединении, и снимает блокировку до возврата —
    /// включая пути с ошибкой.
    ///
    /// `pg_try_advisory_lock` привязана к СЕССИИ (соединению), а не к запросу:
    /// если выполнять её через пул (`fetch_one(&pool)`), соединение возвращается
    /// в пул с непогашенным локом. После первого же такого вызова блокировка
    /// оставалась занятой навсегда: следующие попытки получали из пула другое
    /// соединение, и `try_lock` возвращал им false. Из-за этого сброс отпечатка
    /// кнопкой в админке молча не делал ничего, а TOFU-пиннинг auth-server
    /// пропускался при каждом тике. Лок переживает и рестарт взявшего его
    /// процесса — пока живо соединение в пуле.
    ///
    /// Возвращает `Ok(None)`, если блокировка сейчас занята другой операцией
    /// (идёт SFTP-синхронизация статистики или параллельный сброс).
    pub async fn with_sftp_lock<T, F>(&self, job: F) -> Result<Option<T>, StoreError>
    where
        F: for<'c> FnOnce(
            &'c mut sqlx::PgConnection,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<T, StoreError>> + Send + 'c>,
        >,
    {
        let mut conn = self.pool.acquire().await?;
        let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(0x53465450)")
            .fetch_one(&mut *conn)
            .await?;
        if !locked {
            return Ok(None);
        }
        let result = job(&mut conn).await;
        // Снимаем лок на ТОМ ЖЕ соединении, что его взял: pg_advisory_unlock
        // с другой сессии блокировку не снимает. Выполняется и при ошибке job.
        let unlocked: bool = sqlx::query_scalar("SELECT pg_advisory_unlock(0x53465450)")
            .fetch_one(&mut *conn)
            .await
            .unwrap_or(false);
        if !unlocked {
            tracing::warn!("[sftp] advisory lock не снялся штатно");
        }
        result.map(Some)
    }

    /// For every migration that is already applied in the database, ensure the
    /// stored checksum matches what the current binary expects. If it differs,
    /// overwrite the stored checksum so that sqlx::migrate!().run() won't reject it.
    async fn repair_migration_checksums(
        pool: &PgPool,
        migrator: &sqlx::migrate::Migrator,
    ) -> Result<(), StoreError> {
        let migrations_table_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM information_schema.tables
                            WHERE table_schema = 'public' AND table_name = '_sqlx_migrations')",
        )
        .fetch_one(pool)
        .await?;
        if !migrations_table_exists {
            return Ok(());
        }
        let applied: Vec<(i64, Vec<u8>)> =
            sqlx::query_as("SELECT version, checksum FROM _sqlx_migrations ORDER BY version")
                .fetch_all(pool)
                .await
                .map_err(|e| StoreError::Backend(format!("repair read: {e}")))?;

        for migration in migrator.iter() {
            let version = migration.version;
            let expected: &[u8] = &migration.checksum;
            if let Some((_v, db_checksum)) = applied.iter().find(|(v, _)| *v == version) {
                if db_checksum.as_slice() != expected {
                    // ВАЖНО: здесь миграция НЕ пере-применяется — только
                    // подтягивается контрольная сумма. Изменённый SQL уже не
                    // выполнится на этой БД; если изменение критично,
                    // нужна новая миграция, а не правка старой. Предупреждаем.
                    tracing::warn!(
                        "миграция v{version} изменена после применения:                          контрольная сумма в БД обновлена, SQL повторно НЕ применялся"
                    );
                    sqlx::query("UPDATE _sqlx_migrations SET checksum = $1 WHERE version = $2")
                        .bind(expected)
                        .bind(version)
                        .execute(pool)
                        .await
                        .map_err(|e| {
                            StoreError::Backend(format!("repair update v{version}: {e}"))
                        })?;
                }
            }
        }
        Ok(())
    }

    /// Доступ к пулу — нужен admin-серверу для запросов сборки.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Проверяет лимит запросов для IP-адреса.
    /// Возвращает true, если лимит превышен (надо вернуть TooMany), false если всё ок.
    pub fn check_rate_limit(
        &self,
        ip: std::net::IpAddr,
        max_requests: usize,
        window_secs: u64,
    ) -> bool {
        let mut reqs = self.rate_limiter.lock().unwrap();
        let now = std::time::Instant::now();
        let window = std::time::Duration::from_secs(window_secs);

        // Разом чистим протухшие метки и пустые entry: каждое обращение
        // атакующего IP оставляет запись, и без вычистки пустых Vec HashMap
        // растёт неограниченно (IP-спуфинг при TRUST_PROXY делает это
        // удалённо и безлимитно).
        reqs.retain(|_, list| {
            list.retain(|&t| now.duration_since(t) < window);
            !list.is_empty()
        });

        let list = reqs.entry(ip).or_default();
        if list.len() >= max_requests {
            true
        } else {
            list.push(now);
            false
        }
    }

    // ───────────────────────── Новости ─────────────────────────

    pub async fn list_news(&self) -> Result<Vec<NewsPost>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, title, markdown, author_name, pinned, created_at, updated_at
             FROM news_posts
             ORDER BY pinned DESC, updated_at DESC
             LIMIT 50",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(row_to_news).collect())
    }

    pub async fn news_highlight(&self) -> Result<protocol::NewsHighlight, StoreError> {
        let featured = sqlx::query(
            "SELECT id, title, markdown, author_name, pinned, created_at, updated_at
             FROM news_posts
             ORDER BY pinned DESC, updated_at DESC
             LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|row| news_summary(&row_to_news(&row)));
        let latest_updated_at: Option<OffsetDateTime> =
            sqlx::query_scalar("SELECT MAX(updated_at) FROM news_posts")
                .fetch_one(&self.pool)
                .await?;
        Ok(protocol::NewsHighlight {
            featured,
            latest_updated_at: latest_updated_at.map(format_timestamp),
        })
    }

    pub async fn create_news(
        &self,
        title: &str,
        markdown: &str,
        author_name: &str,
        pinned: bool,
    ) -> Result<NewsPost, StoreError> {
        let mut tx = self.pool.begin().await?;
        if pinned {
            sqlx::query("UPDATE news_posts SET pinned = FALSE WHERE pinned")
                .execute(&mut *tx)
                .await?;
        }
        let row = sqlx::query(
            "INSERT INTO news_posts (title, markdown, author_name, pinned)
             VALUES ($1, $2, $3, $4)
             RETURNING id, title, markdown, author_name, pinned, created_at, updated_at",
        )
        .bind(title)
        .bind(markdown)
        .bind(author_name)
        .bind(pinned)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row_to_news(&row))
    }

    pub async fn update_news(
        &self,
        id: i64,
        title: &str,
        markdown: &str,
        pinned: bool,
    ) -> Result<NewsPost, StoreError> {
        let mut tx = self.pool.begin().await?;
        if pinned {
            sqlx::query("UPDATE news_posts SET pinned = FALSE WHERE pinned AND id <> $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        let row = sqlx::query(
            "UPDATE news_posts
             SET title = $2, markdown = $3, pinned = $4, updated_at = now()
             WHERE id = $1
             RETURNING id, title, markdown, author_name, pinned, created_at, updated_at",
        )
        .bind(id)
        .bind(title)
        .bind(markdown)
        .bind(pinned)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound)?;
        tx.commit().await?;
        Ok(row_to_news(&row))
    }

    pub async fn delete_news(&self, id: i64) -> Result<(), StoreError> {
        let result = sqlx::query("DELETE FROM news_posts WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    // ───────────────────────── Лидерборды ─────────────────────────

    pub async fn playtime_leaderboard(
        &self,
        limit: i64,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        self.stat_leaderboard("playtime_seconds", limit).await
    }

    pub async fn deaths_leaderboard(
        &self,
        limit: i64,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        self.stat_leaderboard("deaths", limit).await
    }

    pub async fn blocks_mined_leaderboard(
        &self,
        limit: i64,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        self.stat_leaderboard("blocks_mined", limit).await
    }

    pub async fn distance_leaderboard(
        &self,
        limit: i64,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        self.stat_leaderboard("distance_cm", limit).await
    }

    pub async fn mob_kills_leaderboard(
        &self,
        limit: i64,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        self.stat_leaderboard("mob_kills", limit).await
    }

    pub async fn experience_level_leaderboard(
        &self,
        limit: i64,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        self.stat_leaderboard("experience_level", limit).await
    }

    pub async fn time_since_death_leaderboard(
        &self,
        limit: i64,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        self.stat_leaderboard("time_since_death_seconds", limit).await
    }

    pub async fn completed_super_challenges_leaderboard(
        &self,
        limit: i64,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        self.stat_leaderboard("completed_super_challenges", limit).await
    }

    pub async fn set_live_leaderboard_stats(
        &self,
        uuid: &str,
        mob_kills: i64,
        experience_level: Option<i32>,
        time_since_death_seconds: i64,
        completed_super_challenges: Option<i64>,
        completed_super_challenge_ids: Option<Vec<String>>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE accounts SET mob_kills = $2,
                experience_level = COALESCE($3, experience_level),
                time_since_death_seconds = $4,
                completed_super_challenges = COALESCE($5, completed_super_challenges),
                completed_super_challenge_ids = COALESCE($6, completed_super_challenge_ids) WHERE uuid = $1",
        )
        .bind(normalize_uuid(uuid))
        .bind(mob_kills)
        .bind(experience_level.map(i64::from))
        .bind(time_since_death_seconds)
        .bind(completed_super_challenges)
        .bind(completed_super_challenge_ids)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// ID сверхвызовов, выполненных игроком (для модалки лендинга). Ник
    /// регистронезависимый — как в `/public/avatars/:username`; у аккаунта
    /// без синхронизации вернётся пустой список.
    pub async fn super_challenge_ids_for_username(
        &self,
        username: &str,
    ) -> Result<Vec<String>, StoreError> {
        let row = sqlx::query(
            "SELECT completed_super_challenge_ids FROM accounts WHERE username_lower = $1",
        )
        .bind(username.to_lowercase())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row
            .and_then(|row| row.get::<Option<Vec<String>>, _>(0))
            .unwrap_or_default())
    }

    async fn stat_leaderboard(
        &self,
        column: &str,
        limit: i64,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        // Временный бан, у которого уже истёк срок, — не бан: игрока снова
        // пускают в игру (`is_banned`), поэтому и из лидербордов он
        // выпадать не должен. Перманентный бан (banned_until IS NULL)
        // исключается как раньше.
        let query = format!(
            "SELECT username, {column} AS value
             FROM accounts
             WHERE (banned = FALSE OR (banned_until IS NOT NULL AND banned_until <= now()))
               AND {column} > 0
             ORDER BY {column} DESC, username_lower ASC
             LIMIT $1"
        );
        let rows = sqlx::query(&query)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .iter()
            .enumerate()
            .map(|(index, row)| (index as i64 + 1, row.get("username"), row.get("value")))
            .collect())
    }

    // ───────────────────────── Сезоны ─────────────────────────

    /// Все сезоны, от новых к старым. Для архивированных считается число
    /// игроков в снимке (для UI «архив статистики»).
    pub async fn list_seasons(&self) -> Result<Vec<SeasonRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT s.id, s.name, s.status, s.started_at, s.ended_at, \
                    (SELECT COUNT(*)::BIGINT FROM season_accounts sa \
                     WHERE sa.season_id = s.id) AS accounts_count
             FROM seasons s
             ORDER BY s.id DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(row_to_season).collect())
    }

    /// Текущий активный сезон, если он есть.
    pub async fn active_season(&self) -> Result<Option<SeasonRow>, StoreError> {
        let row = sqlx::query(
            "SELECT s.id, s.name, s.status, s.started_at, s.ended_at, \
                    (SELECT COUNT(*)::BIGINT FROM season_accounts sa \
                     WHERE sa.season_id = s.id) AS accounts_count
             FROM seasons s
             WHERE s.status = 'active'
             ORDER BY s.id DESC
             LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| row_to_season(&row)))
    }

    /// Архивирует активный сезон одной транзакцией:
    /// 1) снимок статистики всех аккаунтов в season_accounts;
    /// 2) старый сезон закрывается (archived + ended_at = now);
    /// 3) открывается новый сезон (id = старый + 1, given name, started_at = now);
    /// 4) живые счётчики аккаунтов обнуляются (last_joined_at сохраняется).
    ///
    /// Возвращает НОВЫЙ активный сезон.
    pub async fn archive_active_season(&self, new_name: &str) -> Result<SeasonRow, StoreError> {
        let mut tx = self.pool.begin().await?;

        let old_season: Option<(i32, String)> = sqlx::query_as(
            "SELECT id, name FROM seasons WHERE status = 'active' ORDER BY id DESC LIMIT 1",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some((old_id, old_name)) = old_season else {
            return Err(StoreError::NotFound);
        };

        sqlx::query(
            "INSERT INTO season_accounts
                 (season_id, uuid, username, username_lower,
                  playtime_seconds, deaths, blocks_mined, distance_cm, last_joined_at)
             SELECT $1, uuid, username, username_lower,
                    playtime_seconds, deaths, blocks_mined, distance_cm, last_joined_at
             FROM accounts
             ON CONFLICT (season_id, uuid) DO NOTHING",
        )
        .bind(old_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE seasons SET status = 'archived', ended_at = now() WHERE id = $1",
        )
        .bind(old_id)
        .execute(&mut *tx)
        .await?;

        let row = sqlx::query(
            "INSERT INTO seasons (id, name, status, started_at)
             VALUES ($1, $2, 'active', now())
             RETURNING id, name, status, started_at, ended_at",
        )
        .bind(old_id + 1)
        .bind(new_name)
        .fetch_one(&mut *tx)
        .await?;

        // Снимок сезона уже сохранён в season_accounts (см. INSERT выше —
        // live = lifetime - baseline_old, т.е. сезонная величина). Теперь
        // переносим baseline на текущий lifetime и обнуляем live: следующий
        // SFTP-тик вернёт lifetime и посчитает live = lifetime - baseline,
        // т.е. рост только с начала нового сезона, а не весь lifetime.
        sqlx::query(
            "UPDATE accounts
             SET baseline_playtime_seconds = lifetime_playtime_seconds,
                 baseline_deaths = lifetime_deaths,
                 baseline_blocks_mined = lifetime_blocks_mined,
                 baseline_distance_cm = lifetime_distance_cm,
                 playtime_seconds = 0,
                 deaths = 0,
                 blocks_mined = 0,
                 distance_cm = 0",
        )
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        tracing::info!("[seasons] сезон «{old_name}» (id={old_id}) архивирован, открыт «{new_name}»");
        Ok(SeasonRow {
            id: row.get("id"),
            name: row.get("name"),
            status: row.get("status"),
            started_at: row.get("started_at"),
            ended_at: row.get("ended_at"),
            accounts_count: None,
        })
    }

    /// Топ-10 всех четырёх метрик по снимку сезона (как stat_leaderboard:
    /// value DESC, username_lower ASC, rank через enumerate+1).
    pub async fn season_leaderboards(
        &self,
        season_id: i32,
    ) -> Result<SeasonLeaderboards, StoreError> {
        let playtime = self.season_stat_leaderboard(season_id, "playtime_seconds").await?;
        let deaths = self.season_stat_leaderboard(season_id, "deaths").await?;
        let blocks_mined = self.season_stat_leaderboard(season_id, "blocks_mined").await?;
        let distance = self.season_stat_leaderboard(season_id, "distance_cm").await?;
        Ok(SeasonLeaderboards {
            playtime,
            deaths,
            blocks_mined,
            distance,
        })
    }

    async fn season_stat_leaderboard(
        &self,
        season_id: i32,
        column: &str,
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        // column — не пользовательский ввод, а литерал из кода.
        let query = format!(
            "SELECT username, {column} AS value
             FROM season_accounts
             WHERE season_id = $1 AND {column} > 0
             ORDER BY {column} DESC, username_lower ASC
             LIMIT 10"
        );
        let rows = sqlx::query(&query)
            .bind(season_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .iter()
            .enumerate()
            .map(|(index, row)| (index as i64 + 1, row.get("username"), row.get("value")))
            .collect())
    }

    /// Архивированные сезоны для публичного списка (новые сверху).
    pub async fn archived_seasons(&self) -> Result<Vec<SeasonRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT s.id, s.name, s.status, s.started_at, s.ended_at, \
                    (SELECT COUNT(*)::BIGINT FROM season_accounts sa \
                     WHERE sa.season_id = s.id) AS accounts_count
             FROM seasons s
             WHERE s.status = 'archived'
             ORDER BY s.id DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(row_to_season).collect())
    }

    /// Один архивированный сезон по id (для публичного лидерборда).
    pub async fn archived_season(&self, season_id: i32) -> Result<Option<SeasonRow>, StoreError> {
        let row = sqlx::query(
            "SELECT s.id, s.name, s.status, s.started_at, s.ended_at, \
                    (SELECT COUNT(*)::BIGINT FROM season_accounts sa \
                     WHERE sa.season_id = s.id) AS accounts_count
             FROM seasons s
             WHERE s.id = $1 AND s.status = 'archived'",
        )
        .bind(season_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| row_to_season(&row)))
    }

    // ───────────────────────── Гайды ─────────────────────────

    pub async fn list_guides(&self, public_only: bool) -> Result<Vec<Guide>, StoreError> {
        let query = if public_only {
            "SELECT id, slug, title, excerpt, category, markdown, author_name, published, created_at, updated_at
             FROM guides WHERE published ORDER BY updated_at DESC LIMIT 100"
        } else {
            "SELECT id, slug, title, excerpt, category, markdown, author_name, published, created_at, updated_at
             FROM guides ORDER BY updated_at DESC LIMIT 100"
        };
        let rows = sqlx::query(query).fetch_all(&self.pool).await?;
        Ok(rows.iter().map(row_to_guide).collect())
    }

    pub async fn get_guide_by_slug(&self, slug: &str) -> Result<Guide, StoreError> {
        let row = sqlx::query(
            "SELECT id, slug, title, excerpt, category, markdown, author_name, published, created_at, updated_at
             FROM guides WHERE slug = $1 AND published",
        )
        .bind(slug)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        Ok(row_to_guide(&row))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_guide(
        &self,
        slug: &str,
        title: &str,
        excerpt: &str,
        category: &str,
        markdown: &str,
        author_name: &str,
        published: bool,
    ) -> Result<Guide, StoreError> {
        let row = sqlx::query(
            "INSERT INTO guides (slug, title, excerpt, category, markdown, author_name, published)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             RETURNING id, slug, title, excerpt, category, markdown, author_name, published, created_at, updated_at",
        )
        .bind(slug)
        .bind(title)
        .bind(excerpt)
        .bind(category)
        .bind(markdown)
        .bind(author_name)
        .bind(published)
        .fetch_one(&self.pool)
        .await
        .map_err(|error| match error {
            sqlx::Error::Database(database) if database.constraint() == Some("guides_slug_key") => StoreError::NameTaken,
            other => StoreError::from(other),
        })?;
        Ok(row_to_guide(&row))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_guide(
        &self,
        id: i64,
        slug: &str,
        title: &str,
        excerpt: &str,
        category: &str,
        markdown: &str,
        published: bool,
    ) -> Result<Guide, StoreError> {
        let row = sqlx::query(
            "UPDATE guides SET slug = $2, title = $3, excerpt = $4, category = $5,
                    markdown = $6, published = $7, updated_at = now()
             WHERE id = $1
             RETURNING id, slug, title, excerpt, category, markdown, author_name, published, created_at, updated_at",
        )
        .bind(id)
        .bind(slug)
        .bind(title)
        .bind(excerpt)
        .bind(category)
        .bind(markdown)
        .bind(published)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| match error {
            sqlx::Error::Database(database) if database.constraint() == Some("guides_slug_key") => StoreError::NameTaken,
            other => StoreError::from(other),
        })?
        .ok_or(StoreError::NotFound)?;
        Ok(row_to_guide(&row))
    }

    pub async fn delete_guide(&self, id: i64) -> Result<(), StoreError> {
        let result = sqlx::query("DELETE FROM guides WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    // ───────────────────────── Монеты ─────────────────────────

    pub async fn coin_balance(&self, uuid: &str) -> Result<i64, StoreError> {
        let balance = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT COALESCE(SUM(amount), 0)::BIGINT FROM coin_ledger WHERE account_uuid = $1",
        )
        .bind(normalize_uuid(uuid))
        .fetch_one(&self.pool)
        .await?;
        Ok(balance.unwrap_or(0))
    }

    pub async fn coin_history(
        &self,
        uuid: &str,
        limit: i64,
    ) -> Result<Vec<CoinTransaction>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, amount, reason, created_at
             FROM coin_ledger WHERE account_uuid = $1
             ORDER BY created_at DESC, id DESC LIMIT $2",
        )
        .bind(normalize_uuid(uuid))
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|row| CoinTransaction {
                id: row.get("id"),
                amount: row.get("amount"),
                reason: row.get("reason"),
                created_at: format_timestamp(row.get("created_at")),
            })
            .collect())
    }

    /// Добавляет изменение баланса ровно один раз по ключу операции.
    pub async fn grant_coins(
        &self,
        uuid: &str,
        amount: i64,
        reason: &str,
        idempotency_key: &str,
    ) -> Result<i64, StoreError> {
        if amount == 0 || reason.trim().is_empty() || idempotency_key.trim().is_empty() {
            return Err(StoreError::Backend(
                "некорректная операция с монетами".into(),
            ));
        }
        sqlx::query(
            "INSERT INTO coin_ledger (account_uuid, amount, reason, idempotency_key)
             VALUES ($1, $2, $3, $4) ON CONFLICT (idempotency_key) DO NOTHING",
        )
        .bind(normalize_uuid(uuid))
        .bind(amount)
        .bind(reason.trim())
        .bind(idempotency_key.trim())
        .execute(&self.pool)
        .await?;
        self.coin_balance(uuid).await
    }

    // ───────────────────────── Аккаунты ─────────────────────────

    /// Регистрирует аккаунт. UUID генерируется строго случайно сервером.
    pub async fn register(
        &self,
        username: &str,
        password: &str,
    ) -> Result<PlayerProfile, StoreError> {
        let key = username.to_lowercase();
        let exists: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM accounts WHERE username_lower = $1")
                .bind(&key)
                .fetch_optional(&self.pool)
                .await?;
        if exists.is_some() {
            return Err(StoreError::NameTaken);
        }
        let uuid = random_uuid_no_dashes();
        sqlx::query(
            "INSERT INTO accounts (uuid, username, username_lower, password_hash, role)
             VALUES ($1, $2, $3, $4, 'user')",
        )
        .bind(&uuid)
        .bind(username)
        .bind(&key)
        .bind(hash_password(password))
        .execute(&self.pool)
        .await
        .map_err(unique_name_taken)?;
        Ok(PlayerProfile {
            id: uuid,
            name: username.to_string(),
            active_badge: None,
            active_gradient: None,
            ban: None,
            news_seen_at: None,
        })
    }

    /// Проверяет логин/пароль, возвращает профиль.
    pub async fn login(&self, username: &str, password: &str) -> Result<PlayerProfile, StoreError> {
        let account = match self.find_by_name(username).await {
            Some(account) => account,
            None => {
                // Timing-oracle: без этой ветки ответ «нет такого аккаунта»
                // возвращался мгновенно, а «неверный пароль» — после Argon2
                // (~100 мс), что позволяло перечислять существующие логины
                // по времени. Верифицируем фиктивный хеш, чтобы время
                // совпадало.
                verify_password(password, dummy_password_hash());
                return Err(StoreError::NotFound);
            }
        };
        if verify_password(password, &account.password_hash) {
            self.migrate_password_hash_if_needed(&account, password)
                .await?;
            Ok(account.profile())
        } else {
            Err(StoreError::BadPassword)
        }
    }

    /// Меняет пароль аккаунта после проверки текущего.
    /// Как и `set_password`, аннулирует все активные сессии аккаунта.
    pub async fn change_password(
        &self,
        uuid: &str,
        current: &str,
        new_password: &str,
    ) -> Result<(), StoreError> {
        let account = self.find_by_uuid(uuid).await.ok_or(StoreError::NotFound)?;
        if !verify_password(current, &account.password_hash) {
            return Err(StoreError::BadPassword);
        }
        self.migrate_password_hash_if_needed(&account, current)
            .await?;
        sqlx::query("UPDATE accounts SET password_hash = $1 WHERE uuid = $2")
            .bind(hash_password(new_password))
            .bind(&account.uuid)
            .execute(&self.pool)
            .await?;
        self.destroy_sessions_for(&account.uuid).await?;
        Ok(())
    }

    /// Читает страницу истории ника: сначала самые свежие записи.
    pub async fn username_history(
        &self,
        uuid: &str,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<(i64, String, OffsetDateTime)>, StoreError> {
        let uuid = normalize_uuid(uuid);
        let rows = sqlx::query_as(
            "SELECT id, username, recorded_at FROM account_username_history
             WHERE account_uuid = $1 AND id < $2
             ORDER BY id DESC LIMIT $3",
        )
        .bind(&uuid)
        .bind(before.unwrap_or(i64::MAX))
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?;
        if rows.is_empty() {
            let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE uuid = $1)")
                .bind(&uuid)
                .fetch_one(&self.pool)
                .await?;
            if !exists {
                return Err(StoreError::NotFound);
            }
        }
        Ok(rows)
    }

    /// Переименовывает аккаунт (с проверкой занятости нового ника).
    pub async fn rename(
        &self,
        uuid: &str,
        new_username: &str,
    ) -> Result<PlayerProfile, StoreError> {
        let uuid = normalize_uuid(uuid);
        let new_key = new_username.to_lowercase();
        let taken: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM accounts WHERE username_lower = $1 AND uuid <> $2")
                .bind(&new_key)
                .bind(&uuid)
                .fetch_optional(&self.pool)
                .await?;
        if taken.is_some() {
            return Err(StoreError::NameTaken);
        }
        let changed =
            sqlx::query("UPDATE accounts SET username = $1, username_lower = $2 WHERE uuid = $3")
                .bind(new_username)
                .bind(&new_key)
                .bind(&uuid)
                .execute(&self.pool)
                .await
                .map_err(unique_name_taken)?
                .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        // Перечитываем аккаунт, чтобы сохранить ban (и ids косметики) в профиле.
        let account = self.find_by_uuid(&uuid).await.ok_or(StoreError::NotFound)?;
        Ok(account.profile())
    }

    /// Привязывает/отвязывает Telegram chat_id (точка интеграции с ботом 2FA).
    pub async fn set_telegram(&self, uuid: &str, chat_id: Option<&str>) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        let changed = sqlx::query("UPDATE accounts SET telegram_chat_id = $1 WHERE uuid = $2")
            .bind(chat_id)
            .bind(&uuid)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Отвязка Telegram (отключение 2FA) с подтверждением текущим паролем:
    /// угнанной сессии (30 дней TTL) одного bearer-токена не должно хватать
    /// на необратимое снятие второго фактора.
    pub async fn unlink_telegram_with_password(
        &self,
        uuid: &str,
        password: &str,
    ) -> Result<(), StoreError> {
        let account = self.find_by_uuid(uuid).await.ok_or(StoreError::NotFound)?;
        if !verify_password(password, &account.password_hash) {
            return Err(StoreError::BadPassword);
        }
        self.set_telegram(&account.uuid, None).await
    }

    pub async fn set_news_seen(&self, uuid: &str, seen_at: &str) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        let changed = sqlx::query("UPDATE accounts SET news_seen_at = $1 WHERE uuid = $2")
            .bind(seen_at)
            .bind(&uuid)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Меняет роль аккаунта (для admin-сервера).
    pub async fn set_role(&self, uuid: &str, role: Role) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        let changed = sqlx::query("UPDATE accounts SET role = $1 WHERE uuid = $2")
            .bind(role.as_str())
            .bind(&uuid)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Удаляет аккаунт (для admin-сервера). Каскадно удаляет его сессии.
    pub async fn delete_account(&self, uuid: &str) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        let changed = sqlx::query("DELETE FROM accounts WHERE uuid = $1")
            .bind(&uuid)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        // Ссылки на блобы удалены каскадом — подчищаем осиротевшее содержимое.
        if let Err(err) = self.xaero_sync_gc().await {
            tracing::warn!(%err, "не удалось очистить блобы Xaero после удаления аккаунта");
        }
        Ok(())
    }

    /// Удаляет аккаунт владельцем после проверки пароля (само-удаление
    /// из лаунчера). Каскадно удаляет сессии аккаунта.
    pub async fn delete_account_with_password(
        &self,
        uuid: &str,
        password: &str,
    ) -> Result<(), StoreError> {
        let account = self.find_by_uuid(uuid).await.ok_or(StoreError::NotFound)?;
        if !verify_password(password, &account.password_hash) {
            return Err(StoreError::BadPassword);
        }
        self.migrate_password_hash_if_needed(&account, password)
            .await?;
        self.delete_account(&account.uuid).await
    }

    async fn migrate_password_hash_if_needed(
        &self,
        account: &Account,
        password: &str,
    ) -> Result<(), StoreError> {
        if !is_legacy_sha256_hash(&account.password_hash) {
            return Ok(());
        }

        sqlx::query("UPDATE accounts SET password_hash = $1 WHERE uuid = $2")
            .bind(hash_password(password))
            .bind(&account.uuid)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Блокирует аккаунт для входа на Minecraft-сервер. `until = None` — бан
    /// навсегда; иначе временный бан до указанного момента. Сессии лаунчера
    /// сохраняются, чтобы игрок видел причину и срок бана.
    pub async fn ban_account(
        &self,
        uuid: &str,
        until: Option<OffsetDateTime>,
        reason: Option<&str>,
    ) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        let changed = sqlx::query(
            "UPDATE accounts SET banned = TRUE, banned_until = $1, ban_reason = $2 WHERE uuid = $3",
        )
        .bind(until)
        .bind(reason)
        .bind(&uuid)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Банит аккаунт на час по кнопке в Telegram после повторной проверки прав.
    pub async fn ban_account_from_telegram(
        &self,
        admin_chat_id: &str,
        target_uuid: &str,
        until: OffsetDateTime,
        reason: &str,
    ) -> Result<(), StoreError> {
        let admin_uuid: Option<String> = sqlx::query_scalar(
            "SELECT uuid FROM accounts WHERE telegram_chat_id = $1 AND role = 'admin'",
        )
        .bind(admin_chat_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(admin_uuid) = admin_uuid else {
            return Err(StoreError::NotFound);
        };

        let target_uuid = normalize_uuid(target_uuid);
        if normalize_uuid(&admin_uuid) == target_uuid {
            return Err(StoreError::Backend(
                "нельзя забанить собственный аккаунт".to_string(),
            ));
        }
        self.ban_account(&target_uuid, Some(until), Some(reason))
            .await
    }

    /// Снимает блокировку с аккаунта.
    pub async fn unban_account(&self, uuid: &str) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        let changed = sqlx::query(
            "UPDATE accounts SET banned = FALSE, banned_until = NULL, ban_reason = NULL \
             WHERE uuid = $1",
        )
        .bind(&uuid)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Находит аккаунт по UUID (без дефисов).
    pub async fn find_by_uuid(&self, uuid: &str) -> Option<Account> {
        let uuid = normalize_uuid(uuid);
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE uuid = $1");
        let row = sqlx::query(&sql)
            .bind(&uuid)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()?;
        Some(self.attach_cosmetics(row_to_account(&row)).await)
    }

    /// Находит аккаунт по нику.
    pub async fn find_by_name(&self, username: &str) -> Option<Account> {
        let key = username.to_lowercase();
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE username_lower = $1");
        let row = sqlx::query(&sql)
            .bind(&key)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()?;
        Some(self.attach_cosmetics(row_to_account(&row)).await)
    }

    /// Находит аккаунты по никам (пакетный запрос, один SELECT).
    pub async fn find_by_names(&self, names: &[String]) -> Vec<Account> {
        if names.is_empty() {
            return Vec::new();
        }
        let keys: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE username_lower = ANY($1)");
        sqlx::query(&sql)
            .bind(&keys)
            .fetch_all(&self.pool)
            .await
            .map(|rows| rows.iter().map(row_to_account).collect())
            .unwrap_or_default()
    }

    /// PNG-скины для списка ников (пакетно, один SELECT) — источник для
    /// рендера аватарок-лиц на сайте. Ник в нижнем регистре -> PNG.
    pub async fn skin_pngs_for_names(&self, names: &[String]) -> Vec<(String, Vec<u8>)> {
        if names.is_empty() {
            return Vec::new();
        }
        let keys: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
        sqlx::query_as(
            "SELECT username_lower, skin_png FROM accounts \
             WHERE username_lower = ANY($1) AND skin_png IS NOT NULL",
        )
        .bind(&keys)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default()
    }

    /// Список всех аккаунтов (для веб-админки).
    pub async fn all_accounts(&self) -> Result<Vec<Account>, StoreError> {
        let sql = format!("SELECT {ACCOUNT_COLUMNS} FROM accounts ORDER BY username_lower");
        let rows = sqlx::query(&sql).fetch_all(&self.pool).await?;
        Ok(rows.iter().map(row_to_account).collect())
    }

    /// Серверная выборка страницы аккаунтов: поиск, фильтры, сортировка и
    /// пагинация в SQL. Счётчики сводки считаются по всей таблице отдельно,
    /// `total` — по текущим фильтрам.
    pub async fn accounts_page(
        &self,
        request: AccountPageRequest,
    ) -> Result<AccountPage, StoreError> {
        const FILTER_SQL: &str = "\
            ($1::text = '' OR strpos(lower(username), $1::text) > 0 \
                OR ($2::text <> '' AND strpos(replace(lower(uuid), '-', ''), $2::text) > 0)) \
            AND ($3::bool IS NULL OR (role = 'admin') = $3::bool) \
            AND ($4::bool IS NULL OR (banned AND (banned_until IS NULL OR banned_until > NOW())) = $4::bool) \
            AND ($5::bool IS NULL OR (telegram_chat_id IS NOT NULL) = $5::bool) \
            AND ($6::bool IS NULL OR (last_joined_at IS NOT NULL) = $6::bool)";
        let query_lower = request.query.trim().to_lowercase();
        let uuid_query = query_lower.replace('-', "");
        let order = match (request.sort, request.dir) {
            (AccountSortField::Username, SortDirection::Asc) => "username_lower ASC",
            (AccountSortField::Username, SortDirection::Desc) => "username_lower DESC",
            (AccountSortField::Role, SortDirection::Desc) => {
                "(role = 'admin') DESC, username_lower ASC"
            }
            (AccountSortField::Role, SortDirection::Asc) => {
                "(role = 'admin') ASC, username_lower ASC"
            }
            (AccountSortField::Playtime, SortDirection::Desc) => {
                "playtime_seconds DESC, username_lower ASC"
            }
            (AccountSortField::Playtime, SortDirection::Asc) => {
                "playtime_seconds ASC, username_lower ASC"
            }
            (AccountSortField::LastJoined, SortDirection::Desc) => {
                "last_joined_at DESC NULLS LAST, username_lower ASC"
            }
            (AccountSortField::LastJoined, SortDirection::Asc) => {
                "last_joined_at ASC NULLS LAST, username_lower ASC"
            }
        };

        let total: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM accounts WHERE {FILTER_SQL}"))
                .bind(&query_lower)
                .bind(&uuid_query)
                .bind(request.admin_only)
                .bind(request.banned_only)
                .bind(request.telegram_linked_only)
                .bind(request.joined_only)
                .fetch_one(&self.pool)
                .await?;

        let sql = format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE {FILTER_SQL} \
             ORDER BY {order} LIMIT $7 OFFSET $8"
        );
        let rows = sqlx::query(&sql)
            .bind(&query_lower)
            .bind(&uuid_query)
            .bind(request.admin_only)
            .bind(request.banned_only)
            .bind(request.telegram_linked_only)
            .bind(request.joined_only)
            .bind(request.limit)
            .bind(request.offset)
            .fetch_all(&self.pool)
            .await?;

        let summary = sqlx::query(
            "SELECT COUNT(*) AS total_accounts, \
                    COUNT(*) FILTER (WHERE role = 'admin') AS admin_count, \
                    COUNT(*) FILTER (WHERE telegram_chat_id IS NOT NULL) AS telegram_count, \
                    COUNT(*) FILTER (WHERE banned AND (banned_until IS NULL OR banned_until > NOW())) AS banned_count \
             FROM accounts",
        )
        .fetch_one(&self.pool)
        .await?;

        Ok(AccountPage {
            items: rows.iter().map(row_to_account).collect(),
            total,
            total_accounts: summary.get("total_accounts"),
            admin_count: summary.get("admin_count"),
            telegram_count: summary.get("telegram_count"),
            banned_count: summary.get("banned_count"),
        })
    }

    /// Возвращает UUID всех аккаунтов (без дефисов).
    pub async fn all_account_uuids(&self) -> Result<Vec<String>, StoreError> {
        let uuids: Vec<String> = sqlx::query_scalar("SELECT uuid FROM accounts")
            .fetch_all(&self.pool)
            .await?;
        Ok(uuids)
    }

    /// Сохраняет/заменяет скин аккаунта (по UUID без дефисов).
    pub async fn set_skin(&self, uuid: &str, skin: StoredSkin) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        let (cape_png, cape_sha) = match &skin.cape {
            Some(c) => (Some(c.png.clone()), Some(c.sha256.clone())),
            None => (None, None),
        };
        let changed = sqlx::query(
            "UPDATE accounts SET skin_png = $1, skin_model = $2, skin_sha256 = $3,
                    cape_png = $4, cape_sha256 = $5, sync_source = $6 WHERE uuid = $7",
        )
        .bind(skin.png)
        .bind(model_to_str(skin.model))
        .bind(skin.sha256)
        .bind(cape_png)
        .bind(cape_sha)
        .bind(skin.sync_source)
        .bind(&uuid)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Разрешение показывать скин и ник игрока на публичном сайте.
    pub async fn set_site_showcase(&self, uuid: &str, allowed: bool) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        let changed = sqlx::query("UPDATE accounts SET site_showcase = $1 WHERE uuid = $2")
            .bind(allowed)
            .bind(&uuid)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Случайный участник витрины сайта: дал согласие (site_showcase), имеет
    /// скин и не забанен — забаненные с витрины убираем, чтобы сайт не
    /// рекламировал сомнительные ники. `ORDER BY random()` при десятках
    /// согласных игроков дешевле расширения TABLESAMPLE. Плащ возвращается
    /// вместе со скином — 3D-модель на сайте показывает его же.
    pub async fn random_site_showcase(
        &self,
    ) -> Option<SiteShowcasePick> {
        let row: Option<ShowcaseRow> =
            sqlx::query_as(
                "SELECT uuid, username, skin_png, skin_model, cape_png FROM accounts \
                 WHERE site_showcase = TRUE AND skin_png IS NOT NULL \
                   AND (banned = FALSE OR (banned_until IS NOT NULL AND banned_until <= now())) \
                 ORDER BY random() LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten();
        row.map(|(uuid, username, png, model, cape)| SiteShowcasePick {
            uuid,
            username,
            skin_png: png,
            model: str_to_model(model.as_deref().unwrap_or("classic")),
            cape_png: cape,
        })
    }

    /// Находит текстуру (скин или плащ) по SHA-256 для отдачи `/textures/<hash>`.
    pub async fn find_texture_by_hash(&self, hash: &str) -> Option<Vec<u8>> {
        let hash = hash.to_lowercase();
        let skin: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT skin_png FROM accounts WHERE skin_sha256 = $1")
                .bind(&hash)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
        if skin.is_some() {
            return skin;
        }
        sqlx::query_scalar("SELECT cape_png FROM accounts WHERE cape_sha256 = $1")
            .bind(&hash)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
    }

    /// Возвращает список (uuid, source) аккаунтов с включённой синхронизацией скина.
    pub async fn synced_skins(&self) -> Vec<(String, String)> {
        sqlx::query("SELECT uuid, sync_source FROM accounts WHERE sync_source IS NOT NULL")
            .fetch_all(&self.pool)
            .await
            .map(|rows| {
                rows.iter()
                    .map(|r| {
                        (
                            r.get::<String, _>("uuid"),
                            r.get::<String, _>("sync_source"),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    // ───────────────────────── Сессии ─────────────────────────

    /// Создаёт сессию для аккаунта и возвращает bearer-токен.
    /// В БД сохраняется только SHA-256 хеш токена (см. миграцию 0013).
    pub async fn create_session(&self, uuid: &str) -> Result<String, StoreError> {
        let token = random_token();
        let token_hash = to_hex(&Sha256::digest(token.as_bytes()));
        sqlx::query("INSERT INTO sessions (token, account_uuid) VALUES ($1, $2)")
            .bind(&token_hash)
            .bind(normalize_uuid(uuid))
            .execute(&self.pool)
            .await?;
        Ok(token)
    }

    /// Проверяет bearer-токен и возвращает UUID аккаунта, если сессия жива.
    /// В БД хранится только SHA-256 хеш токена, сравниваем строго с хешем:
    /// plaintext-ветка `token = $2` делала сам хеш валидным bearer'ом
    /// (утечка дампа БД = утеча всех сессий) — хеши ровно той формы, что
    /// лежат в таблице, больше не проходят. Сессии старше
    /// `SESSION_TTL_DAYS` считаются протухшими.
    pub async fn validate_session(&self, token: &str) -> Option<String> {
        let token_hash = to_hex(&Sha256::digest(token.as_bytes()));
        // make_interval(days => ...) ждёт int4, а sqlx выводит для i64 тип
        // int8 — prepared statement падает на prepare («function
        // make_interval(days => bigint) does not exist»), и `.ok()` молча
        // превращал это в «сессия недействительна» для ЛЮБОГО токена.
        // Явный каст $3::int закрывает несоответствие.
        sqlx::query_scalar(
            "SELECT account_uuid FROM sessions
             WHERE token = $1
               AND created_at > now() - make_interval(days => $2::int)",
        )
        .bind(&token_hash)
        .bind(SESSION_TTL_DAYS)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
    }

    /// Удаляет сессию (logout).
    pub async fn destroy_session(&self, token: &str) -> Result<(), StoreError> {
        let token_hash = to_hex(&Sha256::digest(token.as_bytes()));
        sqlx::query("DELETE FROM sessions WHERE token = $1")
            .bind(&token_hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Удаляет сессии старше `SESSION_TTL_DAYS`. Возвращает число удалённых.
    pub async fn purge_expired_sessions(&self) -> Result<u64, StoreError> {
        let changed = sqlx::query(
            "DELETE FROM sessions WHERE created_at < now() - make_interval(days => $1::int)",
        )
        .bind(SESSION_TTL_DAYS)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(changed)
    }

    /// Удаляет истёкшие Telegram-challenge любого статуса: живые строки
    /// удаляются при использовании, а «забытые» (аккаунт не логинится)
    /// иначе копились бы вечно.
    pub async fn purge_expired_challenges(&self) -> Result<u64, StoreError> {
        let changed = sqlx::query("DELETE FROM telegram_2fa_codes WHERE expires_at < now()")
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(changed)
    }

    /// Удаляет все сессии аккаунта (например, после смены пароля).
    pub async fn destroy_sessions_for(&self, uuid: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM sessions WHERE account_uuid = $1")
            .bind(normalize_uuid(uuid))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ─────────────────────── join (в памяти) ───────────────────────

    /// Запоминает `join` от клиента: serverId -> accessToken.
    pub fn record_join(&self, server_id: &str, access_token: &str) {
        let mut joins = self.joins.write().unwrap();
        joins.retain(|_, r| r.created.elapsed() < JOIN_TTL);
        // Потолок против спама hasJoined: без него флуд валидной сессией
        // набивал бы карту до исчерпания памяти между TTL-чистками.
        if joins.len() >= MAX_PENDING_JOINS {
            return;
        }
        joins.insert(
            server_id.to_string(),
            JoinRecord {
                access_token: access_token.to_string(),
                created: Instant::now(),
            },
        );
    }

    /// Возвращает accessToken по `serverId`, если запись свежая.
    pub fn join_access_token(&self, server_id: &str) -> Option<String> {
        let joins = self.joins.read().unwrap();
        joins
            .get(server_id)
            .filter(|r| r.created.elapsed() < JOIN_TTL)
            .map(|r| r.access_token.clone())
    }

    // ─────────────────────── статистика ───────────────────────

    /// Возвращает `(playtime_seconds, last_joined_at)` для аккаунта.
    pub async fn get_playtime(
        &self,
        uuid: &str,
    ) -> Result<(i64, Option<OffsetDateTime>), StoreError> {
        let row =
            sqlx::query("SELECT playtime_seconds, last_joined_at FROM accounts WHERE uuid = $1")
                .bind(normalize_uuid(uuid))
                .fetch_one(&self.pool)
                .await?;
        Ok((row.get("playtime_seconds"), row.get("last_joined_at")))
    }

    /// Пакетная статистика по списку UUID: один SELECT вместо запроса на
    /// каждый аккаунт. Отсутствующие UUID просто не попадают в ответ.
    pub async fn playtime_batch(
        &self,
        uuids: &[String],
    ) -> Result<HashMap<String, (i64, Option<OffsetDateTime>)>, StoreError> {
        if uuids.is_empty() {
            return Ok(HashMap::new());
        }
        let keys: Vec<String> = uuids.iter().map(|uuid| normalize_uuid(uuid)).collect();
        let rows = sqlx::query(
            "SELECT uuid, playtime_seconds, last_joined_at FROM accounts WHERE uuid = ANY($1)",
        )
        .bind(&keys)
        .fetch_all(&self.pool)
        .await?;
        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let uuid = normalize_uuid(&row.get::<String, _>("uuid"));
            out.insert(
                uuid,
                (
                    row.get::<i64, _>("playtime_seconds"),
                    row.get::<Option<OffsetDateTime>, _>("last_joined_at"),
                ),
            );
        }
        Ok(out)
    }

    /// Устанавливает абсолютное время игры (в секундах) из статистики Minecraft.
    /// Minecraft отдаёт lifetime-счётчик (за всё время), а live-колонка
    /// `playtime_seconds` должна показывать текущий сезон: live = lifetime -
    /// baseline. lifetime при этом не убывает (GREATEST). Все выражения SET
    /// в PostgreSQL вычисляются от старых значений строки, поэтому формула
    /// нового lifetime повторена в обоих присваиваниях.
    /// Абсолютная синхронизация времени игры из stats-файла SFTP.
    ///
    /// Модель эпох: пока X из stats-файла меньше lifetime (рекорд), идёт
    /// текущая эпоха (мир нового сезона) — baseline держится на
    /// `lifetime - X`, live = X. Как только X дотягивается до lifetime,
    /// рекорд начинает расти и live = X - baseline живёт обычной жизнью.
    /// Это покрывает и новый сезон (X мал, baseline после архивации =
    /// lifetime, live раньше застревал на нуле до догона рекорда), и
    /// старый мир (X = lifetime — ветка тождественна прежнему поведению).
    pub async fn set_playtime_absolute(&self, uuid: &str, seconds: i64) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE accounts
             SET lifetime_playtime_seconds = GREATEST(lifetime_playtime_seconds, $2),
                 baseline_playtime_seconds = CASE
                     WHEN $2 < lifetime_playtime_seconds
                     THEN lifetime_playtime_seconds - $2
                     ELSE baseline_playtime_seconds
                 END,
                 playtime_seconds = CASE
                     WHEN $2 < lifetime_playtime_seconds THEN $2
                     ELSE GREATEST(GREATEST(lifetime_playtime_seconds, $2) - baseline_playtime_seconds, 0)
                 END
             WHERE uuid = $1",
        )
        .bind(normalize_uuid(uuid))
        .bind(seconds)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Вручную (админом) задаёт live-время игры ровно как указано: можно и
    /// уменьшить, и обнулить. lifetime подтягивается до baseline + X, чтобы
    /// инвариант live = lifetime - baseline не сломался на следующем тике
    /// синхронизации (ручное значение работает как нижняя граница).
    /// Возвращает false, если аккаунт с таким uuid не найден.
    pub async fn set_playtime_manual(
        &self,
        uuid: &str,
        seconds: i64,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "UPDATE accounts
             SET playtime_seconds = $2,
                 lifetime_playtime_seconds = baseline_playtime_seconds + $2
             WHERE uuid = $1",
        )
        .bind(normalize_uuid(uuid))
        .bind(seconds)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Устанавливает абсолютные значения статистики Minecraft.
    /// Minecraft отдаёт lifetime-счётчики (за всё время), а live-колонки
    /// должны показывать текущий сезон: live = lifetime - baseline.
    /// Все выражения SET в PostgreSQL вычисляются от старых значений
    /// строки, поэтому формула нового lifetime повторена в обоих
    /// присваиваниях каждой метрики.
    /// Абсолютная синхронизация deaths/blocks/distance из stats-файла.
    /// Модель эпох — та же, что в `set_playtime_absolute`: каждая метрика
    /// независимо — пока X ниже lifetime, baseline = lifetime - X.
    pub async fn set_player_stats_absolute(
        &self,
        uuid: &str,
        deaths: i64,
        blocks_mined: i64,
        distance_cm: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE accounts
             SET lifetime_deaths = GREATEST(lifetime_deaths, $2),
                 baseline_deaths = CASE
                     WHEN $2 < lifetime_deaths THEN lifetime_deaths - $2 ELSE baseline_deaths END,
                 deaths = CASE
                     WHEN $2 < lifetime_deaths THEN $2
                     ELSE GREATEST(GREATEST(lifetime_deaths, $2) - baseline_deaths, 0) END,
                 lifetime_blocks_mined = GREATEST(lifetime_blocks_mined, $3),
                 baseline_blocks_mined = CASE
                     WHEN $3 < lifetime_blocks_mined THEN lifetime_blocks_mined - $3
                     ELSE baseline_blocks_mined END,
                 blocks_mined = CASE
                     WHEN $3 < lifetime_blocks_mined THEN $3
                     ELSE GREATEST(GREATEST(lifetime_blocks_mined, $3) - baseline_blocks_mined, 0) END,
                 lifetime_distance_cm = GREATEST(lifetime_distance_cm, $4),
                 baseline_distance_cm = CASE
                     WHEN $4 < lifetime_distance_cm THEN lifetime_distance_cm - $4
                     ELSE baseline_distance_cm END,
                 distance_cm = CASE
                     WHEN $4 < lifetime_distance_cm THEN $4
                     ELSE GREATEST(GREATEST(lifetime_distance_cm, $4) - baseline_distance_cm, 0) END
             WHERE uuid = $1",
        )
        .bind(normalize_uuid(uuid))
        .bind(deaths)
        .bind(blocks_mined)
        .bind(distance_cm)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Отмечает подтверждённый сервером заход игрока (`hasJoined`).
    pub async fn mark_server_joined(&self, uuid: &str) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE accounts
             SET last_joined_at = now()
             WHERE uuid = $1",
        )
        .bind(normalize_uuid(uuid))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ─────────────────── Бейджи и градиенты ───────────────────

    /// Список всех бейджей.
    pub async fn list_badges(&self) -> Result<Vec<Badge>, StoreError> {
        let rows =
            sqlx::query("SELECT id, emoji, label, description, color, bold FROM badges ORDER BY id")
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .iter()
            .map(|r| Badge {
                id: r.get("id"),
                emoji: r.get("emoji"),
                label: r.get("label"),
                description: r.get("description"),
                color: r.get("color"),
                bold: r.get("bold"),
            })
            .collect())
    }

    /// Создать бейдж.
    pub async fn create_badge(
        &self,
        emoji: &str,
        label: &str,
        description: &str,
        color: &str,
        bold: bool,
    ) -> Result<Badge, StoreError> {
        let emoji = strip_vs16(emoji);
        let row = sqlx::query(
            "INSERT INTO badges (emoji, label, description, color, bold) VALUES ($1, $2, $3, $4, $5) RETURNING id, emoji, label, description, color, bold",
        )
        .bind(&emoji)
        .bind(label)
        .bind(description)
        .bind(color)
        .bind(bold)
        .fetch_one(&self.pool)
        .await?;
        Ok(Badge {
            id: row.get("id"),
            emoji: row.get("emoji"),
            label: row.get("label"),
            description: row.get("description"),
            color: row.get("color"),
            bold: row.get("bold"),
        })
    }

    /// Обновить бейдж.
    pub async fn update_badge(
        &self,
        id: i32,
        emoji: &str,
        label: &str,
        description: &str,
        color: &str,
        bold: Option<bool>,
    ) -> Result<(), StoreError> {
        let emoji = strip_vs16(emoji);
        sqlx::query(
            "UPDATE badges SET emoji = $2, label = $3, description = $4, color = $5, bold = COALESCE($6, bold) WHERE id = $1",
        )
        .bind(id)
        .bind(&emoji)
        .bind(label)
        .bind(description)
        .bind(color)
        .bind(bold)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Удалить бейдж.
    pub async fn delete_badge(&self, id: i32) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM badges WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Список всех градиентов.
    pub async fn list_gradients(&self) -> Result<Vec<Gradient>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, label, description, color_start, color_end, bold FROM gradients ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| Gradient {
                id: r.get("id"),
                label: r.get("label"),
                description: r.get("description"),
                color_start: r.get("color_start"),
                color_end: r.get("color_end"),
                bold: r.get("bold"),
            })
            .collect())
    }

    /// Создать градиент.
    pub async fn create_gradient(
        &self,
        label: &str,
        description: &str,
        color_start: &str,
        color_end: &str,
        bold: bool,
    ) -> Result<Gradient, StoreError> {
        let row = sqlx::query(
            "INSERT INTO gradients (label, description, color_start, color_end, bold) VALUES ($1, $2, $3, $4, $5) RETURNING id, label, description, color_start, color_end, bold",
        )
        .bind(label)
        .bind(description)
        .bind(color_start)
        .bind(color_end)
        .bind(bold)
        .fetch_one(&self.pool)
        .await?;
        Ok(Gradient {
            id: row.get("id"),
            label: row.get("label"),
            description: row.get("description"),
            color_start: row.get("color_start"),
            color_end: row.get("color_end"),
            bold: row.get("bold"),
        })
    }

    /// Обновить градиент.
    pub async fn update_gradient(
        &self,
        id: i32,
        label: &str,
        description: &str,
        color_start: &str,
        color_end: &str,
        bold: Option<bool>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE gradients SET label = $2, description = $3, color_start = $4, color_end = $5, bold = COALESCE($6, bold) WHERE id = $1",
        )
            .bind(id)
            .bind(label)
            .bind(description)
            .bind(color_start)
            .bind(color_end)
            .bind(bold)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Удалить градиент.
    pub async fn delete_gradient(&self, id: i32) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM gradients WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Доступные бейджи для игрока.
    pub async fn player_available_badges(&self, uuid: &str) -> Result<Vec<Badge>, StoreError> {
        let rows = sqlx::query(
            "SELECT b.id, b.emoji, b.label, b.description, b.color, b.bold
             FROM badges b
             INNER JOIN player_badges pb ON pb.badge_id = b.id
             WHERE pb.account_uuid = $1
             ORDER BY b.id",
        )
        .bind(normalize_uuid(uuid))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| Badge {
                id: r.get("id"),
                emoji: r.get("emoji"),
                label: r.get("label"),
                description: r.get("description"),
                color: r.get("color"),
                bold: r.get("bold"),
            })
            .collect())
    }

    /// Установить доступные бейджи игрока (полная замена).
    pub async fn set_player_badges(&self, uuid: &str, badge_ids: &[i32]) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        // Транзакция: DELETE + N INSERT. Сбой посередине оставлял игрока
        // вообще без выданных бейджей (частичное применение).
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM player_badges WHERE account_uuid = $1")
            .bind(&uuid)
            .execute(&mut *tx)
            .await?;
        for &id in badge_ids {
            sqlx::query("INSERT INTO player_badges (account_uuid, badge_id) VALUES ($1, $2)")
                .bind(&uuid)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Доступные градиенты для игрока.
    pub async fn player_available_gradients(
        &self,
        uuid: &str,
    ) -> Result<Vec<Gradient>, StoreError> {
        let rows = sqlx::query(
            "SELECT g.id, g.label, g.description, g.color_start, g.color_end, g.bold
             FROM gradients g
             INNER JOIN player_gradients pg ON pg.gradient_id = g.id
             WHERE pg.account_uuid = $1
             ORDER BY g.id",
        )
        .bind(normalize_uuid(uuid))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| Gradient {
                id: r.get("id"),
                label: r.get("label"),
                description: r.get("description"),
                color_start: r.get("color_start"),
                color_end: r.get("color_end"),
                bold: r.get("bold"),
            })
            .collect())
    }

    /// Установить доступные градиенты игрока (полная замена).
    pub async fn set_player_gradients(
        &self,
        uuid: &str,
        gradient_ids: &[i32],
    ) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        // Транзакция — как у set_player_badges: без неё сбой посередине
        // оставлял частично применённый набор.
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM player_gradients WHERE account_uuid = $1")
            .bind(&uuid)
            .execute(&mut *tx)
            .await?;
        for &id in gradient_ids {
            sqlx::query("INSERT INTO player_gradients (account_uuid, gradient_id) VALUES ($1, $2)")
                .bind(&uuid)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Установить активные бейдж и градиент игрока.
    /// Бейдж/градиент должны быть выданы игроку (`player_badges` / `player_gradients`),
    /// иначе — `NotFound` (нельзя активировать чужой id).
    pub async fn set_active_customization(
        &self,
        uuid: &str,
        badge_id: Option<i32>,
        gradient_id: Option<i32>,
    ) -> Result<(), StoreError> {
        let uuid = normalize_uuid(uuid);
        if let Some(id) = badge_id {
            let owned: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                     SELECT 1 FROM player_badges
                     WHERE account_uuid = $1 AND badge_id = $2
                 )",
            )
            .bind(&uuid)
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
            if !owned {
                return Err(StoreError::NotFound);
            }
        }
        if let Some(id) = gradient_id {
            let owned: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                     SELECT 1 FROM player_gradients
                     WHERE account_uuid = $1 AND gradient_id = $2
                 )",
            )
            .bind(&uuid)
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
            if !owned {
                return Err(StoreError::NotFound);
            }
        }
        sqlx::query(
            "UPDATE accounts SET active_badge_id = $2, active_gradient_id = $3 WHERE uuid = $1",
        )
        .bind(&uuid)
        .bind(badge_id)
        .bind(gradient_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Lookup кастомизации для списка ников (для серверного мода).
    pub async fn server_customization_lookup(
        &self,
        names: &[String],
    ) -> Result<
        std::collections::HashMap<String, (Option<Badge>, Option<Gradient>, Option<String>)>,
        StoreError,
    > {
        let lower_names: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
        let rows = sqlx::query(
            "SELECT a.username,
                    b.id AS badge_id, b.emoji AS badge_emoji, b.label AS badge_label,
                    b.description AS badge_description, b.color AS badge_color, b.bold AS badge_bold,
                    g.id AS gradient_id, g.label AS gradient_label,
                    g.description AS gradient_description,
                    g.color_start AS gradient_color_start, g.color_end AS gradient_color_end, g.bold AS gradient_bold
             FROM accounts a
             LEFT JOIN badges b ON b.id = a.active_badge_id
             LEFT JOIN gradients g ON g.id = a.active_gradient_id
             WHERE a.username_lower = ANY($1)",
        )
        .bind(&lower_names)
        .fetch_all(&self.pool)
        .await?;

        let mut result = std::collections::HashMap::new();
        for row in rows {
            let username: String = row.get("username");
            let badge = row.get::<Option<i32>, _>("badge_id").map(|id| Badge {
                id,
                emoji: row.get("badge_emoji"),
                label: row.get("badge_label"),
                description: row.get("badge_description"),
                color: row.get("badge_color"),
                bold: row.get("badge_bold"),
            });
            let gradient = row.get::<Option<i32>, _>("gradient_id").map(|id| Gradient {
                id,
                label: row.get("gradient_label"),
                description: row.get("gradient_description"),
                color_start: row.get("gradient_color_start"),
                color_end: row.get("gradient_color_end"),
                bold: row.get("gradient_bold"),
            });

            let name_color = gradient.as_ref().map(|g| g.color_start.clone());
            result.insert(username, (badge, gradient, name_color));
        }
        Ok(result)
    }

    /// Подгружает объекты бейджа/градиента по active_*_id.
    async fn attach_cosmetics(&self, mut account: Account) -> Account {
        if account.active_badge_id.is_none() && account.active_gradient_id.is_none() {
            return account;
        }

        let row = sqlx::query(
            "SELECT b.id AS badge_id, b.emoji AS badge_emoji, b.label AS badge_label,
                    b.description AS badge_description, b.color AS badge_color, b.bold AS badge_bold,
                    g.id AS gradient_id, g.label AS gradient_label,
                    g.description AS gradient_description,
                    g.color_start AS gradient_color_start, g.color_end AS gradient_color_end, g.bold AS gradient_bold
             FROM (SELECT $1::INT AS badge_id, $2::INT AS gradient_id) ids
             LEFT JOIN badges b ON b.id = ids.badge_id
             LEFT JOIN gradients g ON g.id = ids.gradient_id",
        )
        .bind(account.active_badge_id)
        .bind(account.active_gradient_id)
        .fetch_optional(&self.pool)
        .await;

        if let Ok(Some(row)) = row {
            account.active_badge = row.get::<Option<i32>, _>("badge_id").map(|id| Badge {
                id,
                emoji: row.get("badge_emoji"),
                label: row.get("badge_label"),
                description: row.get("badge_description"),
                color: row.get("badge_color"),
                bold: row.get("badge_bold"),
            });
            account.active_gradient = row.get::<Option<i32>, _>("gradient_id").map(|id| Gradient {
                id,
                label: row.get("gradient_label"),
                description: row.get("gradient_description"),
                color_start: row.get("gradient_color_start"),
                color_end: row.get("gradient_color_end"),
                bold: row.get("gradient_bold"),
            });
        }
        account
    }
}

fn row_to_news(row: &PgRow) -> NewsPost {
    NewsPost {
        id: row.get("id"),
        title: row.get("title"),
        markdown: row.get("markdown"),
        author_name: row.get("author_name"),
        pinned: row.get("pinned"),
        created_at: format_timestamp(row.get("created_at")),
        updated_at: format_timestamp(row.get("updated_at")),
    }
}

fn row_to_season(row: &PgRow) -> SeasonRow {
    let status: String = row.get("status");
    // Число игроков снимка имеет смысл только у архивированных сезонов.
    let accounts_count = if status == "archived" {
        row.get("accounts_count")
    } else {
        None
    };
    SeasonRow {
        id: row.get("id"),
        name: row.get("name"),
        status,
        started_at: row
            .get::<Option<OffsetDateTime>, _>("started_at")
            .map(format_timestamp),
        ended_at: row
            .get::<Option<OffsetDateTime>, _>("ended_at")
            .map(format_timestamp),
        accounts_count,
    }
}

fn row_to_guide(row: &PgRow) -> Guide {
    Guide {
        id: row.get("id"),
        slug: row.get("slug"),
        title: row.get("title"),
        excerpt: row.get("excerpt"),
        category: row.get("category"),
        markdown: row.get("markdown"),
        author_name: row.get("author_name"),
        published: row.get("published"),
        created_at: format_timestamp(row.get("created_at")),
        updated_at: format_timestamp(row.get("updated_at")),
    }
}

fn news_summary(news: &NewsPost) -> protocol::NewsSummary {
    protocol::NewsSummary {
        id: news.id,
        title: news.title.clone(),
        excerpt: news_excerpt(&news.markdown),
        author_name: news.author_name.clone(),
        pinned: news.pinned,
        created_at: news.created_at.clone(),
        updated_at: news.updated_at.clone(),
    }
}

/// Компактный plain-text фрагмент для главного экрана. Полный Markdown
/// остаётся в ленте и не передаётся вместе с её кратким состоянием.
fn news_excerpt(markdown: &str) -> String {
    const MAX_CHARS: usize = 220;
    let text = markdown
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches('#')
                .trim_start_matches(['-', '*', ' '])
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for ch in text.chars().take(MAX_CHARS) {
        out.push(ch);
    }
    if text.chars().count() > MAX_CHARS {
        out.push('…');
    }
    out
}

pub(crate) fn format_timestamp(value: OffsetDateTime) -> String {
    value.format(&Rfc3339).unwrap_or_else(|_| value.to_string())
}

fn row_to_account(row: &PgRow) -> Account {
    let skin_png: Option<Vec<u8>> = row.get("skin_png");
    let skin = skin_png.map(|png| {
        let model = row
            .get::<Option<String>, _>("skin_model")
            .as_deref()
            .map(str_to_model)
            .unwrap_or_default();
        let sha256 = row
            .get::<Option<String>, _>("skin_sha256")
            .unwrap_or_default();
        let cape = row
            .get::<Option<Vec<u8>>, _>("cape_png")
            .map(|cape_png| StoredCape {
                sha256: row
                    .get::<Option<String>, _>("cape_sha256")
                    .unwrap_or_default(),
                png: cape_png,
            });
        StoredSkin {
            png,
            model,
            sha256,
            cape,
            sync_source: row.get("sync_source"),
        }
    });
    Account {
        uuid: row.get("uuid"),
        username: row.get("username"),
        password_hash: row.get("password_hash"),
        telegram_chat_id: row.get("telegram_chat_id"),
        role: Role::from_str(&row.get::<String, _>("role")),
        skin,
        ban: if row.get::<bool, _>("banned") {
            Some(Ban {
                until: row.get("banned_until"),
                reason: row.get("ban_reason"),
            })
        } else {
            None
        },
        active_badge_id: row.get("active_badge_id"),
        active_gradient_id: row.get("active_gradient_id"),
        active_badge: None,
        active_gradient: None,
        news_seen_at: row.get("news_seen_at"),
        site_showcase: row.get("site_showcase"),
    }
}

fn model_to_str(model: SkinModel) -> &'static str {
    match model {
        SkinModel::Classic => "classic",
        SkinModel::Slim => "slim",
    }
}

fn str_to_model(s: &str) -> SkinModel {
    match s {
        "slim" => SkinModel::Slim,
        _ => SkinModel::Classic,
    }
}

pub(crate) fn normalize_uuid(uuid: &str) -> String {
    uuid.replace('-', "").to_lowercase()
}

/// Гонка «check-then-insert» на ник: конкурентная вставка бьёт в unique
/// `accounts_username_lower_key` — маппим её в человекочитаемое NameTaken
/// вместо 500.
fn unique_name_taken(e: sqlx::Error) -> StoreError {
    match e {
        sqlx::Error::Database(database)
            if database.constraint() == Some("accounts_username_lower_key") =>
        {
            StoreError::NameTaken
        }
        other => StoreError::from(other),
    }
}

/// UUID v4 без дефисов в нижнем регистре (формат Mojang).
fn random_uuid_no_dashes() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Непредсказуемый bearer-токен для API-сессии.
fn random_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    to_hex(&bytes)
}

/// Фиктивный Argon2-хеш для выравнивания времени ответа «логин не найден»
/// с «неверный пароль» (см. `login`). Генерируется один раз на процесс.
static DUMMY_PASSWORD_HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn dummy_password_hash() -> &'static str {
    DUMMY_PASSWORD_HASH.get_or_init(|| hash_password("stardust-dummy-verify"))
}

/// Хеш пароля через Argon2id.
fn hash_password(password: &str) -> String {
    use argon2::{
        password_hash::{rand_core::OsRng, SaltString},
        Argon2, PasswordHasher,
    };

    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .expect("argon2 hashing should not fail")
        .to_string()
}

fn verify_password(password: &str, stored: &str) -> bool {
    if is_legacy_sha256_hash(stored) {
        let (salt_hex, expected) = stored
            .split_once(':')
            .expect("legacy sha256 hash must contain ':'");
        let actual = digest_with_salt(password, salt_hex);
        return constant_time_eq(actual.as_bytes(), expected.as_bytes());
    }

    verify_argon2_password(password, stored)
}

fn is_legacy_sha256_hash(stored: &str) -> bool {
    let Some((salt_hex, hash_hex)) = stored.split_once(':') else {
        return false;
    };
    salt_hex.len() == 32
        && hash_hex.len() == 64
        && salt_hex.chars().all(|c| c.is_ascii_hexdigit())
        && hash_hex.chars().all(|c| c.is_ascii_hexdigit())
}

fn verify_argon2_password(password: &str, stored: &str) -> bool {
    use argon2::{password_hash::PasswordHash, Argon2, PasswordVerifier};
    PasswordHash::new(stored)
        .ok()
        .and_then(|parsed_hash| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed_hash)
                .ok()
        })
        .is_some()
}

fn digest_with_salt(password: &str, salt_hex: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt_hex.as_bytes());
    hasher.update(password.as_bytes());
    to_hex(&hasher.finalize())
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
