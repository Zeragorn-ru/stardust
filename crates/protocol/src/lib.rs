//! Общие типы протокола: формат манифеста сборки и контракты API,
//! разделяемые лаунчером, auth-сервером и admin-сервисом.

use serde::{Deserialize, Serialize};

/// Режим доступа к игровому серверу и публичный комментарий для игроков.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceStatus {
    pub enabled: bool,
    pub comment: String,
}

pub const MAINTENANCE_COMMENT_MAX_CHARS: usize = 280;

/// Краткая карточка новости для кнопки лаунчера.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewsSummary {
    pub id: i64,
    pub title: String,
    pub excerpt: String,
    pub author_name: String,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Полная новость. Markdown не содержит HTML и рендерится клиентом безопасно.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewsPost {
    pub id: i64,
    pub title: String,
    pub markdown: String,
    pub author_name: String,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Лёгкий ответ для главного экрана: закреплённая новость либо последняя.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewsHighlight {
    pub featured: Option<NewsSummary>,
    pub latest_updated_at: Option<String>,
}

/// Публичный гайд и его Markdown-содержимое.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoinTransaction {
    pub id: i64,
    pub amount: i64,
    pub reason: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoinAccount {
    pub balance: i64,
    pub history: Vec<CoinTransaction>,
}

/// Одна строка публичного лидерборда.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaderboardEntry {
    pub rank: i64,
    pub username: String,
    pub value: i64,
}

/// Публичные лидерборды, ограниченные сервером по размеру.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Leaderboards {
    pub playtime: Vec<LeaderboardEntry>,
    pub deaths: Vec<LeaderboardEntry>,
    pub blocks_mined: Vec<LeaderboardEntry>,
    pub distance: Vec<LeaderboardEntry>,
}

/// На какой стороне нужен файл сборки.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// Только клиент (напр. оптимизационные/визуальные моды).
    Client,
    /// Только сервер (напр. серверные плагины ядра).
    Server,
    /// И клиент, и сервер.
    Both,
}

impl Side {
    /// Нужен ли файл на клиенте.
    pub fn on_client(self) -> bool {
        matches!(self, Side::Client | Side::Both)
    }

    /// Нужен ли файл на сервере.
    pub fn on_server(self) -> bool {
        matches!(self, Side::Server | Side::Both)
    }
}

/// Категория файла сборки.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Mod,
    Config,
    Resource,
    Other,
}

/// Один файл сборки.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    /// Путь относительно корня `.minecraft` (напр. `mods/sodium.jar`).
    pub path: String,
    /// URL для скачивания.
    pub url: String,
    /// SHA-1 содержимого (hex).
    pub sha1: String,
    /// Размер в байтах.
    pub size: u64,
    pub side: Side,
    pub kind: FileKind,
    /// Затирать ли локальную версию файла при обновлении.
    /// Для конфигов обычно `false`, чтобы не терять пользовательские правки.
    #[serde(default = "default_true")]
    pub overwrite: bool,
    /// Опциональный ли это мод: игрок может включать/выключать его в лаунчере.
    /// Для обязательных файлов (ядро, конфиги) — `false`.
    #[serde(default)]
    pub optional: bool,
    /// Если файл опциональный — включён ли он по умолчанию у нового игрока.
    #[serde(default = "default_true", rename = "enabledByDefault")]
    pub enabled_by_default: bool,
    /// Стабильный идентификатор опционального мода — по нему лаунчер хранит
    /// выбор игрока (вкл/выкл). Обычно modid или slug. Только для `optional`.
    #[serde(default, rename = "modId", skip_serializing_if = "Option::is_none")]
    pub mod_id: Option<String>,
    /// Человекочитаемое имя для списка модов в лаунчере.
    #[serde(
        default,
        rename = "displayName",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<String>,
    /// Короткое описание мода для UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `modId` других опциональных модов, с которыми этот мод конфликтует
    /// (взаимоисключающие пары вроде Distant Horizons ↔ Voxy).
    #[serde(
        default,
        rename = "conflictsWith",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub conflicts_with: Vec<String>,
    /// Профили, в которых состоит этот опциональный мод (ключи из
    /// `Manifest.mod_profiles`). Пустой список — «общий» мод, есть во всех
    /// профилях. Позволяет собрать из одной сборки пресеты вроде
    /// «Производительность» (без шейдеров/графомодов) и «Качество» (полный).
    #[serde(default, rename = "profiles", skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
}

fn default_true() -> bool {
    true
}

/// Описание используемого загрузчика модов.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoaderInfo {
    /// Версия Minecraft, напр. `1.21.1`.
    pub minecraft: String,
    /// Тип загрузчика.
    pub kind: LoaderKind,
    /// Версия загрузчика.
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoaderKind {
    Vanilla,
    Fabric,
    Quilt,
    Forge,
    NeoForge,
}

/// Манифест сборки. Лаунчер скачивает его и синхронизирует файлы.
///
/// Клиентский манифест содержит только файлы со `side ∈ {client, both}`;
/// серверная часть формируется из `side ∈ {server, both}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// Постоянный идентификатор сборки; старые серверы его не передают.
    #[serde(default, rename = "buildId", skip_serializing_if = "Option::is_none")]
    pub build_id: Option<i64>,
    /// Имя сборки (для отображения).
    #[serde(default)]
    pub name: String,
    /// Версия сборки (семвер или дата-билд).
    pub version: String,
    pub loader: LoaderInfo,
    pub files: Vec<FileEntry>,
    /// Политика сторонних модов, если сервер её публикует.
    #[serde(
        default,
        rename = "externalModPolicy",
        skip_serializing_if = "Option::is_none"
    )]
    pub external_mod_policy: Option<ExternalModPolicy>,
    /// Мета-описания профилей модов (пресетов «Производительность»/«Качество»),
    /// публикуемые сборкой. Ключ профиля в `FileEntry.profiles` совпадает с
    /// `ModProfile.key`.
    #[serde(default, rename = "modProfiles", skip_serializing_if = "Vec::is_empty")]
    pub mod_profiles: Vec<ModProfile>,
}

/// Описание профиля опциональных модов для UI лаунчера.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModProfile {
    /// Стабильный ключ (используется в `FileEntry.profiles` и выборах игрока).
    pub key: String,
    /// Человекочитаемое имя (напр. «Производительность»).
    pub name: String,
    /// Короткое описание для лаунчера, если задано.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Политика сторонних модов для лаунчера и серверной проверки. Блок-лист —
/// общий для всех игроков. Индивидуальный запрет (режим «непослушных
/// игроков») больше не здесь: он per-player и приходит лаунчеру отдельно
/// по токену игрока (`GET /api/external-policy` на auth-server).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalModPolicy {
    pub allowlist: Vec<ExternalModAllowlistEntry>,
    pub block_rules: Vec<ExternalModBlockRule>,
}

/// Разрешённый сторонний мод.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalModAllowlistEntry {
    pub id: i64,
    pub mod_id: String,
    pub jar_name: String,
    pub sha256: String,
    pub created_at: String,
}

/// Правило блокировки стороннего мода. Достаточно одного из условий.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalModBlockRule {
    pub id: i64,
    pub sha256: Option<String>,
    pub name_substring: Option<String>,
    pub created_at: String,
}

impl Manifest {
    /// Опциональные моды клиентской части — для экрана управления в лаунчере.
    pub fn optional_client_mods(&self) -> impl Iterator<Item = &FileEntry> {
        self.files
            .iter()
            .filter(|f| f.optional && f.side.on_client())
    }

    /// Файлы, нужные клиенту.
    pub fn client_files(&self) -> impl Iterator<Item = &FileEntry> {
        self.files.iter().filter(|f| f.side.on_client())
    }

    /// Файлы, нужные серверу.
    pub fn server_files(&self) -> impl Iterator<Item = &FileEntry> {
        self.files.iter().filter(|f| f.side.on_server())
    }
}

/// Профиль игрока, возвращаемый auth-сервером после логина.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerProfile {
    /// UUID без дефисов (формат Mojang). Генерируется сервером при регистрации.
    pub id: String,
    /// Имя игрока.
    pub name: String,
    /// Активный бейдж (эмодзи-префикс), если выбран.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_badge: Option<Badge>,
    /// Активный градиент (раскраска ника), если выбран.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_gradient: Option<Gradient>,
    /// Активная блокировка входа на Minecraft-сервер. Лаунчер всё ещё доступен.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ban: Option<BanInfo>,
    /// Время последней прочитанной новости (ISO).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub news_seen_at: Option<String>,
}

/// Информация об активном бане, которую можно показать игроку в лаунчере.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BanInfo {
    /// `None` — бан навсегда.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banned_until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Бейдж — эмодзи-префикс перед ником в TAB.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Badge {
    pub id: i32,
    pub emoji: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub color: String,
    #[serde(default)]
    pub bold: bool,
}

/// Градиент — раскраска ника от одного цвета к другому.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gradient {
    pub id: i32,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub color_start: String,
    pub color_end: String,
    #[serde(default)]
    pub bold: bool,
}

/// Полная информация о кастомизации игрока для лаунчера.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerCustomization {
    pub available_badges: Vec<Badge>,
    pub available_gradients: Vec<Gradient>,
    pub active_badge_id: Option<i32>,
    pub active_gradient_id: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_badge_ids: Option<Vec<i32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_gradient_ids: Option<Vec<i32>>,
}

/// Данные кастомизации для серверного мода (TAB integration).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerPlayerCustomization {
    pub badge: Option<String>,
    pub badge_label: Option<String>,
    pub badge_description: Option<String>,
    pub badge_color: Option<String>,
    #[serde(default)]
    pub badge_bold: bool,
    pub name_color: Option<String>,
    pub gradient_label: Option<String>,
    pub gradient_description: Option<String>,
    pub gradient_start: Option<String>,
    pub gradient_end: Option<String>,
    #[serde(default)]
    pub gradient_bold: bool,
}

/// Учётные данные для входа/регистрации (логин по нику, без почты).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

/// Успешный ответ на логин/регистрацию.
///
/// `token` — временный токен сессии. Лаунчер хранит его в памяти и использует
/// для действий владельца аккаунта: загрузка/импорт скина, позже — запуск игры.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthResponse {
    pub profile: PlayerProfile,
    pub token: String,
}

/// Результат входа: либо сразу сессия, либо требование второго фактора.
///
/// Внутренне тегирован полем `status`. При `two_factor_required` лаунчер
/// показывает поле ввода кода и затем шлёт код на `/api/login/2fa` с тем же
/// `challenge`. Если у аккаунта Telegram не привязан — сервер возвращает
/// `ok` сразу (2FA неприменима).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum LoginResult {
    /// Вход завершён, выдана сессия.
    Ok(AuthResponse),
    /// Нужен код из Telegram. `challenge` предъявляется на шаге подтверждения.
    TwoFactorRequired {
        challenge: String,
        /// Подсказка, куда отправлен код (напр. «отправлен в Telegram»).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        /// Можно ли подтвердить вход кнопкой в Telegram (без ввода кода).
        /// Лаунчер тогда опрашивает `/api/login/2fa/status`.
        #[serde(rename = "buttonApproval", default)]
        button_approval: bool,
    },
}

/// Запрос подтверждения второго фактора: `challenge` из `LoginResult` и код.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TwoFactorRequest {
    pub challenge: String,
    pub code: String,
}

/// Запрос статуса challenge (для подтверждения кнопкой). Лаунчер периодически
/// опрашивает сервер, пока пользователь не нажмёт кнопку в Telegram.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChallengeStatusRequest {
    pub challenge: String,
}

/// Статус challenge при опросе кнопочного подтверждения.
///
/// Тегирован полем `status`. `approved` несёт готовую сессию (для входа) —
/// при сбросе пароля поле `auth` отсутствует и нужно вызвать reset-эндпоинт.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ChallengeStatus {
    /// Пользователь ещё не ответил — продолжать опрос.
    Pending,
    /// Подтверждено кнопкой «Это я».
    Approved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth: Option<AuthResponse>,
    },
    /// Отклонено кнопкой «Это не я».
    Denied,
    /// Истёк срок или challenge не найден — начать заново.
    Expired,
}

/// Запрос входа без пароля: только ник. Подтверждается кнопкой в Telegram.
/// Возвращает `LoginResult::TwoFactorRequired { button_approval: true }`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordlessLoginRequest {
    pub username: String,
}

#[cfg(test)]
mod tests {
    use super::{
        AuthResponse, Badge, BanInfo, ChallengeStatus, Gradient, PlayerCustomization,
        PlayerProfile, ServerPlayerCustomization,
    };

    #[test]
    fn challenge_status_approved_carries_session_for_button_login() {
        let status = ChallengeStatus::Approved {
            auth: Some(AuthResponse {
                profile: PlayerProfile {
                    id: "abc".into(),
                    name: "Steve".into(),
                    active_badge: None,
                    active_gradient: None,
                    ban: None,
                    news_seen_at: None,
                },
                token: "tok".into(),
            }),
        };
        let json = serde_json::to_value(&status).unwrap();
        // admin-web ждёт `status` + `auth.token`/`auth.profile.name`; если
        // форма ответа изменится, вход кнопкой в Telegram снова сломается.
        assert_eq!(json["status"], "approved");
        assert_eq!(json["auth"]["token"], "tok");
        assert_eq!(json["auth"]["profile"]["name"], "Steve");
    }

    #[test]
    fn challenge_status_pending_is_a_bare_tag() {
        let json = serde_json::to_value(ChallengeStatus::Pending).unwrap();
        assert_eq!(json, serde_json::json!({ "status": "pending" }));
    }

    #[test]
    fn player_profile_uses_camel_case_for_frontends() {
        let dto = PlayerProfile {
            id: "abc".into(),
            name: "Steve".into(),
            active_badge: Some(Badge {
                id: 1,
                emoji: "⭐".into(),
                label: "VIP".into(),
                description: "Особый статус игрока".into(),
                color: "#ffd700".into(),
                bold: true,
            }),
            active_gradient: Some(Gradient {
                id: 2,
                label: "Огонь".into(),
                description: "Тёплая огненная раскраска".into(),
                color_start: "#ff0000".into(),
                color_end: "#ffaa00".into(),
                bold: true,
            }),
            ban: Some(BanInfo {
                banned_until: Some("2026-01-01T00:00:00Z".into()),
                reason: Some("test".into()),
            }),
            news_seen_at: Some("2026-07-30T12:00:00Z".into()),
        };

        let json = serde_json::to_value(dto).unwrap();
        assert!(json.get("activeBadge").is_some());
        assert!(json.get("activeGradient").is_some());
        assert_eq!(json["activeGradient"]["colorStart"], "#ff0000");
        assert_eq!(json["activeGradient"]["bold"], true);
        assert_eq!(json["activeBadge"]["bold"], true);
        let mut old_json = json.clone();
        old_json["activeBadge"].as_object_mut().unwrap().remove("bold");
        old_json["activeGradient"].as_object_mut().unwrap().remove("bold");
        let old: PlayerProfile = serde_json::from_value(old_json).unwrap();
        assert!(!old.active_badge.unwrap().bold);
        assert!(!old.active_gradient.unwrap().bold);
        assert_eq!(json["ban"]["bannedUntil"], "2026-01-01T00:00:00Z");
        assert!(json.get("active_badge").is_none());
        assert_eq!(json["newsSeenAt"], "2026-07-30T12:00:00Z");
    }

    #[test]
    fn player_customization_uses_camel_case_for_frontends() {
        let dto = PlayerCustomization {
            available_badges: vec![Badge {
                id: 1,
                emoji: "⭐".into(),
                label: "VIP".into(),
                description: "Особый статус игрока".into(),
                color: "#ffd700".into(),
                bold: true,
            }],
            available_gradients: vec![Gradient {
                id: 2,
                label: "Огонь".into(),
                description: "Тёплая огненная раскраска".into(),
                color_start: "#ff0000".into(),
                color_end: "#ffaa00".into(),
                bold: true,
            }],
            active_badge_id: Some(1),
            active_gradient_id: Some(2),
            owned_badge_ids: Some(vec![1]),
            owned_gradient_ids: Some(vec![2]),
        };

        let json = serde_json::to_value(dto).unwrap();
        assert!(json.get("availableBadges").is_some());
        assert!(json.get("availableGradients").is_some());
        assert_eq!(json["availableGradients"][0]["colorStart"], "#ff0000");
        assert_eq!(json["activeBadgeId"], 1);
        assert_eq!(json["ownedBadgeIds"][0], 1);
        assert!(json.get("available_badges").is_none());
    }

    #[test]
    fn server_customization_stays_snake_case_for_java_mod() {
        let dto = ServerPlayerCustomization {
            badge: Some("⭐".into()),
            badge_label: Some("VIP".into()),
            badge_description: Some("Особый статус игрока".into()),
            badge_color: Some("#ffd700".into()),
            badge_bold: true,
            name_color: Some("#ffffff".into()),
            gradient_label: Some("Огонь".into()),
            gradient_description: Some("Тёплая огненная раскраска".into()),
            gradient_start: Some("#ff0000".into()),
            gradient_end: Some("#ffaa00".into()),
            gradient_bold: true,
        };

        let json = serde_json::to_value(dto).unwrap();
        assert_eq!(json["badge_color"], "#ffd700");
        assert_eq!(json["gradient_start"], "#ff0000");
        assert_eq!(json["badge_bold"], true);
        assert_eq!(json["gradient_bold"], true);
        assert!(json.get("badgeColor").is_none());
    }
}

/// Запрос на сброс пароля: ник аккаунта с привязанным Telegram. Возвращает
/// `challenge`, который подтверждается кнопкой в Telegram.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordResetRequest {
    pub username: String,
}

/// Запрос установки нового пароля после подтверждения сброса в Telegram.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordResetConfirm {
    pub challenge: String,
    pub code: String,
    #[serde(rename = "newPassword")]
    pub new_password: String,
}

/// Ответ на запрос кода привязки Telegram (лаунчер/админка).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelegramLinkResponse {
    /// Код для команды `/start <code>` боту.
    pub code: String,
    /// Username бота (`@name` без `@`), если известен.
    #[serde(
        rename = "botUsername",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub bot_username: Option<String>,
    /// Готовая deep-link `https://t.me/<bot>?start=<code>`, если известен бот.
    #[serde(rename = "deepLink", default, skip_serializing_if = "Option::is_none")]
    pub deep_link: Option<String>,
}

/// Ответ проверки текущей bearer-сессии.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionResponse {
    pub profile: PlayerProfile,
}

/// Расширенные сведения об аккаунте владельца (вкладка «Аккаунт»).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountInfo {
    pub profile: PlayerProfile,
    /// Привязан ли Telegram для 2FA.
    #[serde(rename = "telegramLinked")]
    pub telegram_linked: bool,
    /// Имеет ли аккаунт права администратора.
    #[serde(rename = "isAdmin")]
    pub is_admin: bool,
    /// Активный бан на подключение к Minecraft-серверу.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ban: Option<BanInfo>,
}

/// Запрос смены ника.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeUsernameRequest {
    #[serde(rename = "newUsername")]
    pub new_username: String,
}

/// Запрос смены пароля (требует текущий).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    #[serde(rename = "currentPassword")]
    pub current_password: String,
    #[serde(rename = "newPassword")]
    pub new_password: String,
}

/// Запрос само-удаления аккаунта (требует пароль для подтверждения).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteAccountRequest {
    pub password: String,
}

/// Модель скина: `classic` (4px руки) или `slim` (3px руки).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkinModel {
    #[default]
    Classic,
    Slim,
}

/// Запрос на импорт скина с лицензионного аккаунта Mojang.
///
/// `source` — ник Mojang или UUID (с дефисами или без). Сервер сам
/// резолвит ник в UUID, тянет текстуру и сохраняет её у себя.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkinImportRequest {
    /// UUID нашего аккаунта, которому привязываем скин.
    pub uuid: String,
    /// Источник на стороне Mojang: ник или UUID.
    pub source: String,
    /// Обновлять ли скин периодически по этому источнику.
    #[serde(default)]
    pub keep_synced: bool,
}

/// Запрос на загрузку собственного скина игроком.
///
/// Скин хранится на сервере и привязан к аккаунту (UUID), поэтому
/// следует за игроком на любом устройстве.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkinUploadRequest {
    /// UUID аккаунта, которому привязываем скин.
    pub uuid: String,
    /// PNG-скин в base64 (без префикса `data:`).
    #[serde(rename = "pngBase64")]
    pub png_base64: String,
    /// Модель скина.
    #[serde(default)]
    pub model: SkinModel,
}

/// Статистика игрока: суммарное время игры и дата последнего захода на сервер.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerStats {
    /// Суммарное время игры в секундах.
    #[serde(rename = "playtimeSeconds")]
    pub playtime_seconds: i64,
    /// ISO-8601 дата-время последнего подтверждённого захода на сервер, либо null.
    #[serde(rename = "lastJoinedAt", skip_serializing_if = "Option::is_none")]
    pub last_joined_at: Option<String>,
}

/// Тело запроса на запись игровой сессии.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordSessionRequest {
    /// Длительность сессии в секундах.
    #[serde(rename = "durationSeconds")]
    pub duration_seconds: i64,
    /// ISO-8601 момент запуска игры.
    #[serde(rename = "launchedAt")]
    pub launched_at: String,
}

/// Отчёт клиентской телеметрии: один запуск игры, собираемый модом и
/// лаунчером. Мод пишет внутриигровые метрики (FPS, настройки графики,
/// шейдеры) в файл в `gameDir`, лаунчер после сессии добавляет окружение
/// (железо, Java, сборку) и отправляет на бэкенд.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ClientTelemetryReport {
    /// Момент окончания сессии (RFC3339), проставляет лаунчер.
    pub recorded_at: Option<String>,
    /// Длительность игровой сессии в секундах.
    #[serde(rename = "durationSeconds")]
    pub duration_seconds: Option<u64>,
    /// Версия лаунчера.
    pub launcher_version: Option<String>,
    /// SHA-1 кешированного манифеста сборки.
    pub manifest_sha: Option<String>,
    /// Активный профиль модов.
    pub selected_profile: Option<String>,
    /// Выборы игрока: опциональные моды в формате «имя: вкл/выкл».
    pub player_choices: Option<Vec<String>>,
    /// Железо и окружение запуска (заполняет лаунчер).
    pub hardware: Option<HardwareInfo>,
    /// Метрики производительности внутри игры (заполняет мод).
    pub fps: Option<FpsMetrics>,
    /// Внутриигровые настройки графики (заполняет мод).
    pub video_settings: Option<serde_json::Value>,
    /// Шейдерпаки (заполняет мод).
    pub shaders: Option<ShaderTelemetry>,
}

/// Железо и окружение запуска, известное лаунчеру.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct HardwareInfo {
    /// Название ОС (windows / macos / linux) и версия.
    pub os: Option<String>,
    /// Архитектура (x86_64 / aarch64).
    pub arch: Option<String>,
    /// Модель процессора.
    pub cpu_brand: Option<String>,
    /// Логические ядра.
    pub cpu_cores: Option<u32>,
    /// Общая память машины, МБ.
    pub total_ram_mb: Option<u64>,
    /// Память, выделенная игре, МБ.
    pub allocated_ram_mb: Option<u32>,
    /// Строка вендора/модели GPU (из логов клиента, если удалось вытащить).
    pub gpu_info: Option<String>,
    /// Версия Java, которой запускалась игра.
    pub java_version: Option<String>,
    /// Версия Minecraft.
    pub minecraft_version: Option<String>,
}

/// Метрики производительности за сессию, собранные модом.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct FpsMetrics {
    pub avg_fps: Option<f64>,
    pub min_fps: Option<u32>,
    pub max_fps: Option<u32>,
    /// Сколько замеров вошло в агрегат (0 — нет достоверных данных).
    pub samples_count: u32,
}

/// Телеметрия шейдеров: активный пак и его настройки.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ShaderTelemetry {
    pub enabled: bool,
    /// Имя активного шейдерпака.
    pub active_pack: Option<String>,
    /// Пользовательские настройки пака (как в `<pack>.zip.txt`), JSON-объект.
    pub pack_options: Option<serde_json::Value>,
    /// Имена шейдерпаков из каталога `shaderpacks/`.
    pub installed_packs: Vec<String>,
}

/// Игровой сервер, чьи карта и метки Xaero синхронизируются между
/// устройствами. Остальные миры/серверы не синхронизируются.
pub const XAERO_SERVER_HOST: &str = "play.stardust-mc.xyz";
/// Идентификатор мира Xaero для этого сервера (`Multiplayer_<host>`).
pub const XAERO_SERVER_WORLD_ID: &str = "Multiplayer_play.stardust-mc.xyz";
pub const XAERO_SYNC_MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

/// Только данные карты и меток нашего сервера. Список общий для API и
/// лаунчера: кэши, временные файлы и платформозависимые пути не переносятся.
pub fn valid_xaero_sync_path(path: &str) -> bool {
    if path.len() > 1024 {
        return false;
    }
    let mut parts = path.split('/');
    let Some(kind) = parts.next() else {
        return false;
    };
    if parts.next() != Some(XAERO_SERVER_WORLD_ID) {
        return false;
    }
    let Some(dim) = parts.next() else {
        return false;
    };
    let Some(world) = parts.next() else {
        return false;
    };
    let integer = |s: &str| s.parse::<i32>().is_ok_and(|n| n.to_string() == s);
    if kind == "minimap" {
        return dim.strip_prefix("dim%").is_some_and(integer)
            && world
                .strip_prefix("mw$default_")
                .and_then(|suffix| suffix.strip_suffix(".txt"))
                .is_some_and(integer)
            && parts.next().is_none();
    }
    if kind != "world-map"
        || !(dim == "null" || dim.strip_prefix("DIM").is_some_and(integer))
        || world != "mw$default"
    {
        return false;
    }
    let Some(mut region) = parts.next() else {
        return false;
    };
    if region == "caves" {
        // Номера слоёв пещер (в т. ч. отрицательные высоты).
        let Some(layer_or_region) = parts.next() else {
            return false;
        };
        region = if integer(layer_or_region) {
            let Some(file) = parts.next() else {
                return false;
            };
            file
        } else {
            layer_or_region
        };
    }
    parts.next().is_none()
        && region
            .strip_suffix(".zip")
            .and_then(|s| s.split_once('_'))
            .is_some_and(|(x, z)| integer(x) && integer(z))
}

#[cfg(test)]
mod xaero_sync_path_tests {
    use super::*;

    #[test]
    fn only_stardust_map_regions_and_waypoint_files() {
        for (kind, suffix) in [
            ("world-map", "null/mw$default/-1_2.zip"),
            ("world-map", "DIM-1/mw$default/caves/-2/-1_2.zip"),
            ("minimap", "dim%-1/mw$default_1.txt"),
        ] {
            assert!(valid_xaero_sync_path(&format!(
                "{kind}/{XAERO_SERVER_WORLD_ID}/{suffix}"
            )));
        }
        for suffix in [
            "null/mw$default/../0_0.zip",
            "null/mw$default/cache/0_0.zip",
            "null/mw$default/cache_1/0_0.xwmc",
            "null/mw$default/0_0.zip:stream",
            "null/mw$default/0_0.zip ",
            "null/mw$default/0_0.zip/0_1.zip",
            "null/mw$default\\0_0.zip",
            "null/mw$default/00_0.zip",
        ] {
            assert!(!valid_xaero_sync_path(&format!(
                "world-map/{XAERO_SERVER_WORLD_ID}/{suffix}"
            )));
        }
        assert!(!valid_xaero_sync_path(
            "minimap/Multiplayer_example.org/dim%0/mw$default_1.txt"
        ));
    }
}

/// Файл манифеста синхронизации карты и меток Xaero для сервера.
///
/// Лаунчер сопоставляет свой локальный список файлов с этим манифестом и
/// докачивает/выгружает только отличающиеся файлы. Ключ — относительный
/// путь внутри каталога `xaero` (`world-map/...` или `minimap/...`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct XaeroSyncFile {
    /// Относительный путь (POSIX-разделители), например
    /// `world-map/Multiplayer_play.stardust-mc.xyz/null/mw$default/0_0.zip`
    /// или `minimap/Multiplayer_play.stardust-mc.xyz/dim%0/mw$default_1.txt`.
    pub path: String,
    /// SHA-256 содержимого (hex, нижний регистр).
    pub sha256: String,
    /// Размер в байтах.
    pub size: u64,
    /// Время принятия версии сервером (unix-секунды), для диагностики.
    pub updated_at_unix: i64,
}

/// Ответ `GET /api/xaero-sync/manifest`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct XaeroSyncManifest {
    pub files: Vec<XaeroSyncFile>,
}
