// Tauri-команды лаунчера.
//
// Сессия и часть состояния держатся в памяти; настройки пишутся в папку
// данных (портативную или системную — см. модуль `paths`). Скины хранятся
// на auth-сервере и привязаны к аккаунту, а не к устройству.

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::Manager;

use base64::Engine;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use sysinfo::System;
use tauri::{AppHandle, Emitter, State};

use protocol::PlayerProfile;

use crate::backend;
use crate::java::{self, JavaInstallation, JavaProvider};
use crate::minecraft;
use crate::paths;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ProxyType {
    System,
    Builtin,
    BuiltinSocks,
    /// Без прокси: прямой доступ к серверам.
    /// Универсальный дефолт — встроенный прокси не нужен и ломается при
    /// сетевых ошибках (см. https://meta.fabricmc.net).
    #[default]
    None,
}

/// Акцентный цвет интерфейса.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    #[default]
    Violet,
    Gold,
    /// Произвольный цвет из настроек; hex лежит в `custom_accent`.
    Custom,
}

/// Тема оформления: классическая («луновая палитра») и AMOLED
/// (монохромные серые фоны, чистый чёрный на OLED).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Classic,
    Amoled,
}

/// Кастомный акцент: только #RRGGBB. Всё остальное — None.
fn normalize_custom_accent(hex: &str) -> Option<String> {
    let raw = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    if raw.len() == 6 && raw.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("#{}", raw.to_ascii_lowercase()))
    } else {
        None
    }
}

/// Настройки лаунчера, сохраняемые между запусками.
///
/// Папку игры намеренно не храним: каталог принадлежит лаунчеру и
/// вычисляется автоматически (portable: рядом с exe, installed: appdata).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// Выделяемая память JVM, МБ.
    #[serde(rename = "memoryMb")]
    pub memory_mb: u32,
    /// Сколько файлов качать одновременно (библиотеки, ассеты, моды).
    /// Значение ограничивается разумным диапазоном при запуске.
    #[serde(rename = "downloadConcurrency", default = "default_concurrency")]
    pub download_concurrency: u32,
    /// Показывать 3D-модель скина на главном экране.
    #[serde(rename = "show3dModel", default = "default_true")]
    pub show_3d_model: bool,
    #[serde(rename = "proxyType", default)]
    pub proxy_type: ProxyType,
    /// Источник Java для запуска игры.
    #[serde(rename = "javaProvider", default)]
    pub java_provider: JavaProvider,
    /// Путь к `java`/`javaw`, если `javaProvider` = custom.
    #[serde(rename = "javaCustomPath", default)]
    pub java_custom_path: Option<String>,
    /// Админский режим: не синхронизировать и не проверять локальную сборку.
    #[serde(rename = "skipBuildCheck", alias = "disableAllMods", default)]
    pub skip_build_check: bool,
    /// Автообновление лаунчера: периодически проверять и устанавливать
    /// обновления без участия пользователя.
    #[serde(rename = "autoUpdate", default = "default_true")]
    pub auto_update: bool,
    /// Синхронизация карты и меток Xaero для сервера StarDust.
    #[serde(rename = "syncXaeroMaps", default = "default_true")]
    pub sync_xaero_maps: bool,
    /// Бета-канал обновлений: устанавливать pre-release версии лаунчера.
    #[serde(rename = "betaUpdates", default)]
    pub beta_updates: bool,
    /// Акцентный цвет интерфейса.
    #[serde(rename = "accent", default)]
    pub accent: Accent,
    /// Hex кастомного акцента (#RRGGBB), если accent = custom.
    #[serde(rename = "customAccent", default)]
    pub custom_accent: Option<String>,
    /// Тема оформления.
    #[serde(rename = "theme", default)]
    pub theme: Theme,
    /// Отладка: показывать кнопку отладочного окна анимаций в админ-настройках.
    #[serde(rename = "debugEnabled", default)]
    pub debug_enabled: bool,
}

/// Дефолт параллельности загрузок: подбираем по числу ядер, но в безопасных
/// границах, чтобы не открыть слишком много соединений к серверам Mojang.
fn default_concurrency() -> u32 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(4)
        .clamp(1, 16)
}

fn default_true() -> bool {
    true
}

/// Минимальный размер кучи Minecraft для обычных игроков (МиБ).
const MEMORY_MIN_MB: u32 = 3 * 1024;
const MEMORY_STEP_MB: u32 = 512;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryLimits {
    pub min_mb: u32,
    pub max_mb: u32,
    pub total_mb: u32,
}

/// Общий объём RAM (МБ). `new_all()` сканирует процессы/диски/сети и стоит
/// сотни мс — и звался из sync-команд на главном потоке. Кэшируем в OnceLock
/// и обновляем только память.
fn total_ram_mb() -> u64 {
    static TOTAL: OnceLock<u64> = OnceLock::new();
    *TOTAL.get_or_init(|| {
        let system = System::new_with_specifics(
            sysinfo::RefreshKind::nothing().with_memory(sysinfo::MemoryRefreshKind::everything()),
        );
        system.total_memory() / (1024 * 1024)
    })
}

fn memory_limits(is_admin: bool) -> MemoryLimits {
    let total_mb = total_ram_mb().min(u32::MAX as u64) as u32;
    let three_quarters_mb = total_mb.saturating_mul(3) / 4;
    MemoryLimits {
        min_mb: if is_admin { MEMORY_STEP_MB } else { MEMORY_MIN_MB },
        max_mb: three_quarters_mb.max(MEMORY_MIN_MB),
        total_mb,
    }
}

fn normalize_memory_mb(memory_mb: u32, is_admin: bool) -> u32 {
    let limits = memory_limits(is_admin);
    memory_mb
        .max(limits.min_mb)
        .min(limits.max_mb)
        .div_ceil(MEMORY_STEP_MB)
        .saturating_mul(MEMORY_STEP_MB)
        .min(limits.max_mb)
}

fn normalize_settings(settings: &mut Settings, is_admin: bool) {
    settings.memory_mb = normalize_memory_mb(settings.memory_mb, is_admin);
    // Кастомный акцент валиден только при accent = custom и только в hex.
    settings.custom_accent = if settings.accent == Accent::Custom {
        settings.custom_accent.as_deref().and_then(normalize_custom_accent)
    } else {
        None
    };
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            memory_mb: MEMORY_MIN_MB,
            download_concurrency: default_concurrency(),
            show_3d_model: true,
            proxy_type: ProxyType::default(),
            java_provider: JavaProvider::default(),
            java_custom_path: None,
            skip_build_check: false,
            auto_update: true,
            sync_xaero_maps: true,
            beta_updates: false,
            accent: Accent::default(),
            custom_accent: None,
            theme: Theme::default(),
            debug_enabled: false,
        }
    }
}

/// Сведения о среде запуска для отображения в настройках.
#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    /// "portable" | "installed".
    pub mode: String,
    /// Абсолютный путь к папке, где лежит исполняемый файл.
    #[serde(rename = "exeDir")]
    pub exe_dir: String,
    /// Найден ли рядом с exe маркер `portable.txt`/`.portable`.
    #[serde(rename = "portableMarker")]
    pub portable_marker: bool,
    /// Абсолютный путь к папке данных лаунчера.
    #[serde(rename = "dataDir")]
    pub data_dir: String,
    /// Версия лаунчера.
    pub version: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataDirectoryInfo {
    pub path: String,
    pub default_path: String,
    pub selection_required: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DataDirectoryProgress {
    phase: String,
    label: String,
    fraction: Option<f64>,
    copied_bytes: u64,
    total_bytes: u64,
    copied_files: u64,
    total_files: u64,
}

/// Скин игрока: data-URL PNG + тип модели.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skin {
    /// `data:image/png;base64,...` или null, если скин не задан.
    #[serde(rename = "dataUrl")]
    pub data_url: Option<String>,
    /// Модель: "classic" (4px руки) или "slim" (3px руки).
    pub model: String,
    /// data-URL PNG плаща или null, если плащ не задан.
    #[serde(rename = "capeUrl")]
    pub cape_url: Option<String>,
    /// UUID лицензии-источника, если скин синхронизируется с Mojang.
    /// null — скин загружен файлом.
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskSession {
    profile: PlayerProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedSession {
    profile: PlayerProfile,
    token: String,
}

// Хранилище токена сессии.
//
// Раньше использовали системный keyring, но на macOS связка ключей для
// неподписанного приложения просит доступ при каждом запуске — автологин
// превращался в диалог. Поэтому токен лежит в `session-token.json` рядом с
// остальными данными лаунчера (права 0600). Код keyring-миграции выпилен
// полностью: даже чтение/удаление старой записи показывает системный
// запрос Keychain (записи прошлых сборок имеют чужой ACL). Протухшие
// ключи в чьей-то связке остаются там мёртвыми и безвредными.

#[derive(Debug, Serialize, Deserialize)]
struct SessionTokenFile {
    token: String,
    /// UUID аккаунта-владельца токена. Отсутствует в старом формате —
    /// тогда считаем несовпадение неизвестным (пропускаем строгую проверку).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_id: Option<String>,
}

fn token_file_path(app: &AppHandle) -> PathBuf {
    paths::session_token_file(app)
}

/// Пишет токен на диск; на Unix выставляет файлу права 0600.
fn write_token_file(app: &AppHandle, token: &str, profile_id: Option<&str>) -> Result<(), String> {
    let path = token_file_path(app);
    let json = serde_json::to_string_pretty(&SessionTokenFile {
        token: token.to_string(),
        profile_id: profile_id.map(str::to_string),
    })
    .map_err(|e| e.to_string())?;
    // Файл создаётся сразу с 0600: fs::write + последующий chmod оставлял бы
    // окно, в котором токен читается всеми пользователями машины.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("не удалось сохранить токен: {e}"))?;
        // mode() в OpenOptions действует только на СОЗДАНИЕ: файл, оставшийся
        // от прошлых версий лаунчера с правами 0644, не сузился бы. Дожимаем
        // chmod явно — токен в нём живёт до 30 дней.
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        use std::io::Write;
        file.write_all(json.as_bytes())
            .map_err(|e| format!("не удалось сохранить токен: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&path, json).map_err(|e| format!("не удалось сохранить токен: {e}"))?;
    }
    Ok(())
}

fn read_token_file_entry(app: &AppHandle) -> Option<SessionTokenFile> {
    let raw = std::fs::read_to_string(token_file_path(app)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn remove_token_file(app: &AppHandle) {
    let _ = std::fs::remove_file(token_file_path(app));
}

/// Legacy-хранилище (системный keyring) полностью выпилено: даже
/// delete_password на macOS ходит в Keychain и показывает системный
/// запрос «доступ к связке ключей» (записи, созданные прошлыми
/// подписанными сборками, имеют чужой ACL). Оставшиеся в чьей-то связке
/// старые записи безопасно игнорируем: токены протухли (TTL сессии
/// 30 дней), файловое хранилище не зависит от них.
///
/// Токен текущей сессии: только файл `session-token.json` (0600).
pub(crate) fn load_session_token(app: &AppHandle, profile_id: &str) -> Option<String> {
    let file = read_token_file_entry(app)?;
    // Проверяем владельца: токен в файле мог остаться от другого
    // аккаунта (автологин под другим профилем), а очередь сессий
    // привязана к конкретному profile_id.
    if let Some(owner) = &file.profile_id {
        if !owner.eq_ignore_ascii_case(profile_id) {
            return None;
        }
    }
    Some(file.token)
}

/// Удаляет токен из файла.
fn clear_session_token(app: &AppHandle, _profile_id: &str) {
    remove_token_file(app);
}

/// Результат входа, отдаваемый фронтенду.
///
/// Зеркалит `protocol::LoginResult`, но `Ok`-ветка несёт уже сам профиль
/// (токен оседает в runtime и в файле сессии, наружу не выходит). При
/// `twoFactorRequired` UI показывает поле ввода кода и затем зовёт `login_2fa`
/// с тем же `challenge`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
#[allow(clippy::large_enum_variant)]
enum LoginOutcome {
    Ok {
        profile: PlayerProfile,
    },
    TwoFactorRequired {
        challenge: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        /// Можно ли подтвердить вход кнопкой в Telegram (без ввода кода).
        /// Тогда фронтенд опрашивает соответствующий `*_status`-эндпоинт.
        #[serde(rename = "buttonApproval")]
        button_approval: bool,
    },
}

/// Результат опроса кнопочного подтверждения, отдаваемый фронтенду.
///
/// Зеркалит `protocol::ChallengeStatus`, но для сценариев входа `approved`
/// несёт уже сам профиль (токен оседает в сессии и наружу не выходит). Для
/// сброса пароля `approved` приходит без профиля (`profile: None`) — лаунчер
/// должен показать форму нового пароля и вызвать `password_reset_confirm`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
#[allow(clippy::large_enum_variant)]
enum ChallengeOutcome {
    /// Пользователь ещё не ответил — продолжать опрос.
    Pending,
    /// Подтверждено кнопкой «Это я».
    Approved {
        #[serde(skip_serializing_if = "Option::is_none")]
        profile: Option<PlayerProfile>,
    },
    /// Отклонено кнопкой «Это не я».
    Denied,
    /// Истёк срок или challenge не найден — начать заново.
    Expired,
}

/// Хосты, которые не должны идти через встроенный прокси.
///
/// Только loopback: dev-бэкенд (`LAUNCHER_AUTH_URL=http://127.0.0.1:8080`)
/// и любые локальные сервисы. Squid такие адреса всё равно отклоняет — их
/// нет в allowlist, — поэтому проксирование loopback заведомо не могло
/// сработать и лишь превращало рабочий dev-запрос в 403.
///
/// Свою инфраструктуру (auth/admin/assets) сюда НЕ добавляем: часть
/// пользователей выбрала встроенный прокси именно потому, что их сеть
/// пускает наружу только через него. Прямой обход прокси у них отрезал бы
/// вход и скины.
///
/// Формат reqwest/hyper-util: запись без ведущей точки матчит и сам домен,
/// и все поддомены.
pub(crate) const BUILTIN_NO_PROXY: &str = "localhost,127.0.0.0/8,::1";

/// Адрес встроенного HTTP-прокси Stardust (squid). Используется и в
/// настройках прокси лаунчера, и в модулях, которые ходят через прокси
/// независимо от выбора пользователя (shaders.rs — Modrinth заблокирован в РФ).
pub(crate) const BUILTIN_PROXY_URL: &str = "http://assets.zeragorn.xyz:3128";

pub(crate) fn create_http_client(proxy_type: &ProxyType) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("launcher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(5))
        .read_timeout(std::time::Duration::from_secs(30))
        .tcp_nodelay(true)
        .pool_max_idle_per_host(8);

    let no_proxy = reqwest::NoProxy::from_string(BUILTIN_NO_PROXY);

    match proxy_type {
        ProxyType::System => {}
        ProxyType::Builtin => {
            if let Ok(p) = reqwest::Proxy::all(BUILTIN_PROXY_URL) {
                builder = builder.proxy(p.no_proxy(no_proxy.clone()));
            }
        }
        ProxyType::BuiltinSocks => {
            if let Ok(p) = reqwest::Proxy::all("socks5h://assets.zeragorn.xyz:1080") {
                builder = builder.proxy(p.no_proxy(no_proxy.clone()));
            }
        }
        ProxyType::None => {
            builder = builder.no_proxy();
        }
    }

    builder.build().expect("не удалось создать HTTP-клиент")
}

/// Состояние приложения, разделяемое между командами.
pub struct AppState {
    pub profile: Mutex<Option<PlayerProfile>>,
    /// Bearer-токен текущей API-сессии. Для автологина хранится в
    /// `session-token.json` (права 0600), а в `session.json` остаётся
    /// только публичный профиль.
    pub token: Mutex<Option<String>>,
    /// HTTP-клиент к auth-серверу (переиспользуется между запросами).
    pub http: Mutex<reqwest::Client>,
    /// Запущенный процесс игры, если он есть. Не даём запустить вторую копию,
    /// пока предыдущая не завершилась.
    pub game: Mutex<Option<Child>>,
    /// Идентификатор запуска текущего Child; читается под блокировкой game.
    pub game_launch_id: Mutex<Option<String>>,
    /// PID процесса, намеренно остановленного пользователем.
    pub stopped_game: Mutex<Option<u32>>,
    /// Асинхронный лок на весь цикл play_game: guard → check → launch → record.
    /// Гарантирует, что два одновременных вызова не пройдут проверку параллельно.
    pub launch_lock: tokio::sync::Mutex<()>,
    /// Флаг: фоновый поллер статистики уже запущен.
    pub stats_poller_running: Mutex<bool>,
    /// Кэш настроек (лениво загружается с диска).
    pub settings: Mutex<Option<Settings>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            profile: Mutex::new(None),
            token: Mutex::new(None),
            http: Mutex::new(create_http_client(&ProxyType::default())),
            game: Mutex::new(None),
            game_launch_id: Mutex::new(None),
            stopped_game: Mutex::new(None),
            launch_lock: tokio::sync::Mutex::new(()),
            stats_poller_running: Mutex::new(false),
            settings: Mutex::new(None),
        }
    }
}

impl AppState {
    pub fn http(&self) -> reqwest::Client {
        self.http.lock().unwrap().clone()
    }
}

// ---------- Настройки (персист на диск, кэш в AppState) ----------

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskSettings {
    #[serde(flatten)]
    settings: Settings,
    #[serde(default)]
    memory_minimum_migrated: bool,
}

impl DiskSettings {
    fn migrate(&mut self) -> bool {
        let memory_mb = self.settings.memory_mb;
        // В старом файле 4096 МиБ неотличимы от прежнего минимума.
        if !self.memory_minimum_migrated && memory_mb == 4 * 1024 {
            self.settings.memory_mb = MEMORY_MIN_MB;
        }
        // Права текущей сессии проверяются при изменении лимита и запуске.
        normalize_settings(&mut self.settings, true);
        self.settings.memory_mb != memory_mb
    }
}

pub(crate) fn read_settings(app: &AppHandle) -> Settings {
    let path = paths::settings_file(app);
    let mut disk: DiskSettings = match std::fs::read_to_string(&path) {
        Ok(s) => match serde_json::from_str(&s) {
            Ok(disk) => disk,
            Err(e) => {
                tracing::warn!(
                    "[settings] ошибка парсинга {}: {e}, используются значения по умолчанию",
                    path.display()
                );
                return Settings::default();
            }
        },
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    "[settings] не удалось прочитать {}: {e}, используются значения по умолчанию",
                    path.display()
                );
            }
            return Settings::default();
        }
    };

    if disk.migrate() {
        if let Err(e) = write_settings(app, &disk.settings) {
            tracing::warn!("[settings] не удалось сохранить миграцию памяти: {e}");
        }
    }
    disk.settings
}

fn write_settings(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let path = paths::settings_file(app);
    let disk = DiskSettings {
        settings: settings.clone(),
        memory_minimum_migrated: true,
    };
    let json = serde_json::to_string_pretty(&disk).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    use serde_json::json;

    fn parse(json: serde_json::Value) -> Settings {
        let mut settings = serde_json::from_value(json).expect("settings json must deserialize");
        normalize_settings(&mut settings, false);
        settings
    }

    #[test]
    fn default_proxy_is_none() {
        assert_eq!(ProxyType::default(), ProxyType::None);
    }

    #[test]
    fn migrates_v080_settings_without_java_fields() {
        for proxy in ["system", "builtin", "builtinSocks", "none"] {
            let settings = parse(json!({
                "memoryMb": 4096,
                "downloadConcurrency": 6,
                "show3dModel": false,
                "proxyType": proxy,
            }));

            assert_eq!(settings.memory_mb, normalize_memory_mb(4096, false));
            assert_eq!(settings.download_concurrency, 6);
            assert!(!settings.show_3d_model);
            // Старый settings.json без ключей автообновления должен
            // десериализоваться: autoUpdate = true, betaUpdates = false.
            assert!(settings.auto_update);
            assert!(settings.sync_xaero_maps);
            assert!(!settings.beta_updates);
            assert_eq!(settings.java_provider, JavaProvider::Temurin);
            assert_eq!(settings.java_custom_path, None);
            match proxy {
                "system" => assert_eq!(settings.proxy_type, ProxyType::System),
                "builtin" => assert_eq!(settings.proxy_type, ProxyType::Builtin),
                "builtinSocks" => assert_eq!(settings.proxy_type, ProxyType::BuiltinSocks),
                "none" => assert_eq!(settings.proxy_type, ProxyType::None),
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn migrates_legacy_disable_all_mods_to_build_check_mode() {
        let settings = parse(json!({
            "memoryMb": 8192,
            "proxyType": "builtin",
            "disableAllMods": true,
        }));

        assert!(settings.skip_build_check);
        let serialized = serde_json::to_value(settings).expect("settings must serialize");
        assert_eq!(serialized["skipBuildCheck"], true);
        assert!(serialized.get("disableAllMods").is_none());
    }

    #[test]
    fn update_channel_fields_roundtrip_camel_case() {
        // Имена полей должны совпадать с TS-типом Settings (autoUpdate,
        // betaUpdates), иначе фронтенд прочитает undefined.
        let settings = parse(json!({
            "memoryMb": 8192,
            "proxyType": "system",
            "autoUpdate": false,
            "betaUpdates": true,
        }));
        assert!(!settings.auto_update);
        assert!(settings.beta_updates);

        let serialized = serde_json::to_value(&settings).expect("settings must serialize");
        assert_eq!(serialized["autoUpdate"], false);
        assert_eq!(serialized["betaUpdates"], true);
    }

    #[test]
    fn keeps_current_java_provider_variants() {
        for (raw, expected, custom_path) in [
            ("auto", JavaProvider::Auto, None),
            ("temurin", JavaProvider::Temurin, None),
            ("system", JavaProvider::System, None),
            ("custom", JavaProvider::Custom, Some("/opt/jdk/bin/java")),
        ] {
            let settings = parse(json!({
                "memoryMb": 8192,
                "downloadConcurrency": 8,
                "show3dModel": true,
                "proxyType": "builtin",
                "javaProvider": raw,
                "javaCustomPath": custom_path,
            }));

            assert_eq!(settings.memory_mb, 8192);
            assert_eq!(settings.java_provider, expected);
            assert_eq!(settings.java_custom_path.as_deref(), custom_path);
        }
    }

    #[test]
    fn accepts_new_managed_java_provider_variants() {
        for (raw, expected) in [
            ("corretto", JavaProvider::Corretto),
            ("microsoft", JavaProvider::Microsoft),
            ("zulu", JavaProvider::Zulu),
        ] {
            let settings = parse(json!({
                "memoryMb": 8192,
                "downloadConcurrency": 8,
                "show3dModel": true,
                "proxyType": "builtin",
                "javaProvider": raw,
                "javaCustomPath": null,
            }));

            assert_eq!(settings.java_provider, expected);
            assert_eq!(settings.java_custom_path, None);
        }
    }

    #[test]
    fn migrates_legacy_memory_minimum_without_resetting_other_choices() {
        for (saved_mb, expected_mb) in [
            (4096, 3072),
            (6144, normalize_memory_mb(6144, true)),
            (1024, 1024),
        ] {
            let legacy = json!({ "memoryMb": saved_mb });
            let mut disk: DiskSettings = serde_json::from_value(legacy).unwrap();
            disk.migrate();
            assert_eq!(disk.settings.memory_mb, expected_mb);
        }
    }

    #[test]
    fn preserves_4096_selected_after_migration() {
        let saved = DiskSettings {
            settings: Settings { memory_mb: 4096, ..Settings::default() },
            memory_minimum_migrated: true,
        };
        let json = serde_json::to_value(&saved).unwrap();
        assert_eq!(json["memoryMb"], 4096);
        assert_eq!(json["memoryMinimumMigrated"], true);
        let mut disk: DiskSettings = serde_json::from_value(json).unwrap();
        disk.migrate();
        assert_eq!(disk.settings.memory_mb, normalize_memory_mb(4096, true));
    }

    #[test]
    fn preserves_lower_memory_limit_for_admins_only() {
        let mut settings = Settings { memory_mb: 1024, ..Settings::default() };
        normalize_settings(&mut settings, true);
        assert_eq!(settings.memory_mb, 1024);
        assert_eq!(normalize_memory_mb(settings.memory_mb, false), MEMORY_MIN_MB);
        assert_eq!(normalize_memory_mb(0, true), MEMORY_STEP_MB);
        assert_eq!(memory_limits(true).max_mb, memory_limits(false).max_mb);
    }

    #[test]
    fn clamps_memory_to_minimum_and_three_quarters_of_ram() {
        let limits = memory_limits(false);
        let below_min = parse(json!({
            "memoryMb": 1024,
            "downloadConcurrency": 4,
            "show3dModel": true,
            "proxyType": "builtin",
        }));
        assert_eq!(below_min.memory_mb, limits.min_mb);

        let too_high = parse(json!({
            "memoryMb": u32::MAX,
            "downloadConcurrency": 4,
            "show3dModel": true,
            "proxyType": "builtin",
        }));
        assert_eq!(too_high.memory_mb, limits.max_mb);
        assert!(
            too_high.memory_mb <= limits.total_mb.saturating_mul(3) / 4
                || limits.max_mb == limits.min_mb
        );
    }
}

fn read_saved_session(app: &AppHandle) -> Option<SavedSession> {
    let path = paths::session_file(app);
    let s = std::fs::read_to_string(&path).ok()?;

    // Старый формат (`profile` + `token` в открытом виде) — надмножество
    // полей нового `DiskSession`, поэтому serde успешно распознает старый
    // JSON и как `DiskSession`, просто отбросив `token`. Чтобы миграция
    // отрабатывала, старый формат нужно проверять первым.
    if let Ok(legacy) = serde_json::from_str::<SavedSession>(&s) {
        if let Err(e) = write_saved_session(app, &legacy) {
            tracing::warn!("[session] не удалось мигрировать legacy session.json: {e}");
        }
        return Some(legacy);
    }

    let disk: DiskSession = serde_json::from_str(&s).ok()?;
    let token = load_session_token(app, &disk.profile.id)?;
    Some(SavedSession {
        profile: disk.profile,
        token,
    })
}

fn write_saved_session(app: &AppHandle, session: &SavedSession) -> Result<(), String> {
    write_token_file(app, &session.token, Some(&session.profile.id))?;

    let path = paths::session_file(app);
    let json = serde_json::to_string_pretty(&DiskSession {
        profile: session.profile.clone(),
    })
    .map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())
}

fn remove_saved_session(app: &AppHandle) {
    if let Ok(s) = std::fs::read_to_string(paths::session_file(app)) {
        if let Ok(disk) = serde_json::from_str::<DiskSession>(&s) {
            clear_session_token(app, &disk.profile.id);
        } else if let Ok(saved) = serde_json::from_str::<SavedSession>(&s) {
            clear_session_token(app, &saved.profile.id);
        }
    } else if let Some(saved) = read_saved_session(app) {
        clear_session_token(app, &saved.profile.id);
    }
    remove_token_file(app);
    let _ = std::fs::remove_file(paths::session_file(app));
}

fn set_runtime_session(state: &State<AppState>, profile: PlayerProfile, token: String) {
    *state.profile.lock().unwrap() = Some(profile);
    *state.token.lock().unwrap() = Some(token);
}

fn clear_runtime_session(state: &State<AppState>) {
    *state.token.lock().unwrap() = None;
    *state.profile.lock().unwrap() = None;
}

/// Сохраняет сессию (токен + профиль) на диск и обновляет runtime-состояние.
fn persist_session(
    state: &State<AppState>,
    app: &AppHandle,
    profile: PlayerProfile,
    token: String,
) -> Result<(), String> {
    write_saved_session(
        app,
        &SavedSession {
            profile: profile.clone(),
            token: token.clone(),
        },
    )?;
    set_runtime_session(state, profile.clone(), token.clone());
    spawn_stats_poller(app, state);
    // Пробуем отправить накопившиеся в очереди сессии: раньше drain звался
    // только из recover_pending_session (автологин), а при ручном входе
    // очередь могла ждать своего владельца бесконечно.
    drain_pending_sessions_spawn(app, &token);
    // Тот же вход — повод дослать отчёты о крашах, которые не ушли в прошлый
    // раз (например, сессию отозвали сменой пароля прямо во время игры).
    drain_pending_crashes_spawn(app);
    // И клиентскую телеметрию прошлых сессий.
    crate::client_telemetry::drain_pending_spawn(app);
    Ok(())
}

/// Фоновый повтор отправки очереди сессий (токен уже в хранилище, но
/// drain читает его заново из файла по profile_id — используется и для
/// чужих профилей, чьи записи ждут своего владельца).
fn drain_pending_sessions_spawn(app: &AppHandle, _token: &str) {
    let app = app.clone();
    let http = app.state::<AppState>().http();
    let data_dir = paths::data_dir(&app);
    tauri::async_runtime::spawn(async move {
        drain_pending_sessions(&http, &app, &data_dir, "").await;
    });
}

/// Инициализация локальной папки данных при старте приложения.
///
/// Создаёт `data/`/AppData-папку и дефолтный `settings.json`, чтобы режим
/// хранения был явно виден сразу после запуска. `session.json` создаётся
/// только после успешного входа/регистрации.
/// Переносит данные из старой папки AppData (com.project.launcher)
/// в новую (com.stardust.launcher) если старая существует, а новая — нет.
fn migrate_appdata(app: &AppHandle) {
    // Новая папка берётся через Tauri (identifier = com.stardust.launcher).
    let new_dir = match app.path().app_data_dir() {
        Ok(p) => p,
        Err(_) => return,
    };
    // Старая папка — сосед в %APPDATA% с прежним именем.
    let old_dir = match new_dir.parent() {
        Some(p) => p.join("com.project.launcher"),
        None => return,
    };
    if old_dir.exists() && !new_dir.exists() {
        if let Err(e) = std::fs::rename(&old_dir, &new_dir) {
            tracing::warn!("appdata migration failed: {e}");
        } else {
            tracing::info!(
                "appdata migrated: {} -> {}",
                old_dir.display(),
                new_dir.display()
            );
        }
    }
}

pub fn bootstrap(app: &AppHandle) -> Result<(), String> {
    migrate_appdata(app);
    let mode = paths::launch_mode();
    let default_dir = paths::default_data_dir(app);
    let location_file = paths::data_location_path(app);
    let configured_dir = paths::configured_data_dir(app);
    tracing::info!(
        "[paths] bootstrap: mode={}, default={}, configured={}, location_file={}, location_exists={}",
        mode.as_str(),
        default_dir.display(),
        configured_dir
            .as_deref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<none>".to_string()),
        location_file.display(),
        location_file.exists()
    );
    let settings = if paths::selection_required(app) {
        tracing::info!("[paths] bootstrap: требуется выбор папки данных");
        Settings::default()
    } else {
        let settings_path = paths::settings_file(app);
        tracing::info!(
            "[paths] bootstrap: используем data_dir={}, settings={}, settings_exists={}",
            paths::data_dir(app).display(),
            settings_path.display(),
            settings_path.exists()
        );
        if !settings_path.exists() {
            write_settings(app, &Settings::default())?;
        }
        read_settings(app)
    };
    let state = app.state::<AppState>();
    *state.http.lock().unwrap() = create_http_client(&settings.proxy_type);
    // Подчищаем осиротевшие временные файлы прошлых запусков: обрывы
    // загрузок оставляют *.download-* в minecraft/assets и java-21-*.zip
    // в runtime (они стираются сами только при «мягком» провале).
    sweep_orphaned_temp_files(&paths::data_dir(app));
    Ok(())
}

/// Фоновая проверка уязвимой Java при старте лаунчера.
///
/// Без неё фикс подхватывался бы только при нажатии «Играть»: игрок видит
/// красный бейдж CVE-2026-114938 в настройках, а лаунчер ничего не делает.
/// Здесь мы сами досматриваем вендоров и ставим исправленную сборку, как
/// только она появляется. Сетевая проверка гасится маркером (раз в сутки),
/// поэтому простой запуск лаунчера без фикса ничего не качает.
pub fn spawn_java_cve_check(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let data_dir = paths::data_dir(&app);
        // Не трогаем runtime, пока игра запущена: заменять Java под живой
        // JVM нельзя. Проверим при следующем старте.
        if crate::game_guard::is_running(&data_dir) {
            tracing::info!("[java] игра запущена — проверку CVE-2026-114938 откладываем");
            return;
        }
        let state = app.state::<AppState>();
        let _guard = state.launch_lock.lock().await;
        // Лок взяли: перепроверяем состояние, пока ждали.
        if state.game.lock().unwrap().is_some() || crate::game_guard::is_running(&data_dir) {
            return;
        }
        let http = state.http.lock().unwrap().clone();
        // Отдельный канал прогресса: стартовая проверка не должна занимать
        // глобальный прогресс и блокировать кнопку «Играть».
        let progress = crate::progress::Progress::for_java_download(app.clone());
        match crate::java::refresh_vulnerable_cached_java(&progress, &http, &data_dir).await {
            Ok(Some(vendor)) => {
                tracing::warn!(
                    "[java] фоновая проверка: уязвимая Java заменена на исправную сборку {}",
                    vendor.name()
                );
                // Настройки могли быть открыты: без события бейдж
                // CVE-2026-114938 останется висеть на уже вылеченной сборке.
                use tauri::Emitter;
                let _ = app.emit(crate::progress::JAVA_RUNTIME_CHANGED_EVENT, ());
            }
            Ok(None) => tracing::debug!("[java] фоновая проверка: исправных сборок у вендоров пока нет"),
            Err(err) => tracing::warn!("[java] фоновая проверка Java не удалась: {err}"),
        }
    });
}

/// Удаляет временные файлы, оставшиеся от прерванных загрузок прошлых
/// запусков. Имена содержат PID процесса-создателя, поэтому текущий запуск
/// никогда не совпадает с ними — активные загрузки не трогаем.
fn sweep_orphaned_temp_files(data_dir: &std::path::Path) {
    let sweep = |dir: &std::path::Path| {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.contains(".download-") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    };
    // Загрузки Minecraft раскладаны глубже — обходим рекурсивно, но неглубоко:
    // assets/ и libraries/ создают 1-2 уровня каталогов.
    let roots = [data_dir.join("minecraft"), data_dir.join("runtime")];
    let mut stack: Vec<std::path::PathBuf> = roots.to_vec();
    let mut depth_budget = 6;
    while !stack.is_empty() {
        let Some(dir) = stack.pop() else {
            break;
        };
        sweep(&dir);
        if depth_budget == 0 {
            continue;
        }
        depth_budget -= 1;
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_dir() {
                        stack.push(entry.path());
                    }
                }
            }
        }
    }
    // Архивы Java от прерванных установок (про staging-механизм новые
    // не оставляют, но старые сборки могли).
    let runtime_vendor = data_dir.join("runtime");
    if let Ok(entries) = std::fs::read_dir(&runtime_vendor) {
        for vendor in entries.flatten() {
            if let Ok(files) = std::fs::read_dir(vendor.path()) {
                for file in files.flatten() {
                    let name = file.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with("java-21-") {
                        let _ = std::fs::remove_file(file.path());
                    }
                }
            }
        }
    }
}

/// Если при прошлом запуске лаунчер закрылся пока игра работала,
/// `game_session.json` остался на диске. Восстанавливаем сессию:
/// если PID уже мёртв — записываем статистику и чистим файл.
///
/// Вызывать только после того, как токен уже загружен в `AppState`.
// Верхняя граница длительности сессии без heartbeat-а (старый формат
// game_session.json): сервер всё равно отвергает сессии старше суток.
const LEGACY_RECOVERY_CAP_SECS: i64 = 24 * 60 * 60;

fn recover_pending_session(app: &AppHandle, state: &AppState) {
    let data_dir = paths::data_dir(app);
    let Some(pending) = crate::game_guard::read_session(&data_dir) else {
        return;
    };
    // Если игра всё ещё жива — ничего не делаем, spawn в play_game досчитает.
    if crate::game_guard::is_running(&data_dir) {
        return;
    }
    let token = match state.token.lock().unwrap().clone() {
        Some(t) => t,
        None => {
            crate::game_guard::clear_session(&data_dir);
            return;
        }
    };
    let profile_id = state.profile.lock().unwrap().as_ref().map(|p| p.id.clone());
    let http = state.http().clone();
    let app = app.clone();
    let launched_at_str = pending.launched_at.clone();
    // Конец сессии — последний heartbeat лаунчера (пока фронт был жив и
    // опрашивал game_running), а не «сейчас»: между крашем лаунчера и
    // повторным открытием могли пройти часы сна/выходной.
    let last_seen = pending.last_seen.clone().unwrap_or_default();
    tauri::async_runtime::spawn(async move {
        let rfc3339 = &time::format_description::well_known::Rfc3339;
        let parse = |s: &str| time::OffsetDateTime::parse(s, rfc3339).ok();
        let duration = match (parse(&launched_at_str), parse(&last_seen)) {
            (Some(start), Some(end)) => (end - start).whole_seconds().max(0),
            (Some(start), None) => (time::OffsetDateTime::now_utc() - start)
                .whole_seconds()
                .max(0)
                .clamp(0, LEGACY_RECOVERY_CAP_SECS),
            _ => 0,
        };
        crate::game_guard::clear_session(&data_dir);
        if duration > 0 {
            if let Err(e) = backend::record_session(&http, &token, duration, &launched_at_str).await
            {
                tracing::warn!("[stats] восстановление сессии: не удалось записать: {e}");
                if let Some(profile_id) = profile_id.as_deref() {
                    save_pending_session(&data_dir, profile_id, duration, &launched_at_str);
                }
            }
        }
        // Повторяем ранее failed сессии.
        drain_pending_sessions(&http, &app, &data_dir, &token).await;
    });
}

// ---------- Очередь повтора сессий ----------

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct PendingSession {
    /// ID профиля — токен берётся из хранилища сессии при drain,
    /// в саму очередь не пишется.
    profile_id: String,
    duration: i64,
    /// Счётчик неудачных попыток отправки. Сессии без счётчика (старый
    /// формат) получают 1 при первом ретрае. После `MAX_SESSION_ATTEMPTS`
    /// запись отбрасывается — сервер отвергает сессии старше суток, а
    /// вечные ретраи только распухают очередь.
    #[serde(default)]
    attempts: u32,
    launched_at: String,
}

/// Устаревший формат с сырым bearer-токеном на диске (одноразово дочищаем).
#[derive(serde::Deserialize)]
struct LegacyPendingSession {
    token: String,
    duration: i64,
    launched_at: String,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum PendingSessionRecord {
    Current(PendingSession),
    Legacy(LegacyPendingSession),
}

/// Путь к файлу очереди неотправленных сессий.
fn pending_sessions_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("pending-sessions.json")
}

/// Сохраняет сессию в очередь для повтора (только profile id, без токена).
/// После стольких неудачных попыток запись отбрасывается (сервер всё равно
/// отвергает сессии старше суток — вечные ретраи только распухают очередь).
const MAX_SESSION_ATTEMPTS: u32 = 5;

fn save_pending_session(
    data_dir: &std::path::Path,
    profile_id: &str,
    duration: i64,
    launched_at: &str,
) {
    let path = pending_sessions_path(data_dir);
    let mut sessions: Vec<PendingSession> = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<PendingSession>>(&b).ok())
        .unwrap_or_default();
    sessions.push(PendingSession {
        profile_id: profile_id.to_string(),
        duration,
        launched_at: launched_at.to_string(),
        attempts: 0,
    });
    // Атомарно (tmp + rename): крах посреди прямой записи обнулял файл и
    // очередь неотправленных сессий терялась целиком.
    let bytes = serde_json::to_vec(&sessions).unwrap_or_default();
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Пытается отправить все сессии из очереди. Успешные удаляются.
/// Токен читается из хранилища сессии (`session-token.json`);
/// legacy-записи с токеном отправляются один раз и не
/// перезаписываются на диск.
async fn drain_pending_sessions(
    http: &reqwest::Client,
    app: &AppHandle,
    data_dir: &std::path::Path,
    _current_token: &str,
) {
    let path = pending_sessions_path(data_dir);
    let records: Vec<PendingSessionRecord> = match std::fs::read(&path) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
        Err(_) => return,
    };
    if records.is_empty() {
        return;
    }
    tracing::info!(
        "[stats] повтор отправки {} сессий из очереди",
        records.len()
    );
    let mut remaining = Vec::new();
    for record in records {
        match record {
            PendingSessionRecord::Current(mut s) => {
                // Токен мог не сохраниться, или профиль в очереди не совпадает
                // с текущим автологином — тогда запись ждёт своего владельца.
                let token = match load_session_token(app, &s.profile_id) {
                    Some(t) => t,
                    None => {
                        tracing::warn!("[stats] нет сохранённого токена для {}", s.profile_id);
                        s.attempts += 1;
                        if s.attempts < MAX_SESSION_ATTEMPTS {
                            remaining.push(s);
                        } else {
                            tracing::warn!(
                                "[stats] запись сессии {} отброшена: слишком много попыток",
                                s.launched_at
                            );
                        }
                        continue;
                    }
                };
                if let Err(e) =
                    backend::record_session(http, &token, s.duration, &s.launched_at).await
                {
                    tracing::warn!(
                        "[stats] повтор сессии {}/{} не удался: {e}",
                        s.duration,
                        s.launched_at
                    );
                    s.attempts += 1;
                    if s.attempts < MAX_SESSION_ATTEMPTS {
                        remaining.push(s);
                    } else {
                        tracing::warn!(
                            "[stats] запись сессии {} отброшена: слишком много попыток",
                            s.launched_at
                        );
                    }
                }
            }
            PendingSessionRecord::Legacy(s) => {
                // Одноразовая отправка старой записи; при ошибке не сохраняем токен обратно.
                if let Err(e) =
                    backend::record_session(http, &s.token, s.duration, &s.launched_at).await
                {
                    tracing::warn!(
                        "[stats] legacy-сессия {}/{} не отправлена и отброшена: {e}",
                        s.duration,
                        s.launched_at
                    );
                }
            }
        }
    }
    if remaining.is_empty() {
        let _ = std::fs::remove_file(&path);
    } else {
        // Атомарно, как в save_pending_session.
        let bytes = serde_json::to_vec(&remaining).unwrap_or_default();
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

// ---------- Очередь неотправленных отчётов о крашах ----------

/// Лимит тела на auth-сервере — 8 МБ; оставляем запас на JSON-обёртку и
/// остальные поля, чтобы запрос не отвергли по размеру уже при повторе.
const PENDING_CRASH_BODY_LIMIT: usize = 7 * 1024 * 1024;
const MAX_PENDING_CRASHES: usize = 10;
/// Сервер принимает отчёт без ограничения по возрасту, но очередь старых
/// записей только распухает — хватает нескольких попыток.
const MAX_CRASH_ATTEMPTS: u32 = 5;

#[derive(serde::Serialize, serde::Deserialize)]
struct PendingCrash {
    /// Владелец отчёта: токен на диске принадлежит конкретному профилю.
    profile_id: String,
    #[serde(default)]
    attempts: u32,
    // Совместимость с уже сохранённой очередью.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submission_id: Option<uuid::Uuid>,
    #[serde(default)]
    delivered: bool,
    request: backend::ReportCrashRequest,
}

fn pending_crashes_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("pending-crashes.json")
}

/// Размер строки в JSON-теле (без кавычек): экранирование раздувает лог
/// с кавычками, переводами строк и не-ASCII до нескольких раз, поэтому
/// резать по сырым байтам нельзя — сервер отвергнет тело по лимиту.
fn json_escaped_len(text: &str) -> usize {
    serde_json::to_string(text)
        .map(|s| s.len().saturating_sub(2))
        .unwrap_or(text.len())
}

/// Оставляет хвост лога (причина краша в конце) длиной не больше `max` в
/// экранированных байтах. Сначала оценка по сырым байтам, затем уточнение
/// делением, пока хвост реально не впишется.
fn trim_to_json_bytes(text: String, max: usize) -> String {
    if json_escaped_len(&text) <= max {
        return text;
    }
    let marker = "[Stardust] Лог урезан: показан конец файла.\n";
    let marker_len = json_escaped_len(marker);
    if max <= marker_len {
        return text.chars().take(4).collect();
    }
    let mut cut = max - marker_len;
    loop {
        let start = text
            .char_indices()
            .find(|(idx, _)| text.len() - *idx <= cut)
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        let tail = &text[start..];
        if marker_len + json_escaped_len(tail) <= max {
            return format!("{marker}{tail}");
        }
        if start == 0 {
            return format!("{marker}{tail}");
        }
        // Экранирование съело запас: режем ещё вдвое и пробуем снова.
        cut /= 2;
    }
}

/// Урезает тяжёлые поля отчёта, чтобы он целиком уложился в лимит тела.
/// Оставляем хвост каждого лога — в крашах причина в конце. После обрезки
/// проверяем фактическую сериализацию: если всё равно не влезло (например,
/// раздулись имена модов), выбрасываем необязательные логи и урезаем основной.
fn shrink_crash_request(mut req: backend::ReportCrashRequest) -> backend::ReportCrashRequest {
    let budget = PENDING_CRASH_BODY_LIMIT;
    // Заранее делим бюджет с запасом на JSON-обёртку и остальные поля.
    let log_budget = budget * 5 / 10;
    let report_budget = budget / 20;
    let debug_budget = budget / 20;
    let side_budget = budget / 20;

    req.log = trim_to_json_bytes(req.log, log_budget);
    if let Some(text) = req.debug_log.take() {
        req.debug_log = Some(trim_to_json_bytes(text, debug_budget));
    }
    if let Some(text) = req.launcher_log.take() {
        req.launcher_log = Some(trim_to_json_bytes(text, side_budget));
    }
    if let Some(text) = req.jvm_log.take() {
        req.jvm_log = Some(trim_to_json_bytes(text, side_budget));
    }
    if let Some(text) = req.gc_log.take() {
        req.gc_log = Some(trim_to_json_bytes(text, side_budget));
    }
    if let Some(text) = req.crash_report.take() {
        req.crash_report = Some(trim_to_json_bytes(text, report_budget));
    }

    let serialized_len = |req: &backend::ReportCrashRequest| {
        serde_json::to_vec(req).map(|v| v.len()).unwrap_or(usize::MAX)
    };
    if serialized_len(&req) <= budget {
        return req;
    }
    // Не влезло из-за остальных полей — жертвуем необязательными логами.
    req.debug_log = None;
    req.launcher_log = None;
    req.jvm_log = None;
    req.gc_log = None;
    while serialized_len(&req) > budget && !req.log.is_empty() {
        // Сначала длина, потом take: в одном выражении take обнулял строку
        // до вычисления len/2, и лог схлопывался в первые 4 символа.
        let next_budget = req.log.len() / 2;
        let current = std::mem::take(&mut req.log);
        req.log = trim_to_json_bytes(current, next_budget);
    }
    req
}

/// Очередь правят из разных задач (краш игры, drain при входе, повтор после
/// запуска), поэтому все чтения-изменения-записи идут под одним мьютексом.
static PENDING_CRASHES_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> =
    std::sync::OnceLock::new();

fn pending_crashes_lock() -> &'static std::sync::Mutex<()> {
    PENDING_CRASHES_LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

fn read_pending_crashes(path: &std::path::Path) -> Vec<PendingCrash> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    match serde_json::from_slice::<Vec<PendingCrash>>(&bytes) {
        Ok(pending) => pending,
        Err(e) => {
            // Не притворяемся, что очередь пуста: следующая запись затёрла бы
            // файл целиком. Откладываем битое в сторону — отчёты в нём
            // потеряны, но и молча терять их дальше незачем.
            let backup = path.with_extension("json.corrupt");
            let _ = std::fs::rename(path, &backup);
            tracing::error!(
                "[crash] очередь отчётов повреждена ({e}), отложена в {}",
                backup.display()
            );
            Vec::new()
        }
    }
}

/// Заменяет файл очереди атомарно (tmp + rename).
fn write_pending_crashes(path: &std::path::Path, pending: &[PendingCrash]) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(pending)?;
    let tmp = path.with_extension("json.tmp");
    // В отчётах — логи и окружение машины: 0600, как у файла токена.
    #[cfg(unix)]
    let written = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut file| {
                use std::io::Write;
                file.write_all(&bytes)
            })

    };
    #[cfg(not(unix))]
    let written = std::fs::write(&tmp, &bytes);
    written?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, path)
}

fn save_pending_crash(
    data_dir: &std::path::Path,
    profile_id: &str,
    id: uuid::Uuid,
    req: backend::ReportCrashRequest,
) -> std::io::Result<()> {
    let path = pending_crashes_path(data_dir);
    let _guard = pending_crashes_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut pending = read_pending_crashes(&path);
    pending.retain(|p| !p.delivered);
    pending.push(PendingCrash {
        profile_id: profile_id.to_string(),
        attempts: 0,
        submission_id: Some(id),
        delivered: false,
        request: req,
    });
    let extra = pending.len().saturating_sub(MAX_PENDING_CRASHES);
    pending.drain(..extra);
    write_pending_crashes(&path, &pending)
}

/// Обновляет только отправленную запись, не затирая новые отчёты.
fn finish_pending_crash(path: &std::path::Path, id: uuid::Uuid, retry: bool) {
    let _guard = pending_crashes_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut pending = read_pending_crashes(path);
    let Some(index) = pending.iter().position(|p| p.submission_id == Some(id)) else {
        return;
    };
    if retry {
        pending[index].attempts += 1;
    }
    if !retry || pending[index].attempts >= MAX_CRASH_ATTEMPTS {
        pending.remove(index);
    }
    if let Err(e) = write_pending_crashes(path, &pending) {
        tracing::warn!("[crash] не удалось обновить очередь: {e}");
    }
}

fn prepare_pending_crashes(path: &std::path::Path) -> std::io::Result<Vec<PendingCrash>> {
    let _guard = pending_crashes_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut pending = read_pending_crashes(path);
    if pending.iter().any(|p| p.delivered || p.submission_id.is_none()) {
        pending.retain(|p| !p.delivered);
        for item in &mut pending {
            item.submission_id.get_or_insert_with(uuid::Uuid::new_v4);
        }
        // Старые записи получают постоянный ID до первого запроса.
        write_pending_crashes(path, &pending)?;
    }
    Ok(pending)
}

/// Не даёт двум drain идти одновременно: их «остатки» перезаписывали друг
/// друга, а последовательные повторы звали rate-limit. Атомарный флаг, а не
/// мьютекс: страж `std::sync::Mutex` нельзя держать через `await`.
static PENDING_CRASH_DRAINING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Захватывает single-flight и снимает флаг при выходе, в том числе при
/// ошибке или раннем `return`.
struct DrainSlot;

impl DrainSlot {
    fn acquire() -> Option<Self> {
        use std::sync::atomic::Ordering;
        PENDING_CRASH_DRAINING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for DrainSlot {
    fn drop(&mut self) {
        PENDING_CRASH_DRAINING.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Сколько отчётов шлём за один заход. Сервер лимитирует запросы на IP
/// (5/60 с, тот же счётчик, что у логина), поэтому пачка из всей очереди
/// сама себе выбивала 429. Мелочь не проблема — небольшая пачка, а
/// остальное доедет на следующих входах.
const PENDING_CRASH_BATCH: usize = 2;

/// Повторная отправка отчётов, ждавших входа. Записи чужих профилей остаются
/// на месте: токен берётся из файла сессии и принадлежит текущему профилю.
///
/// Мьютекс держится только на время работы с файлом, сеть — вне него, чтобы
/// не блокировать сохранение нового краша.
async fn drain_pending_crashes(
    http: &reqwest::Client,
    app: &tauri::AppHandle,
    data_dir: &std::path::Path,
) {
    // Уже идёт другой drain (вход и восстановление сессии могут стартовать
    // почти одновременно) — второй заход только сожжёт лимит запросов.
    let Some(_drain_slot) = DrainSlot::acquire() else {
        return;
    };
    let path = pending_crashes_path(data_dir);
    let pending = match prepare_pending_crashes(&path) {
        Ok(pending) => pending,
        Err(e) => {
            tracing::warn!("[crash] не удалось подготовить очередь: {e}");
            return;
        }
    };
    for (item, token) in pending.into_iter().filter_map(|item| {
        // Отчёты без токена своего владельца не занимают место в пачке.
        let token = load_session_token(app, &item.profile_id)?;
        Some((item, token))
    }).take(PENDING_CRASH_BATCH) {
        let Some(id) = item.submission_id else { continue };
        let retry = match backend::report_crash(http, &token, &item.request, id).await {
            Ok(resp) => {
                if let Some(resp) = resp.filter(|r| r.ai_enabled) {
                    spawn_crash_ai_poll(app, http, &token, resp.report_id);
                }
                false
            }
            Err(backend::ReportCrashError::Permanent(e)) => {
                tracing::error!("[crash] отчёт из очереди отвергнут: {e}");
                false
            }
            Err(backend::ReportCrashError::Retryable(e)) => {
                tracing::warn!("[crash] повтор отчёта не удался: {e}");
                true
            }
        };
        finish_pending_crash(&path, id, retry);
    }
}

/// Запускает drain в фоне — из мест, где нельзя блокировать вход.
fn drain_pending_crashes_spawn(app: &AppHandle) {
    let app = app.clone();
    let http = app.state::<AppState>().http();
    let data_dir = paths::data_dir(&app);
    tauri::async_runtime::spawn(async move {
        drain_pending_crashes(&http, &app, &data_dir).await;
    });
}

// ---------- Аутентификация (auth-сервер) ----------

/// Вход по логину/паролю на auth-сервере.
///
/// Возвращает либо профиль (вход завершён), либо требование второго фактора.
/// При 2FA сессия ещё не выдана: фронтенд собирает код и зовёт `login_2fa`.
#[tauri::command]
async fn login(
    username: String,
    password: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<LoginOutcome, String> {
    if username.trim().is_empty() || password.is_empty() {
        return Err("Введите логин и пароль".into());
    }

    match backend::login(&state.http(), username.trim(), &password).await? {
        protocol::LoginResult::Ok(auth) => {
            persist_session(&state, &app, auth.profile.clone(), auth.token)?;
            Ok(LoginOutcome::Ok {
                profile: auth.profile,
            })
        }
        protocol::LoginResult::TwoFactorRequired {
            challenge,
            hint,
            button_approval,
        } => Ok(LoginOutcome::TwoFactorRequired {
            challenge,
            hint,
            button_approval,
        }),
    }
}

/// Подтверждение второго фактора: код из Telegram по `challenge` из `login`.
/// При успехе выдаётся сессия и сохраняется так же, как при обычном входе.
#[tauri::command]
async fn login_2fa(
    challenge: String,
    code: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<PlayerProfile, String> {
    if code.trim().is_empty() {
        return Err("Введите код из Telegram".into());
    }
    let auth = backend::login_2fa(&state.http(), &challenge, code.trim()).await?;
    persist_session(&state, &app, auth.profile.clone(), auth.token)?;
    Ok(auth.profile)
}

/// Преобразует `ChallengeStatus` из бэкенда в `ChallengeOutcome` для фронтенда.
/// Для сценариев входа (2FA, passwordless) при подтверждении сохраняет сессию
/// и возвращает профиль. Используется командами опроса статуса.
fn apply_login_challenge_status(
    state: &State<AppState>,
    app: &AppHandle,
    status: protocol::ChallengeStatus,
) -> Result<ChallengeOutcome, String> {
    match status {
        protocol::ChallengeStatus::Pending => Ok(ChallengeOutcome::Pending),
        protocol::ChallengeStatus::Approved { auth } => {
            // Для сценариев входа сервер всегда присылает сессию.
            let auth = auth.ok_or("Сервер не выдал сессию при подтверждении")?;
            persist_session(state, app, auth.profile.clone(), auth.token)?;
            Ok(ChallengeOutcome::Approved {
                profile: Some(auth.profile),
            })
        }
        protocol::ChallengeStatus::Denied => Ok(ChallengeOutcome::Denied),
        protocol::ChallengeStatus::Expired => Ok(ChallengeOutcome::Expired),
    }
}

/// Опрос подтверждения входа кнопкой «Это я» в Telegram (обычная 2FA).
/// При подтверждении сохраняет сессию и возвращает профиль.
#[tauri::command]
async fn login_2fa_status(
    challenge: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<ChallengeOutcome, String> {
    let status = backend::login_2fa_status(&state.http(), &challenge).await?;
    apply_login_challenge_status(&state, &app, status)
}

/// Вход без пароля: по нику. Возвращает требование подтверждения кнопкой в
/// Telegram; фронтенд затем опрашивает `passwordless_status`.
#[tauri::command]
async fn passwordless_login(
    username: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<LoginOutcome, String> {
    let trimmed = username.trim();
    if trimmed.is_empty() {
        return Err("Введите логин".into());
    }
    match backend::passwordless_login(&state.http(), trimmed).await? {
        protocol::LoginResult::Ok(auth) => {
            persist_session(&state, &app, auth.profile.clone(), auth.token)?;
            Ok(LoginOutcome::Ok {
                profile: auth.profile,
            })
        }
        protocol::LoginResult::TwoFactorRequired {
            challenge,
            hint,
            button_approval,
        } => Ok(LoginOutcome::TwoFactorRequired {
            challenge,
            hint,
            button_approval,
        }),
    }
}

/// Опрос подтверждения входа без пароля. При подтверждении сохраняет сессию.
#[tauri::command]
async fn passwordless_status(
    challenge: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<ChallengeOutcome, String> {
    let status = backend::passwordless_status(&state.http(), &challenge).await?;
    apply_login_challenge_status(&state, &app, status)
}

/// Запуск сброса пароля: по нику. Возвращает challenge для подтверждения
/// кнопкой в Telegram; фронтенд опрашивает `password_reset_status`.
#[tauri::command]
async fn password_reset_start(
    username: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<LoginOutcome, String> {
    let trimmed = username.trim();
    if trimmed.is_empty() {
        return Err("Введите логин".into());
    }
    match backend::password_reset_start(&state.http(), trimmed).await? {
        protocol::LoginResult::Ok(auth) => {
            persist_session(&state, &app, auth.profile.clone(), auth.token)?;
            Ok(LoginOutcome::Ok {
                profile: auth.profile,
            })
        }
        protocol::LoginResult::TwoFactorRequired {
            challenge,
            hint,
            button_approval,
        } => Ok(LoginOutcome::TwoFactorRequired {
            challenge,
            hint,
            button_approval,
        }),
    }
}

/// Опрос подтверждения сброса пароля. При подтверждении возвращает `Approved`
/// БЕЗ профиля — сессия не выдаётся, пароль ещё не сменён. Лаунчер показывает
/// форму нового пароля и вызывает `password_reset_confirm`.
#[tauri::command]
async fn password_reset_status(
    challenge: String,
    state: State<'_, AppState>,
) -> Result<ChallengeOutcome, String> {
    match backend::password_reset_status(&state.http(), &challenge).await? {
        protocol::ChallengeStatus::Pending => Ok(ChallengeOutcome::Pending),
        protocol::ChallengeStatus::Approved { .. } => {
            Ok(ChallengeOutcome::Approved { profile: None })
        }
        protocol::ChallengeStatus::Denied => Ok(ChallengeOutcome::Denied),
        protocol::ChallengeStatus::Expired => Ok(ChallengeOutcome::Expired),
    }
}

/// Установка нового пароля после подтверждения сброса в Telegram. Сессия не
/// выдаётся: после успеха пользователь входит с новым паролем как обычно.
#[tauri::command]
async fn password_reset_confirm(
    challenge: String,
    code: String,
    new_password: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if new_password.len() < 6 {
        return Err("Пароль: минимум 6 символов".into());
    }
    if code.trim().is_empty() {
        return Err("Введите код подтверждения".into());
    }
    backend::password_reset_confirm(&state.http(), &challenge, &code, &new_password).await
}

/// Регистрация нового аккаунта на auth-сервере.
///
/// Базовая валидация дублируется на сервере; здесь — ранний отказ
/// без сетевого запроса ради отзывчивости UI.
#[tauri::command]
async fn register(
    username: String,
    password: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<PlayerProfile, String> {
    let trimmed = username.trim();
    if trimmed.len() < 3 {
        return Err("Имя игрока: минимум 3 символа".into());
    }
    if password.len() < 6 {
        return Err("Пароль: минимум 6 символов".into());
    }

    let auth = backend::register(&state.http(), trimmed, &password).await?;
    persist_session(&state, &app, auth.profile.clone(), auth.token)?;
    Ok(auth.profile)
}

/// Завершить сессию.
///
/// Пока игра запущена (или вот-вот стартует — фаза скачивания до записи PID),
/// выход запрещён: сессия и токен уже уехали в JVM запущенного Minecraft, а
/// статистика/скин игры засчитались бы на следующий аккаунт. Кнопка «Играть»
/// блокируется через `busy`, но `logout` могли позвать из настроек поверх.
#[tauri::command]
async fn logout(state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    let _guard = state.launch_lock.lock().await;
    if state.game.lock().unwrap().is_some() || crate::game_guard::is_running(&paths::data_dir(&app))
    {
        return Err("Закройте Minecraft перед выходом из аккаунта".into());
    }
    let token = state.token.lock().unwrap().take();
    clear_runtime_session(&state);
    remove_saved_session(&app);
    if let Some(token) = token {
        // Если сервер уже недоступен — локально всё равно считаем, что вышли.
        let _ = backend::logout(&state.http(), &token).await;
    }
    Ok(())
}

/// Запускает фоновую задачу, которая каждые 15 минут тянет статистику
/// и эмитит событие `stats-updated`. Запускается не более одного раза
/// (флаг `stats_poller_running`). Останавливается, когда токен пропадает.
fn spawn_stats_poller(app: &AppHandle, state: &AppState) {
    let mut running = state.stats_poller_running.lock().unwrap();
    if *running {
        return;
    }
    *running = true;
    drop(running);

    let http = state.http().clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let data_dir = crate::paths::data_dir(&app);
        let cache_path = data_dir.join("cached-stats.json");

        // Первый запрос сразу при старте, потом каждые 15 минут.
        loop {
            let token = match app.state::<AppState>().token.lock().unwrap().clone() {
                Some(t) => t,
                None => break,
            };
            match backend::get_stats(&http, &token).await {
                Ok(stats) => {
                    // Кешируем на диск (best-effort).
                    let _ =
                        std::fs::write(&cache_path, serde_json::to_vec(&stats).unwrap_or_default());
                    let _ = app.emit("stats-updated", stats);
                }
                Err(e) => {
                    tracing::warn!("[stats] поллинг: {e}");
                    // Пробуем отдать кешированные данные.
                    if let Ok(bytes) = std::fs::read(&cache_path) {
                        if let Ok(stats) = serde_json::from_slice::<protocol::PlayerStats>(&bytes) {
                            let _ = app.emit("stats-updated", stats);
                        }
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(15 * 60)).await;
        }
        // Сбрасываем флаг, чтобы при следующем логине поллер запустился снова.
        *app.state::<AppState>().stats_poller_running.lock().unwrap() = false;
    });
}

/// Текущий профиль: сначала берём runtime-сессию, затем пробуем поднять
/// сохранённый `session.json` и проверить токен на auth-сервере.
#[tauri::command]
async fn current_profile(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<Option<PlayerProfile>, String> {
    if let Some(profile) = state.profile.lock().unwrap().clone() {
        return Ok(Some(profile));
    }

    let Some(saved) = read_saved_session(&app) else {
        return Ok(None);
    };

    match backend::session(&state.http(), &saved.token).await {
        Ok(profile) => {
            set_runtime_session(&state, profile.clone(), saved.token);
            recover_pending_session(&app, &state);
            // Автологин — тоже вход: досылаем отчёты о крашах, которые не
            // ушли, пока сессии не было (смена пароля её отозвала, сеть падала).
            drain_pending_crashes_spawn(&app);
            spawn_stats_poller(&app, &state);
            Ok(Some(profile))
        }
        Err(backend::SessionError::Unauthorized(e)) => {
            tracing::warn!("[session] сессия недействительна ({e}), очищаем");
            clear_runtime_session(&state);
            remove_saved_session(&app);
            Ok(None)
        }
        Err(e) => {
            // Сеть/5xx — НЕ удаляем сессию, работаем оффлайн.
            tracing::warn!("[session] сервер недоступен ({e}), работаем оффлайн");
            let profile = saved.profile.clone();
            set_runtime_session(&state, profile.clone(), saved.token);
            recover_pending_session(&app, &state);
            // Токен на руках — попробуем дослать отчёты: если сеть уже
            // вернулась, они уйдут сейчас.
            drain_pending_crashes_spawn(&app);
            spawn_stats_poller(&app, &state);
            Ok(Some(profile))
        }
    }
}

// ---------- Настройки ----------

fn get_settings_cached(state: &State<AppState>, app: &AppHandle) -> Settings {
    let mut cached = state.settings.lock().unwrap();
    if let Some(ref s) = *cached {
        return s.clone();
    }
    let s = read_settings(app);
    *cached = Some(s.clone());
    s
}

#[tauri::command]
async fn get_settings(state: State<'_, AppState>, app: AppHandle) -> Result<Settings, String> {
    Ok(get_settings_cached(&state, &app))
}

#[tauri::command]
async fn save_settings(
    mut settings: Settings,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    let previous_memory_mb = get_settings_cached(&state, &app).memory_mb;
    let below_minimum = settings.memory_mb < MEMORY_MIN_MB;
    if below_minimum && settings.memory_mb != previous_memory_mb && !can_lower_memory(&state).await {
        return Err(format!(
            "Выделять меньше {MEMORY_MIN_MB} МБ могут только подтверждённые администраторы"
        ));
    }
    normalize_settings(&mut settings, below_minimum);
    write_settings(&app, &settings)?;
    *state.http.lock().unwrap() = create_http_client(&settings.proxy_type);
    *state.settings.lock().unwrap() = Some(settings);
    Ok(())
}

#[tauri::command]
async fn get_memory_limits(state: State<'_, AppState>) -> Result<MemoryLimits, String> {
    Ok(memory_limits(can_lower_memory(&state).await))
}

async fn can_lower_memory(state: &State<'_, AppState>) -> bool {
    let Ok((_, token)) = current_session(state) else {
        return false;
    };
    launch_account_is_admin(&state.http(), &token).await.unwrap_or(false)
}

async fn launch_account_is_admin(client: &reqwest::Client, token: &str) -> Result<bool, String> {
    let account = tokio::time::timeout(Duration::from_secs(5), backend::account_info(client, token))
        .await
        .map_err(|_| "Сервер не ответил вовремя".to_string())??;
    Ok(account.is_admin)
}

/// Включить/выключить автообновление лаунчера.
#[tauri::command]
async fn set_auto_update(
    enabled: bool,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    let mut settings = read_settings(&app);
    settings.auto_update = enabled;
    write_settings(&app, &settings)?;
    *state.settings.lock().unwrap() = Some(settings);
    Ok(())
}

/// Включить/выключить бета-канал обновлений (pre-release версии).
#[tauri::command]
async fn set_beta_updates(
    enabled: bool,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    let mut settings = read_settings(&app);
    settings.beta_updates = enabled;
    write_settings(&app, &settings)?;
    *state.settings.lock().unwrap() = Some(settings);
    Ok(())
}

#[tauri::command]
async fn reset_settings(state: State<'_, AppState>, app: AppHandle) -> Result<Settings, String> {
    let settings = Settings::default();
    write_settings(&app, &settings)?;
    *state.http.lock().unwrap() = create_http_client(&settings.proxy_type);
    *state.settings.lock().unwrap() = Some(settings.clone());
    Ok(settings)
}

#[tauri::command]
async fn list_java_installations(app: AppHandle) -> Result<Vec<JavaInstallation>, String> {
    let data_dir = paths::data_dir(&app);
    tauri::async_runtime::spawn_blocking(move || java::list_installations(&data_dir))
        .await
        .map_err(|e| format!("Поиск Java был прерван: {e}"))
}

#[tauri::command]
async fn list_java_installations_deep(app: AppHandle) -> Result<Vec<JavaInstallation>, String> {
    let data_dir = paths::data_dir(&app);
    tauri::async_runtime::spawn_blocking(move || java::list_installations_deep(&data_dir))
        .await
        .map_err(|e| format!("Глубокий поиск Java был прерван: {e}"))
}

#[tauri::command]
fn list_java_download_vendors(app: AppHandle) -> Vec<java::JavaVendorInfo> {
    // Для мажора, который нужен активной сборке: у 25 есть только Temurin,
    // и кнопки остальных вендоров гарантированно упали бы на валидации.
    java::list_download_vendors(java::required_major(&paths::data_dir(&app)))
}

/// Состояние Java, которой реально запускается игра: нужный мажор, активная
/// установка и её уязвимость. Предупреждение и «Исправить» в настройках
/// смотрят только на неё, а не на все рантаймы в кэше.
#[tauri::command]
async fn get_java_status(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<java::JavaStatus, String> {
    let data_dir = paths::data_dir(&app);
    let settings = get_settings_cached(&state, &app);
    tauri::async_runtime::spawn_blocking(move || {
        java::java_status(
            &data_dir,
            settings.java_provider,
            settings.java_custom_path.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("Проверка Java была прервана: {e}"))
}

#[tauri::command]
async fn download_java(
    vendor: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let vendor = java::JavaVendor::parse(&vendor)
        .ok_or_else(|| format!("Неизвестный поставщик Java: {vendor}"))?;
    if matches!(vendor, java::JavaVendor::Oracle) {
        return Err("Oracle JDK можно выбрать только вручную через путь к java".to_string());
    }
    // download_java делает remove_dir_all(runtime) — без лока он сносит рантайм
    // из-под запущенной игры/одновременного play_game. Тот же лок, что у
    // play_game/relocate: сериализуем разрушительные операции с данными.
    let _guard = state.launch_lock.lock().await;
    // Проверяем ПОСЛЕ захвата лока: проверка до него оставляла окно, в
    // которое play_game успевал стартовать и открывал сессию с рантаймом,
    // который мы через секунду удаляли бы.
    if state.game.lock().unwrap().is_some() || crate::game_guard::is_running(&paths::data_dir(&app))
    {
        return Err("Закройте Minecraft перед заменой Java".into());
    }
    let data_dir = paths::data_dir(&app);
    // Отдельный канал: иначе Settings → «Скачать Java» залипает в глобальном
    // progress и блокирует кнопку «Играть» на главном экране.
    let progress = crate::progress::Progress::for_java_download(app.clone());
    let (path, actual) = java::download_java(vendor, &progress, &state.http(), &data_dir).await?;
    // Настройки должны указывать на ту Java, которая реально лежит на диске:
    // при отсутствии фикса у запрошенного вендора скачана сборка соседа.
    set_java_provider(&state, &app, actual);
    Ok(path.to_string_lossy().into_owned())
}

/// Переводит настройки на управляемый runtime указанного вендора.
fn set_java_provider(state: &State<'_, AppState>, app: &AppHandle, actual: java::JavaVendor) {
    let mut settings = get_settings_cached(state, app);
    settings.java_provider = match actual {
        java::JavaVendor::Temurin => JavaProvider::Temurin,
        java::JavaVendor::Corretto => JavaProvider::Corretto,
        java::JavaVendor::Microsoft => JavaProvider::Microsoft,
        java::JavaVendor::Zulu => JavaProvider::Zulu,
        java::JavaVendor::Oracle => JavaProvider::Temurin,
    };
    settings.java_custom_path = None;
    if let Err(err) = write_settings(app, &settings) {
        tracing::warn!("[java] не удалось сохранить провайдера Java: {err}");
        return;
    }
    *state.settings.lock().unwrap() = Some(settings);
}

/// Кнопка «Исправить» у предупреждения о CVE-2026-114938.
///
/// В отличие от фоновой проверки (раз в сутки, молча), здесь игрок ждёт
/// результат: сетевые запросы идут всегда, а неудача возвращается ошибкой.
/// `vendor` — текущий управляемый рантайм из настроек, чтобы не пересаживать
/// игрока на чужую сборку без нужды.
#[tauri::command]
async fn install_fixed_java(
    vendor: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<java::FixedJava, String> {
    // Тот же лок и та же проверка, что у download_java: операция удаляет
    // рантаймы (drop_stale_vulnerable_runtimes) и пишет те же каталоги.
    let _guard = state.launch_lock.lock().await;
    if state.game.lock().unwrap().is_some() || crate::game_guard::is_running(&paths::data_dir(&app))
    {
        return Err("Закройте Minecraft перед заменой Java".into());
    }
    let preferred = match vendor.as_deref() {
        Some(raw) => Some(
            java::JavaVendor::parse(raw)
                .ok_or_else(|| format!("Неизвестный поставщик Java: {raw}"))?,
        ),
        None => None,
    }
    .filter(|v| !matches!(v, java::JavaVendor::Oracle));
    let data_dir = paths::data_dir(&app);
    // Игрок мог не выбрать вендора: берём того, чья сборка реально запускает
    // игру, а не умолчание — иначе фикс 25 поставит Temurin поверх
    // выбранного Zulu или наоборот.
    let preferred = preferred.or_else(|| {
        let settings = get_settings_cached(&state, &app);
        java::java_status(
            &data_dir,
            settings.java_provider,
            settings.java_custom_path.as_deref(),
        )
        .active
        .and_then(|active| java::vendor_of_runtime_path(&active.home))
    });
    let progress = crate::progress::Progress::for_java_download(app.clone());
    let fixed = java::install_fixed_java(preferred, &progress, &state.http(), &data_dir).await?;
    // Возвращённый вендор — тот, чью сборку скачали последней. Если игрок
    // выбрал, скажем, Zulu, а фикс нашёлся только у Corretto, пересаживать
    // его незачем при условии, что у Zulu теперь есть исправные рантаймы
    // по всем починенным мажорам.
    let keep_preferred = preferred.is_some_and(|vendor| {
        java::has_patched_runtime(&data_dir, vendor, &fixed.patched_majors)
    });
    if !keep_preferred {
        if let Some(actual) = java::JavaVendor::parse(&fixed.vendor) {
            set_java_provider(&state, &app, actual);
        }
    }
    // Настройки могли быть открыты: без события список и бейдж останутся
    // показывать старую уязвимую сборку.
    let _ = app.emit(crate::progress::JAVA_RUNTIME_CHANGED_EVENT, ());
    Ok(fixed)
}

#[tauri::command]
async fn download_temurin_java(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    download_java("temurin".to_string(), app, state).await
}

// ---------- Среда запуска ----------

#[tauri::command]
fn app_info(app: AppHandle) -> AppInfo {
    AppInfo {
        mode: paths::launch_mode().as_str().to_string(),
        exe_dir: paths::exe_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .to_string_lossy()
            .to_string(),
        portable_marker: paths::portable_marker_exists(),
        data_dir: paths::data_dir(&app).to_string_lossy().to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

#[tauri::command]
fn get_data_directory_info(app: AppHandle) -> DataDirectoryInfo {
    let default_path = paths::default_data_dir(&app);
    let path = paths::configured_data_dir(&app).unwrap_or_else(|| default_path.clone());
    DataDirectoryInfo {
        path: path.to_string_lossy().into_owned(),
        default_path: default_path.to_string_lossy().into_owned(),
        selection_required: paths::selection_required(&app),
    }
}

#[tauri::command]
async fn choose_data_directory() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Выберите папку данных Stardust")
            .pick_folder()
            .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("выбор папки был прерван: {e}"))
}

#[tauri::command]
async fn relocate_data_directory(
    path: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<DataDirectoryInfo, String> {
    // launch_lock закрывает окно «запустили игру (фаза скачивания, pid ещё
    // не записан) и параллельно переносим/удаляем папку с данными».
    let _guard = state.launch_lock.lock().await;
    if state.game.lock().unwrap().is_some() || crate::game_guard::is_running(&paths::data_dir(&app))
    {
        return Err("Закройте Minecraft перед переносом папки данных".into());
    }

    let destination = PathBuf::from(path);
    let app_for_transfer = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        relocate_data_directory_on_disk(&app_for_transfer, &destination)
    })
    .await
    .map_err(|e| format!("перенос папки был прерван: {e}"))??;

    let settings = read_settings(&app);
    *state.http.lock().unwrap() = create_http_client(&settings.proxy_type);
    *state.settings.lock().unwrap() = Some(settings);
    let active_dir = paths::data_dir(&app);
    if active_dir != destination_from_config(&app)? {
        return Err(format!(
            "после переноса лаунчер не смог переключиться на новую папку: {}",
            active_dir.display()
        ));
    }
    tracing::info!(
        "[data-dir] перенос завершён, текущая папка: {}",
        active_dir.display()
    );

    Ok(get_data_directory_info(app))
}

#[tauri::command]
async fn reset_data_directory(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<DataDirectoryInfo, String> {
    let default_path = paths::default_data_dir(&app);
    if paths::data_dir(&app) == default_path {
        return Ok(get_data_directory_info(app));
    }
    // Аналогично relocate: лок против одновременного запуска игры.
    let _guard = state.launch_lock.lock().await;
    if state.game.lock().unwrap().is_some() || crate::game_guard::is_running(&paths::data_dir(&app))
    {
        return Err("Закройте Minecraft перед сбросом папки данных".into());
    }

    let app_for_transfer = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        relocate_data_directory_on_disk(&app_for_transfer, &default_path)
    })
    .await
    .map_err(|e| format!("сброс папки был прерван: {e}"))??;

    let settings = read_settings(&app);
    *state.http.lock().unwrap() = create_http_client(&settings.proxy_type);
    *state.settings.lock().unwrap() = Some(settings);
    Ok(get_data_directory_info(app))
}

fn destination_from_config(app: &AppHandle) -> Result<PathBuf, String> {
    paths::configured_data_dir(app)
        .ok_or_else(|| "после переноса не найден файл расположения данных".to_string())
}

fn relocate_data_directory_on_disk(app: &AppHandle, destination: &Path) -> Result<(), String> {
    if !destination.is_absolute() {
        return Err("Выберите абсолютный путь к папке".into());
    }

    let source = paths::data_dir(app);
    let source = paths::canonical_clean(&source)
        .map_err(|e| format!("не удалось открыть текущую папку данных: {e}"))?;
    std::fs::create_dir_all(destination)
        .map_err(|e| format!("не удалось создать выбранную папку: {e}"))?;
    let destination = paths::canonical_clean(destination)
        .map_err(|e| format!("не удалось открыть выбранную папку: {e}"))?;

    tracing::info!(
        "[data-dir] перенос: source={}, destination={}, source_exists={}, destination_exists={}",
        source.display(),
        destination.display(),
        source.exists(),
        destination.exists()
    );

    if source == destination {
        paths::set_data_dir(app, &destination)?;
        return Ok(());
    }
    if destination.starts_with(&source) || source.starts_with(&destination) {
        return Err("Новая папка не может находиться внутри текущей папки данных".into());
    }
    if has_entries(&destination)? {
        return Err("Выберите пустую папку, чтобы не перезаписать существующие файлы".into());
    }

    emit_data_directory_progress(
        app,
        DataDirectoryProgress {
            phase: "scanning".into(),
            label: "Подсчитываем файлы…".into(),
            fraction: None,
            copied_bytes: 0,
            total_bytes: 0,
            copied_files: 0,
            total_files: 0,
        },
    );
    let mut totals = TransferTotals::default();
    scan_directory(&source, &mut totals)?;
    tracing::info!(
        "[data-dir] перенос: найдено файлов={}, байт={}",
        totals.files,
        totals.bytes
    );

    if totals.files == 0 {
        paths::set_data_dir(app, &destination)?;
        return Ok(());
    }

    let parent = destination
        .parent()
        .ok_or("не удалось определить родительскую папку назначения")?;
    let staging = parent.join(format!(".stardust-transfer-{}", std::process::id()));
    if staging.exists() {
        return Err("обнаружена незавершённая предыдущая попытка переноса; удалите папку .stardust-transfer-* рядом с выбранной папкой".into());
    }
    std::fs::create_dir(&staging).map_err(|e| format!("не удалось подготовить перенос: {e}"))?;
    tracing::debug!("[data-dir] staging={}", staging.display());

    let result = (|| {
        let mut reporter = TransferReporter::new(app, totals);
        copy_directory(&source, &staging, &mut reporter)?;
        reporter.emit(true);
        emit_data_directory_progress(
            app,
            DataDirectoryProgress {
                phase: "finalizing".into(),
                label: "Завершаем перенос…".into(),
                fraction: Some(1.0),
                copied_bytes: totals.bytes,
                total_bytes: totals.bytes,
                copied_files: totals.files,
                total_files: totals.files,
            },
        );
        std::fs::remove_dir(&destination)
            .map_err(|e| format!("не удалось подготовить выбранную папку: {e}"))?;
        std::fs::rename(&staging, &destination)
            .map_err(|e| format!("не удалось завершить перенос: {e}"))?;
        paths::set_data_dir(app, &destination)?;
        if let Err(e) = std::fs::remove_dir_all(&source) {
            tracing::warn!(
                "[data-dir] данные перенесены, но старая папка осталась {}: {e}",
                source.display()
            );
        }
        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

#[derive(Default, Clone, Copy)]
struct TransferTotals {
    bytes: u64,
    files: u64,
}

fn scan_directory(directory: &Path, totals: &mut TransferTotals) -> Result<(), String> {
    for entry in std::fs::read_dir(directory)
        .map_err(|e| format!("не удалось прочитать {}: {e}", directory.display()))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_dir() {
            scan_directory(&entry.path(), totals)?;
        } else if file_type.is_file() || file_type.is_symlink() {
            totals.files += 1;
            if file_type.is_file() {
                totals.bytes = totals
                    .bytes
                    .saturating_add(entry.metadata().map_err(|e| e.to_string())?.len());
            }
        }
    }
    Ok(())
}

fn has_entries(directory: &Path) -> Result<bool, String> {
    Ok(std::fs::read_dir(directory)
        .map_err(|e| format!("не удалось прочитать выбранную папку: {e}"))?
        .next()
        .transpose()
        .map_err(|e| e.to_string())?
        .is_some())
}

struct TransferReporter<'a> {
    app: &'a AppHandle,
    totals: TransferTotals,
    copied: TransferTotals,
    last_emit: Instant,
}

impl<'a> TransferReporter<'a> {
    fn new(app: &'a AppHandle, totals: TransferTotals) -> Self {
        Self {
            app,
            totals,
            copied: TransferTotals::default(),
            last_emit: Instant::now() - Duration::from_secs(1),
        }
    }

    fn copied_file(&mut self, bytes: u64) {
        self.copied.files += 1;
        self.copied.bytes = self.copied.bytes.saturating_add(bytes);
        self.emit(false);
    }

    fn emit(&mut self, force: bool) {
        if !force && self.last_emit.elapsed() < Duration::from_millis(100) {
            return;
        }
        self.last_emit = Instant::now();
        let fraction = if self.totals.bytes > 0 {
            self.copied.bytes as f64 / self.totals.bytes as f64
        } else {
            self.copied.files as f64 / self.totals.files.max(1) as f64
        };
        emit_data_directory_progress(
            self.app,
            DataDirectoryProgress {
                phase: "copying".into(),
                label: "Переносим файлы…".into(),
                fraction: Some(fraction),
                copied_bytes: self.copied.bytes,
                total_bytes: self.totals.bytes,
                copied_files: self.copied.files,
                total_files: self.totals.files,
            },
        );
    }
}

fn copy_directory(
    source: &Path,
    destination: &Path,
    reporter: &mut TransferReporter<'_>,
) -> Result<(), String> {
    for entry in std::fs::read_dir(source)
        .map_err(|e| format!("не удалось прочитать {}: {e}", source.display()))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = destination.join(entry.file_name());
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_dir() {
            std::fs::create_dir(&target)
                .map_err(|e| format!("не удалось создать {}: {e}", target.display()))?;
            copy_directory(&entry.path(), &target, reporter)?;
        } else if file_type.is_file() {
            let bytes = std::fs::copy(entry.path(), &target)
                .map_err(|e| format!("не удалось скопировать {}: {e}", entry.path().display()))?;
            reporter.copied_file(bytes);
        } else if file_type.is_symlink() {
            let link_target = std::fs::read_link(entry.path()).map_err(|e| {
                format!(
                    "не удалось прочитать ссылку {}: {e}",
                    entry.path().display()
                )
            })?;
            create_symlink(&link_target, &target, entry.path().is_dir()).map_err(|e| {
                format!(
                    "не удалось перенести ссылку {}: {e}",
                    entry.path().display()
                )
            })?;
            reporter.copied_file(0);
        } else {
            return Err(format!(
                "неподдерживаемый тип файла: {}",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

fn create_symlink(target: &Path, link: &Path, directory: bool) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let _ = directory;
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        if directory {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
}

fn emit_data_directory_progress(app: &AppHandle, progress: DataDirectoryProgress) {
    let _ = app.emit("launcher://data-directory-progress", progress);
}

// ---------- Скин (хранится на сервере, привязан к аккаунту) ----------

/// UUID текущего залогиненного аккаунта, либо ошибка «нужен вход».
fn current_session(state: &State<AppState>) -> Result<(String, String), String> {
    let uuid = state
        .profile
        .lock()
        .unwrap()
        .as_ref()
        .map(|p| p.id.clone())
        .ok_or_else(|| "Сначала войдите в аккаунт".to_string())?;
    let token = state
        .token
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "Сессия не найдена, войдите снова".to_string())?;
    Ok((uuid, token))
}

/// Прочитать скин текущего аккаунта с сервера.
///
/// Скин привязан к аккаунту (UUID), поэтому при смене аккаунта на том же
/// устройстве показывается скин нового игрока. Если вход не выполнен или
/// скин не задан — возвращаем пустой скин с моделью по умолчанию.
/// После загрузки с сервера сохраняем кеш на диск для мгновенного
/// отображения при следующем запуске.
#[tauri::command]
async fn get_skin(state: State<'_, AppState>, app: AppHandle) -> Result<Skin, String> {
    let Ok((uuid, _token)) = current_session(&state) else {
        return Ok(Skin {
            data_url: None,
            model: "classic".into(),
            cape_url: None,
            source: None,
        });
    };

    let (skin_result, cape_result) = {
        let http = state.http();
        tokio::join!(backend::get_skin(&http, &uuid), async {
            backend::get_cape(&http, &uuid)
                .await
                .ok()
                .flatten()
                .map(|b64| format!("data:image/png;base64,{b64}"))
        },)
    };

    let result = match skin_result? {
        Some(fetched) => Skin {
            data_url: Some(format!("data:image/png;base64,{}", fetched.png_base64)),
            model: normalize_model(&fetched.model),
            cape_url: cape_result,
            source: fetched.source,
        },
        None => Skin {
            data_url: None,
            model: "classic".into(),
            cape_url: None,
            source: None,
        },
    };

    // Сохраняем кеш на диск.
    let cache_dir = crate::paths::skin_cache_dir(&app);
    let _ = tokio::fs::create_dir_all(&cache_dir).await;
    let cache_path = cache_dir.join(format!("{uuid}.json"));
    if let Ok(json) = serde_json::to_string(&result) {
        let _ = tokio::fs::write(&cache_path, json).await;
    }

    Ok(result)
}

/// Прочитать кеш скина с диска (без сети, мгновенно).
/// Вызывается при старте для мгновенного отображения, пока идёт запрос к серверу.
#[tauri::command]
async fn load_skin_cache(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<Option<Skin>, String> {
    let uuid = match state.profile.lock().unwrap().as_ref() {
        Some(p) => p.id.clone(),
        None => return Ok(None),
    };
    let cache_path = crate::paths::skin_cache_dir(&app).join(format!("{uuid}.json"));
    match tokio::fs::read_to_string(&cache_path).await {
        Ok(json) => match serde_json::from_str::<Skin>(&json) {
            Ok(skin) => Ok(Some(skin)),
            // Битый кеш — не ошибка для юзера: отдаём пусто, серверный get_skin
            // в reload() всё равно перезапишет. Раньше Err обрывал промис в
            // skin.tsx и reload() не вызывался вовсе.
            Err(e) => {
                tracing::warn!("[skin] кеш повреждён ({}): {e}", cache_path.display());
                let _ = tokio::fs::remove_file(&cache_path).await;
                Ok(None)
            }
        },
        Err(_) => Ok(None),
    }
}

/// Сохранить скин текущего аккаунта на сервере: принимает data-URL PNG и модель.
#[tauri::command]
async fn set_skin(
    data_url: String,
    model: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let (uuid, token) = current_session(&state)?;

    // Ожидаем `data:image/png;base64,XXXX`.
    let b64 = data_url
        .split_once(',')
        .map(|(_, d)| d)
        .ok_or("Неверный формат изображения")?;

    // Локальная проверка сигнатуры PNG до отправки (сервер тоже проверит).
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| "Не удалось декодировать PNG")?;
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("Файл не является PNG".into());
    }

    let skin_model = if model == "slim" {
        protocol::SkinModel::Slim
    } else {
        protocol::SkinModel::Classic
    };
    backend::upload_skin(&state.http(), &token, &uuid, b64, skin_model).await
}

/// Импортировать скин и плащ с лицензионного аккаунта Mojang.
///
/// `source` — ник или UUID лицензии. При `keep_synced` сервер хранит UUID
/// источника и периодически перечитывает скин — так он переживает смену ника.
#[tauri::command]
async fn import_skin_from_license(
    source: String,
    keep_synced: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let source = source.trim();
    if source.is_empty() {
        return Err("Укажите ник или UUID лицензии".into());
    }
    let (uuid, token) = current_session(&state)?;
    backend::import_skin(&state.http(), &token, &uuid, source, keep_synced).await
}

/// Приводит произвольную строку модели к "slim"/"classic".
fn normalize_model(model: &str) -> String {
    if model == "slim" {
        "slim".into()
    } else {
        "classic".into()
    }
}

// ---------- Аккаунт ----------

/// Расширенные сведения об аккаунте владельца (привязка TG, роль).
#[tauri::command]
async fn account_info(state: State<'_, AppState>) -> Result<protocol::AccountInfo, String> {
    let (_uuid, token) = current_session(&state)?;
    backend::account_info(&state.http(), &token).await
}

/// История крашей игрока: свежие записи и их AI-вердикты (если готовы).
/// Работает и после закрытия лаунчера — данные на сервере, а не локально.
#[tauri::command]
async fn crash_history(
    state: State<'_, AppState>,
) -> Result<Vec<backend::CrashHistoryEntry>, String> {
    let (_uuid, token) = current_session(&state)?;
    backend::fetch_crash_history(&state.http(), &token).await
}

/// Запросить код привязки Telegram (для включения 2FA).
#[tauri::command]
async fn telegram_link_start(
    state: State<'_, AppState>,
) -> Result<protocol::TelegramLinkResponse, String> {
    let (_uuid, token) = current_session(&state)?;
    backend::telegram_link_start(&state.http(), &token).await
}

/// Открыть ссылку во внешнем приложении (браузер, Telegram).
///
/// Окно Tauri не открывает внешние ссылки само (нет navigation на http/https,
/// а плагина opener в сборке нет). Поэтому передаём URL системному
/// обработчику. Разрешаем только безопасные схемы.
#[tauri::command]
async fn open_external(url: String) -> Result<(), String> {
    let allowed =
        url.starts_with("https://") || url.starts_with("http://") || url.starts_with("tg://");
    if !allowed {
        return Err("недопустимая схема ссылки".into());
    }

    open::that(&url).map_err(|e| format!("не удалось открыть ссылку: {e}"))
}

/// Открыть папку в файловом менеджере.
#[tauri::command]
async fn open_path(app: tauri::AppHandle, path: String) -> Result<(), String> {
    if path.contains("..") {
        return Err("путь содержит недопустимые элементы".into());
    }
    if path.starts_with("\\\\") || path.starts_with("//") {
        return Err("открытие сетевых путей запрещено".into());
    }

    let target = std::path::Path::new(&path);
    let target_canonical = match paths::canonical_clean(target) {
        Ok(c) => c,
        Err(_) => return Err("путь не существует или недоступен".into()),
    };

    let data_dir = paths::data_dir(&app);
    let data_dir_canonical = match paths::canonical_clean(&data_dir) {
        Ok(c) => c,
        Err(_) => return Err("ошибка получения папки данных".into()),
    };

    let game_dir = game_dir(&app);
    let game_dir_canonical = paths::canonical_clean(&game_dir).ok();

    let is_descendant = target_canonical.starts_with(&data_dir_canonical)
        || game_dir_canonical
            .map(|gd| target_canonical.starts_with(gd))
            .unwrap_or(false);

    if !is_descendant {
        return Err("доступ к указанному пути запрещен".into());
    }

    open::that(&target_canonical).map_err(|e| format!("не удалось открыть папку: {e}"))
}

/// Открыть папку установки Java, включая системные пути вне папки данных.
#[tauri::command]
async fn open_java_path(path: String) -> Result<(), String> {
    let target = std::path::Path::new(&path)
        .canonicalize()
        .map_err(|_| "путь Java не существует или недоступен".to_string())?;
    let target = crate::paths::strip_extended_prefix(target);
    if !target.is_file()
        || !target.file_name().is_some_and(|name| {
            name.eq_ignore_ascii_case("java") || name.eq_ignore_ascii_case("java.exe")
        })
    {
        return Err("разрешено открывать только исполняемый файл Java".into());
    }
    let home = target
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or_else(|| "не удалось определить папку Java".to_string())?;
    open::that(home).map_err(|e| format!("не удалось открыть папку Java: {e}"))
}

// ---------- Логи ----------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LogPaths {
    launcher_log_dir: String,
    launcher_log_latest: String,
    launcher_log_files: Vec<LogFile>,
    minecraft_logs_dir: String,
    minecraft_latest_log: String,
    minecraft_debug_log: String,
    crash_reports_dir: String,
    data_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    legacy_game_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_game_dir: Option<String>,
    crash_reports_exists: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LogFile {
    label: String,
    path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LogTail {
    path: String,
    lines: Vec<String>,
    truncated: bool,
    exists: bool,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum LogFolderKind {
    LauncherLogs,
    MinecraftLogs,
    CrashReports,
}

fn launcher_log_dir() -> std::path::PathBuf {
    paths::exe_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("logs")
}

fn resolve_launcher_log_latest(log_dir: &std::path::Path) -> std::path::PathBuf {
    let current = log_dir.join("launcher.log");
    if current.exists() {
        return current;
    }
    let mut latest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(log_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("launcher.log.") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    if let Ok(modified) = meta.modified() {
                        if latest.as_ref().map(|(t, _)| modified > *t).unwrap_or(true) {
                            latest = Some((modified, entry.path()));
                        }
                    }
                }
            }
        }
    }
    latest.map(|(_, path)| path).unwrap_or(current)
}

fn list_launcher_log_files(log_dir: &std::path::Path) -> Vec<LogFile> {
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(log_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (name == "launcher.log" || name.starts_with("launcher.log."))
                && entry.metadata().map(|meta| meta.is_file()).unwrap_or(false)
            {
                let modified = entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                files.push((modified, path));
            }
        }
    }
    files.sort_by(|(left_time, left_path), (right_time, right_path)| {
        let left_current = left_path
            .file_name()
            .is_some_and(|name| name == "launcher.log");
        let right_current = right_path
            .file_name()
            .is_some_and(|name| name == "launcher.log");
        right_current
            .cmp(&left_current)
            .then_with(|| right_time.cmp(left_time))
    });

    files
        .into_iter()
        .map(|(_, path)| {
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("launcher.log");
            LogFile {
                label: if name == "launcher.log" {
                    "Текущий запуск".into()
                } else {
                    name.into()
                },
                path: path.to_string_lossy().into_owned(),
            }
        })
        .collect()
}

fn allowed_log_roots(app: &AppHandle) -> Result<Vec<std::path::PathBuf>, String> {
    let mut roots = Vec::new();

    let data_dir = paths::data_dir(app);
    if let Ok(c) = paths::canonical_clean(&data_dir) {
        roots.push(c);
    }

    let log_dir = launcher_log_dir();
    let _ = std::fs::create_dir_all(&log_dir);
    if let Ok(c) = paths::canonical_clean(&log_dir) {
        roots.push(c);
    }

    if roots.is_empty() {
        return Err("ошибка получения разрешённых путей логов".into());
    }
    Ok(roots)
}

fn validate_log_path(
    app: &AppHandle,
    path: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err("путь содержит недопустимые элементы".into());
    }
    let canonical = paths::canonical_clean(path)
        .map_err(|_| "путь не существует или недоступен".to_string())?;
    for root in allowed_log_roots(app)? {
        if canonical.starts_with(&root) {
            return Ok(canonical);
        }
    }
    Err("доступ к указанному пути запрещён".into())
}

fn read_file_tail(path: &std::path::Path, max_bytes: usize) -> Result<String, String> {
    use std::io::{Read, Seek, SeekFrom};

    const MAX_BYTES: usize = 500 * 1024;
    let cap = max_bytes.min(MAX_BYTES);

    let mut file =
        std::fs::File::open(path).map_err(|e| format!("не удалось открыть файл: {e}"))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let start = len.saturating_sub(cap as u64);
    file.seek(SeekFrom::Start(start))
        .map_err(|e| format!("не удалось прочитать файл: {e}"))?;
    let mut buf = Vec::new();
    file.take(cap as u64).read_to_end(&mut buf)
        .map_err(|e| format!("не удалось прочитать файл: {e}"))?;
    if start > 0 {
        // Обрезали начало посередине строки — пропускаем первую неполную строку.
        if let Some(idx) = buf.iter().position(|b| *b == b'\n') {
            buf.drain(..=idx);
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Пути к логам лаунчера и Minecraft.
#[tauri::command]
async fn get_log_paths(app: AppHandle) -> Result<LogPaths, String> {
    let data_dir = paths::data_dir(&app);
    let log_dir = launcher_log_dir();
    let _ = std::fs::create_dir_all(&log_dir);

    let game_dir = game_dir(&app);
    let minecraft_logs_dir = game_dir.join("logs");
    let crash_reports_dir = game_dir.join("crash-reports");
    let legacy_game_dir = data_dir.join("minecraft").join("game");
    let launcher_log_files = list_launcher_log_files(&log_dir);

    Ok(LogPaths {
        launcher_log_dir: log_dir.to_string_lossy().into_owned(),
        launcher_log_latest: resolve_launcher_log_latest(&log_dir)
            .to_string_lossy()
            .into_owned(),
        launcher_log_files,
        minecraft_logs_dir: minecraft_logs_dir.to_string_lossy().into_owned(),
        minecraft_latest_log: minecraft_logs_dir
            .join("latest.log")
            .to_string_lossy()
            .into_owned(),
        minecraft_debug_log: minecraft_logs_dir
            .join("debug.log")
            .to_string_lossy()
            .into_owned(),
        crash_reports_dir: crash_reports_dir.to_string_lossy().into_owned(),
        data_dir: data_dir.to_string_lossy().into_owned(),
        legacy_game_dir: legacy_game_dir.is_dir().then(|| legacy_game_dir.to_string_lossy().into_owned()),
        active_game_dir: game_dir.is_dir().then(|| game_dir.to_string_lossy().into_owned()),
        crash_reports_exists: crash_reports_dir.is_dir(),
    })
}

/// Прочитать последние N строк лог-файла (безопасно: только разрешённые каталоги).
#[tauri::command]
async fn read_log_tail(
    app: AppHandle,
    path: String,
    lines: Option<u32>,
) -> Result<LogTail, String> {
    const MAX_LINES: usize = 2000;
    let max_lines = lines.unwrap_or(200).clamp(1, MAX_LINES as u32) as usize;

    if path.contains("..") {
        return Err("путь содержит недопустимые элементы".into());
    }

    let target = std::path::Path::new(&path);
    if !target.exists() {
        return Ok(LogTail {
            path,
            lines: vec![],
            truncated: false,
            exists: false,
        });
    }

    let canonical = validate_log_path(&app, target)?;
    let path_str = canonical.to_string_lossy().into_owned();
    let content = read_file_tail(&canonical, 500 * 1024)?;
    let all_lines: Vec<String> = content.lines().map(str::to_string).collect();
    let truncated = all_lines.len() > max_lines
        || canonical
            .metadata()
            .map(|m| m.len() as usize > 500 * 1024)
            .unwrap_or(false);
    let skip = all_lines.len().saturating_sub(max_lines);
    let lines_out = all_lines[skip..].to_vec();

    Ok(LogTail {
        path: path_str,
        lines: lines_out,
        truncated,
        exists: true,
    })
}

/// Открыть папку логов в файловом менеджере.
#[tauri::command]
async fn open_log_folder(app: AppHandle, kind: LogFolderKind) -> Result<(), String> {
    let path = match kind {
        LogFolderKind::LauncherLogs => launcher_log_dir(),
        LogFolderKind::MinecraftLogs => game_dir(&app).join("logs"),
        LogFolderKind::CrashReports => game_dir(&app).join("crash-reports"),
    };
    if matches!(kind, LogFolderKind::LauncherLogs) || game_dir(&app).is_dir() {
        let _ = std::fs::create_dir_all(&path);
    }
    let canonical = paths::canonical_clean(&path)
        .map_err(|_| "путь не существует или недоступен".to_string())?;
    open::that(&canonical).map_err(|e| format!("не удалось открыть папку: {e}"))
}

/// Отвязать Telegram (отключить 2FA). Требует текущий пароль.
#[tauri::command]
async fn telegram_unlink(password: String, state: State<'_, AppState>) -> Result<(), String> {
    let (_uuid, token) = current_session(&state)?;
    backend::telegram_unlink(&state.http(), &token, &password).await
}

/// Смена ника. Обновляет runtime- и сохранённую сессию.
#[tauri::command]
async fn change_username(
    new_username: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<PlayerProfile, String> {
    let trimmed = new_username.trim();
    if trimmed.len() < 3 {
        return Err("Имя игрока: минимум 3 символа".into());
    }
    let (_uuid, token) = current_session(&state)?;
    let profile = backend::change_username(&state.http(), &token, trimmed).await?;
    // Обновляем сохранённую и runtime-сессию новым ником.
    write_saved_session(
        &app,
        &SavedSession {
            profile: profile.clone(),
            token: token.clone(),
        },
    )?;
    set_runtime_session(&state, profile.clone(), token);
    Ok(profile)
}

/// Отметить новости прочитанными. Обновляет профиль и сессию.
#[tauri::command]
async fn mark_news_seen(
    seen_at: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<PlayerProfile, String> {
    let (_uuid, token) = current_session(&state)?;
    let profile = backend::mark_news_seen(&state.http(), &token, &seen_at).await?;
    write_saved_session(
        &app,
        &SavedSession {
            profile: profile.clone(),
            token: token.clone(),
        },
    )?;
    set_runtime_session(&state, profile.clone(), token);
    Ok(profile)
}

/// Смена пароля (требует текущий).
#[tauri::command]
async fn change_password(
    current_password: String,
    new_password: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if new_password.len() < 6 {
        return Err("Пароль: минимум 6 символов".into());
    }
    let (_uuid, token) = current_session(&state)?;
    backend::change_password(&state.http(), &token, &current_password, &new_password).await
}

/// Само-удаление аккаунта (требует пароль). После успеха локально выходит.
#[tauri::command]
async fn delete_account(
    password: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    let (_uuid, token) = current_session(&state)?;
    backend::delete_account(&state.http(), &token, &password).await?;
    clear_runtime_session(&state);
    remove_saved_session(&app);
    Ok(())
}

// ---------- Запуск игры ----------

/// Запустить игру: подготовить vanilla Minecraft и стартовать JVM.
///
/// Асинхронный лок `launch_lock` гарантирует, что два одновременных вызова
/// не пройдут проверку guard параллельно — lock удерживается на всём
/// протяжении: проверка → запуск → запись PID.
#[tauri::command]
async fn play_game(state: State<'_, AppState>, app: AppHandle, launch_id: String) -> Result<(), String> {
    // Занимаем лок на весь цикл: guard → check → launch → record.
    // Если другой поток уже запускает — ждём его завершения, затем проверяем
    // заново (прошлая игра могла завершиться пока мы ждали).
    let _guard = state.launch_lock.lock().await;
    crate::cancel::begin(&launch_id);
    crate::cancel::check()?;

    let data_dir = paths::data_dir(&app);

    // Не даём запустить вторую копию, пока предыдущая жива.
    // try_wait() попутно собирает завершённый процесс (zombie reaping).
    {
        let guard = state.game.lock().unwrap();
        if guard.is_some() {
            return Err("Игра ещё запущена или завершается".into());
        }
    }

    // Кросс-процессная проверка: лаунчер могли закрыть, пока игра работала, и
    // открыть заново — тогда внутрипроцессный guard выше пуст, но игра ещё жива.
    if crate::game_guard::is_running(&data_dir) {
        return Err("Игра уже запущена".into());
    }

    let profile = state
        .profile
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "Сначала войдите в аккаунт".to_string())?;
    let profile_id = profile.id.clone();
    let token = state
        .token
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "Сессия не найдена, войдите снова".to_string())?;
    let settings = get_settings_cached(&state, &app);
    let is_admin = if settings.skip_build_check {
        let is_admin = launch_account_is_admin(&state.http(), &token)
            .await
            .map_err(|e| format!("Не удалось проверить права администратора: {e}"))?;
        if !is_admin {
            return Err("Режим запуска без модов доступен только администраторам".into());
        }
        is_admin
    } else if settings.memory_mb < MEMORY_MIN_MB {
        launch_account_is_admin(&state.http(), &token).await.unwrap_or(false)
    } else {
        false
    };
    let memory_mb = normalize_memory_mb(settings.memory_mb, is_admin);

    // Единая политика сторонних файлов: общий allowlist/block rules и
    // per-player запрет приходят одним ответом auth-server по токену
    // (фоллбэк — последний известный кеш на аккаунт). В админском режиме (проверка
    // сборки пропущена) политика не применяется, как и раньше.
    let external_policy = if settings.skip_build_check {
        backend::ExternalPolicy::default()
    } else {
        backend::fetch_external_policy(&state.http(), &token, &data_dir, &profile_id).await
    };

    let sync_xaero = settings.sync_xaero_maps;
    let (mut child, external, launched_game_dir, launched_manifest) = minecraft::launch(
        app.clone(),
        &state.http(),
        minecraft::LaunchOptions {
            data_dir: data_dir.clone(),
            settings_memory_mb: memory_mb,
            download_concurrency: settings.download_concurrency as usize,
            java_provider: settings.java_provider,
            java_custom_path: settings.java_custom_path.clone(),
            proxy_type: settings.proxy_type,
            skip_build_check: settings.skip_build_check,
            sync_xaero_maps: sync_xaero,
            profile,
            access_token: token.clone(),
            external_policy,
        },
    )
    .await?;

    if !external.mods.is_empty() || !external.packs.is_empty() {
        let report_http = state.http().clone();
        let report_token = token.clone();
        tokio::spawn(async move {
            if let Err(error) = backend::report_external_mods(
                &report_http,
                &report_token,
                &external.mods,
                &external.packs,
            )
            .await
            {
                tracing::warn!("[security] не удалось отправить отчёт о сторонних файлах: {error}");
            }
        });
    }

    let launched_at = time::OffsetDateTime::now_utc();
    let launched_at_str = launched_at
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();

    let child_id = child.id();
    {
        // stop_game берёт тот же лок: отмена в промежутке между spawn и
        // регистрацией процесса не потеряется.
        let mut game = state.game.lock().unwrap();
        if crate::cancel::check().is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Запуск отменён".into());
        }
        crate::game_guard::record(&data_dir, child_id);
        crate::game_guard::write_session(&data_dir, child_id, &launched_at_str);
        *state.game_launch_id.lock().unwrap() = Some(launch_id);
        *game = Some(child);
    }

    // Момент запуска в настенных часах: по нему отличаем артефакты ЭТОЙ
    // сессии (crash-report, hs_err_pid) от оставшихся с прошлых запусков.
    let launched_wall = std::time::SystemTime::now();

    // Фоновая задача: ждём завершения игры и отправляем статистику на сервер.
    let http = state.http().clone();
    let data_dir2 = data_dir.clone();
    let app_handle = app.clone();
    tokio::spawn(async move {
        const EARLY_WINDOW_SECS: i64 = 15;
        let mut exit_status = None;
        let state2 = app_handle.state::<AppState>();
        let exit_lock = loop {
            let elapsed = (time::OffsetDateTime::now_utc() - launched_at).whole_seconds();
            let sleep = if elapsed < EARLY_WINDOW_SECS {
                std::time::Duration::from_millis(500)
            } else {
                std::time::Duration::from_secs(2)
            };
            tokio::time::sleep(sleep).await;

            // Удерживаем тот же лок после выхода игры, пока читаем её файлы.
            // Иначе новый запуск или перенос данных может пересечься с выгрузкой.
            let lock = state2.launch_lock.lock().await;
            let mut guard = state2.game.lock().unwrap();
            if let Some(child) = guard.as_mut() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        exit_status = Some(status);
                        *guard = None;
                        crate::game_guard::clear(&data_dir2);
                        break lock;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        tracing::warn!("[game] try_wait: {e}");
                        *guard = None;
                        crate::game_guard::clear(&data_dir2);
                        break lock;
                    }
                }
            } else {
                break lock;
            }
        };

        let duration = (time::OffsetDateTime::now_utc() - launched_at)
            .whole_seconds()
            .max(0);
        crate::game_guard::clear_session(&data_dir2);

        let exit_code = exit_status.and_then(|s| s.code());
        tracing::warn!(
            "[game] процесс Minecraft завершился: код={:?}, длительность={}с",
            exit_code,
            duration
        );

        let quick_exit = duration < EARLY_WINDOW_SECS;
        let failed_exit = exit_status.map(|s| !s.success()).unwrap_or(true);
        let exit_code = exit_status.and_then(|s| s.code());
        let game_dir = launched_game_dir;
        let latest_log_path = game_dir.join("logs").join("latest.log");
        let log_content = std::fs::read_to_string(&latest_log_path).unwrap_or_default();
        let mod_report_content = read_recent_mod_crash_marker(&game_dir, child_id);
        let mod_status = mod_report_content
            .as_deref()
            .and_then(mod_crash_marker_status);
        // Отчёт о краше и JVM-лог берём ТОЛЬКО если они новее запуска этой
        // сессии: иначе отчёт, оставшийся с прошлого падения, приписывался бы
        // текущему завершению. Небольшой люфт (-5с) — на расхождение часов и
        // то, что Minecraft пишет crash-report чуть позже старта процесса.
        let session_start = launched_wall
            .checked_sub(std::time::Duration::from_secs(5))
            .unwrap_or(launched_wall);
        let recent_crash_content = latest_session_crash_report(&game_dir, session_start)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|content| trim_report_text(content, 900_000));
        let looks_like_start_failure = failed_exit || minecraft_log_has_fatal_error(&log_content);
        // Ненулевой код сам по себе ещё не краш: Alt+F4 и закрытие окна дают
        // платформенный ненулевой код. Авторитетный сигнал нормального
        // выхода — маркер мода (status=normal) либо «Stopping!» в логе. Но
        // если код — фатальный сигнал/нативное падение, это краш даже когда
        // лог успел напечатать «Stopping!» (падение во время шатдауна).
        let marker_says_normal = mod_status.as_deref() == Some("normal");
        let log_says_normal = minecraft_log_shows_normal_shutdown(&log_content);
        let fatal_signal = exit_code.map(is_fatal_exit_code).unwrap_or(false);
        // Маркер краш-обработчика в логе — Java-краш без crash-report
        // (краш-обработчик упал до записи файла). Краш даже при успешном
        // коде выхода и «Stopping server» в эпилоге.
        let log_has_crash = minecraft_log_has_crash_marker(&log_content);
        let is_normal_shutdown =
            (marker_says_normal || log_says_normal) && !fatal_signal && !log_has_crash;
        let is_crash = !is_normal_shutdown
            && (fatal_signal
                || failed_exit
                || log_has_crash
                || recent_crash_content.is_some()
                || mod_status.as_deref() == Some("crash"));

        let intentionally_stopped = state_for_stopped_game(&app_handle, child_id);
        if sync_xaero && exit_status.is_some() && get_settings_cached(&state2, &app_handle).sync_xaero_maps {
            if let Err(e) = crate::xaero_sync::after_game(&http, &token, &profile_id, &game_dir).await {
                tracing::warn!("[xaero] выгрузка не завершена: {e}");
            }
        }
        drop(exit_lock);
        if !intentionally_stopped && ((quick_exit && looks_like_start_failure) || is_crash) {
            if quick_exit && looks_like_start_failure {
                let label = launch_failure_label(&log_content, exit_code);
                crate::progress::Progress::error(&app_handle, label);
            }

            if is_crash {
                let log_content = if log_content.is_empty() {
                    "Не удалось прочитать latest.log".to_string()
                } else {
                    trim_report_text(log_content, 900_000)
                };

                let debug_content =
                    read_optional_report_text(&game_dir.join("logs").join("debug.log"));
                let launcher_content =
                    read_optional_report_text(&resolve_launcher_log_latest(&launcher_log_dir()));

                // Контекст для AI-разбора: стек клиента, список модов и
                // JVM-лог нативного краша. Сбор дешёвый и не падает сам:
                // любая ошибка здесь не должна мешать отправить репорт.
                let environment =
                    collect_crash_environment(&app_handle, launched_manifest.as_ref(), memory_mb);
                let mods = collect_mod_names(&game_dir);
                let jvm_log = collect_jvm_log(&game_dir, session_start);
                let gc_log = collect_gc_log(&game_dir, session_start);
                // Контекст сборки/выборов для AI: версия лаунчера, SHA-1
                // манифеста и выборы игрока. Ошибки не мешают отправке репорта.
                let launcher_version = Some(env!("CARGO_PKG_VERSION").to_string());
                let manifest_sha = crate::modpack::cached_manifest_sha(&data_dir2);
                let player_choices = launched_manifest
                    .as_ref()
                    .and_then(|m| crate::modpack::player_choices_for(m, &data_dir2));
                let crash_req = backend::ReportCrashRequest {
                    exit_code,
                    log: log_content,
                    crash_report: recent_crash_content,
                    debug_log: debug_content,
                    launcher_log: launcher_content,
                    mod_report: mod_report_content,
                    environment: Some(environment),
                    mods,
                    jvm_log,
                    gc_log,
                    launcher_version,
                    manifest_sha,
                    player_choices,
                };
                let slot = DrainSlot::acquire();
                let crash_req = shrink_crash_request(crash_req);
                let id = uuid::Uuid::new_v4();
                let path = pending_crashes_path(&data_dir2);
                if let Err(e) = save_pending_crash(&data_dir2, &profile_id, id, crash_req.clone()) {
                    tracing::warn!("[crash] не удалось сохранить отчёт до отправки: {e}");
                }
                if let Some(_slot) = slot {
                    match backend::report_crash(&http, &token, &crash_req, id).await {
                        Ok(resp) => {
                            finish_pending_crash(&path, id, false);
                            if let Some(resp) = resp.filter(|r| r.ai_enabled) {
                                spawn_crash_ai_poll(&app_handle, &http, &token, resp.report_id);
                            }
                        }
                        Err(backend::ReportCrashError::Retryable(e)) => {
                            tracing::warn!("[crash] отчёт не отправлен, повторим позже: {e}");
                        }
                        Err(backend::ReportCrashError::Permanent(e)) => {
                            finish_pending_crash(&path, id, false);
                            tracing::error!("[crash] отчёт отвергнут: {e}");
                        }
                    }
                }
            }
        }

        if duration > 0 {
            if let Err(e) = backend::record_session(&http, &token, duration, &launched_at_str).await
            {
                tracing::warn!("[stats] не удалось записать сессию: {e}, сохраняем в очередь");
                // Сохраняем в очередь для повтора при следующем запуске.
                save_pending_session(&data_dir2, &profile_id, duration, &launched_at_str);
            }
        }

        // Клиентская телеметрия: мод мог успеть записать свой файл (и даже
        // при краше в конце сессии CLIENT_STOPPING обычно отрабатывает).
        // Ошибки чтения/сборки молча пропускаем — телеметрия не должна
        // шуметь в логах обычного игрока.
        if let Some(report) = crate::client_telemetry::build_report(
            &game_dir,
            launched_wall,
            &app_handle,
            launched_manifest.as_ref(),
            &data_dir2,
            memory_mb,
        ) {
            match backend::send_client_telemetry(&http, &token, &report).await {
                Ok(()) => {}
                Err(e) => {
                    tracing::warn!("[telemetry] не удалось отправить отчёт: {e}, в очередь");
                    let _ = crate::client_telemetry::save_pending(
                        &data_dir2,
                        &profile_id,
                        report,
                    );
                }
            }
        }
        // Доедаем отчёты прошлых сессий, дождавшиеся входа.
        crate::client_telemetry::drain_pending(&http, &app_handle, &data_dir2).await;
    });

    Ok(())
}

/// Окружение клиента для AI-разбора краша: стек (ОС/арх, версии лаунчера,
/// Minecraft и загрузчика, Java, память). Используем снимок манифеста запуска
/// и список установленных Java, без сети и скачивания runtime.
fn collect_crash_environment(
    app: &tauri::AppHandle,
    manifest: Option<&protocol::Manifest>,
    memory_mb: u32,
) -> serde_json::Value {
    let data_dir = paths::data_dir(app);

    // Java: первая установленная (управляемый runtime → системная), без
    // скачивания. Версия уже спрошена java -version при установке.
    let java = crate::java::list_installations(&data_dir)
        .into_iter()
        .next()
        .map(|j| j.version);

    let os = format!(
        "{} {} ({})",
        std::env::consts::OS,
        sysinfo::System::name().unwrap_or_default(),
        std::env::consts::ARCH
    );

    let mut env = serde_json::Map::new();
    env.insert("os".into(), serde_json::json!(os.trim().to_string()));
    env.insert(
        "launcherVersion".into(),
        serde_json::json!(env!("CARGO_PKG_VERSION")),
    );
    if let Some(m) = manifest {
        env.insert("minecraft".into(), serde_json::json!(m.loader.minecraft));
        env.insert(
            "loader".into(),
            serde_json::json!(format!("{:?} {}", m.loader.kind, m.loader.version)),
        );
    }
    if let Some(java) = java {
        env.insert("java".into(), serde_json::json!(java));
    }
    env.insert(
        "memoryAllocatedMb".into(),
        serde_json::json!(memory_mb),
    );
    env.insert("memoryTotalMb".into(), serde_json::json!(total_ram_mb()));
    serde_json::Value::Object(env)
}

/// Имена jar'ов из каталога mods/ на момент краша: имя мода часто и есть
/// причина. Только имена (без путей и sha), сортировка для стабильности.
fn collect_mod_names(game_dir: &std::path::Path) -> Option<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(game_dir.join("mods"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".jar").then_some(name)
        })
        .collect();
    if names.is_empty() {
        return None;
    }
    names.sort();
    Some(names)
}

/// Только текущий файл: архивы ротации могут относиться к другим запускам.
fn collect_gc_log(game_dir: &std::path::Path, session_start: std::time::SystemTime) -> Option<String> {
    let path = game_dir.join(crate::minecraft::GC_LOG_FILE);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.modified().ok()? < session_start {
        return None;
    }
    read_file_tail(&path, 200_000).ok().filter(|text| !text.trim().is_empty())
}

/// Свежий JVM-лог нативного краша (hs_err_pid*.log в каталоге игры или
/// рядом): без него нативные падения рендерера не диагностируются. Берём
/// самый новый, созданный ПОСЛЕ запуска сессии — иначе hs_err от прошлого
/// краша приписывался бы текущему.
fn collect_jvm_log(
    game_dir: &std::path::Path,
    session_start: std::time::SystemTime,
) -> Option<String> {
    let newest = [game_dir.to_path_buf(), game_dir.join("logs")]
        .into_iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("hs_err_pid")
        })
        .filter(|entry| {
            entry
                .metadata()
                .and_then(|m| m.modified())
                .map(|t| t >= session_start)
                .unwrap_or(false)
        })
        .max_by_key(|entry| entry.metadata().and_then(|m| m.modified()).ok())?;
    std::fs::read_to_string(newest.path())
        .ok()
        .map(|content| trim_report_text(content, 200_000))
        .filter(|content| !content.trim().is_empty())
}

/// Payload события `crash-ai://verdict` для UI.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CrashAiVerdictPayload {
    report_id: i64,
    status: String,
    summary: Option<String>,
    cause: Option<String>,
    suggestion: Option<String>,
    severity: Option<String>,
}

/// Опрашивает сервер, пока AI-разбор краша не завершится, и шлёт событие в UI.
///
/// Запускается отдельной задачей после отчёта о краше: не блокирует запись
/// сессии и переживает закрытие игрового окна. Ограничение по времени и
/// числу попыток — чтобы не опрашивать вечно, если сервер завис или анализ
/// отключили на середине.
fn spawn_crash_ai_poll(
    app_handle: &tauri::AppHandle,
    http: &reqwest::Client,
    token: &str,
    report_id: i64,
) {
    let app = app_handle.clone();
    let http = http.clone();
    let token = token.to_string();
    tokio::spawn(async move {
        const MAX_ATTEMPTS: u32 = 40;
        const INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);
        for _ in 0..MAX_ATTEMPTS {
            tokio::time::sleep(INTERVAL).await;
            let analysis = match backend::fetch_crash_analysis(&http, &token, report_id).await {
                Ok(analysis) => analysis,
                // Транзитный сбой сети — пробуем ещё, вердикт может прийти позже.
                Err(e) => {
                    tracing::debug!("[crash-ai] опрос #{report_id}: {e}");
                    continue;
                }
            };
            let status = analysis.status.clone().unwrap_or_default();
            if status != "done" && status != "failed" {
                continue;
            }
            let fields = analysis.analysis.unwrap_or(serde_json::Value::Null);
            let str_field = |key: &str| {
                fields
                    .get(key)
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            };
            let payload = CrashAiVerdictPayload {
                report_id,
                status,
                summary: str_field("summary").or_else(|| str_field("error")),
                cause: str_field("cause"),
                suggestion: str_field("suggestion"),
                severity: str_field("severity"),
            };
            use tauri::Emitter;
            if let Err(e) = app.emit("crash-ai://verdict", payload) {
                tracing::warn!("[crash-ai] emit вердикта #{report_id}: {e}");
            }
            break;
        }
    });
}

fn launch_failure_label(log_content: &str, exit_code: Option<i32>) -> String {
    let code_part = exit_code.map(|c| format!(" (код {c})")).unwrap_or_default();
    let base = format!("Minecraft завершился при запуске{code_part}");
    let snippet = minecraft_log_snippet(log_content, 8);
    match snippet {
        Some(s) => format!("{base}\n{s}"),
        None => format!(
            "{base}\nНовый latest.log не создан: процесс завершился до инициализации Minecraft."
        ),
    }
}

pub(crate) fn archive_previous_latest_log(game_dir: &std::path::Path) {
    let logs_dir = game_dir.join("logs");
    let latest = logs_dir.join("latest.log");
    if !latest.is_file() {
        return;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    let archived = logs_dir.join(format!("latest.previous-{stamp}.log"));
    if let Err(error) = std::fs::rename(&latest, &archived) {
        tracing::warn!(
            "[game] не удалось архивировать старый latest.log {}: {error}",
            latest.display()
        );
    } else {
        tracing::debug!(
            "[game] старый latest.log сохранён как {}",
            archived.display()
        );
    }
}

fn minecraft_log_snippet(log_content: &str, max_lines: usize) -> Option<String> {
    let mut lines: Vec<&str> = log_content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    if lines.len() > max_lines {
        lines = lines[lines.len() - max_lines..].to_vec();
    }
    Some(lines.join("\n"))
}

fn minecraft_log_shows_normal_shutdown(log_content: &str) -> bool {
    // «Stopping server» печатается не только при выходе игрока: после
    // Java-краша клиент сам останавливает интегрированный сервер. Поэтому
    // сначала ищем маркер краш-обработчика — он означает, что «Stopping»
    // ниже — это уже эпилог падения, а не нормальный выход.
    if minecraft_log_has_crash_marker(log_content) {
        return false;
    }
    log_content.lines().rev().take(80).any(|line| {
        let line = line.to_ascii_lowercase();
        line.contains("stopping!")
            || line.contains("stopping server")
            || line.contains("shutting down")
            || line.contains("goodbye")
    })
}

/// Маркер краш-обработчика Minecraft в latest.log. Печатается ТОЛЬКО при
/// необработанном исключении (например «Unreported exception thrown!» или
/// «Reported exception thrown!»), за ним следует печать стека и остановка
/// сервера. Это точный признак краша, в отличие от обычных ERROR-строк:
/// Realms-шум (RealmsServiceException от authlib-подмены) есть почти в
/// каждом логе и крашем не является.
fn minecraft_log_has_crash_marker(log_content: &str) -> bool {
    log_content.lines().rev().take(300).any(|line| {
        line.to_ascii_lowercase().contains("exception thrown!")
    })
}

fn minecraft_log_has_fatal_error(log_content: &str) -> bool {
    log_content.lines().rev().take(120).any(|line| {
        let line = line.to_ascii_lowercase();
        line.contains("fatal")
            || line.contains("exception")
            || line.contains("crash")
            || line.contains("failed to start")
            || line.contains("mod loading error")
    })
}

/// Crash-отчёт, созданный ПОСЛЕ запуска текущей сессии (session_start уже
/// включает небольшой люфт на расхождение часов). Предыдущая эвристика «mtime
/// не старше 60 секунд» промахивалась дважды: длинная сессия, упавшая через
/// час, теряла отчёт (краш не детектился по файлу), а свежий отчёт ПРОШЛОГО
/// краша мог приписаться текущему нормальному выходу.
fn latest_session_crash_report(
    game_dir: &std::path::Path,
    session_start: std::time::SystemTime,
) -> Option<std::path::PathBuf> {
    let crash_reports_dir = game_dir.join("crash-reports");
    std::fs::read_dir(crash_reports_dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.metadata().map(|m| m.is_file()).unwrap_or(false))
        .filter(|entry| {
            entry
                .metadata()
                .and_then(|m| m.modified())
                .map(|modified| modified >= session_start)
                .unwrap_or(false)
        })
        .max_by_key(|entry| entry.metadata().and_then(|m| m.modified()).ok())
        .map(|entry| entry.path())
}

/// Фатальные коды выхода — нативное падение процесса. Такой код делает
/// завершение крашем ДАЖЕ если лог успел напечатать «Stopping!» (падение во
/// время шатдауна — тоже краш, его нельзя списывать на нормальный выход).
///
/// Только хорошо известные коды, чтобы не ловить ложные срабатывания:
/// Windows STATUS_* (в Rust приходят как i32): 0xC0000005 ACCESS_VIOLATION,
/// 0xC0000409 STACK_BUFFER_OVERRUN, 0xC0000374 HEAP_CORRUPTION,
/// 0x40000015 STATUS_FATAL_APP_EXIT (java.lang.Error), 0xE0434352 (.NET).
/// Unix-смерть от сигнала code() не отдаёт (None), поэтому отрицательные
/// сигнальные коды здесь не нужны — их покрывает failed_exit.
fn is_fatal_exit_code(code: i32) -> bool {
    // Windows STATUS_* приходят из code() как i32 (исходный u32 приведён).
    // Значения вычисляются компилятором из шестнадцатеричных литералов, чтобы
    // не ошибиться в приведении знакового диапазона вручную.
    const ACCESS_VIOLATION: i32 = 0xC0000005_u32 as i32;
    const STACK_BUFFER_OVERRUN: i32 = 0xC0000409_u32 as i32;
    const HEAP_CORRUPTION: i32 = 0xC0000374_u32 as i32;
    const FATAL_APP_EXIT: i32 = 0x40000015_u32 as i32; // java.lang.Error
    const CLR_EXCEPTION: i32 = 0xE0434352_u32 as i32; // .NET
    matches!(
        code,
        ACCESS_VIOLATION | STACK_BUFFER_OVERRUN | HEAP_CORRUPTION | FATAL_APP_EXIT | CLR_EXCEPTION
    )
}

fn read_optional_report_text(path: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .filter(|content| !content.trim().is_empty())
        .map(|content| trim_report_text(content, 900_000))
}

fn read_recent_mod_crash_marker(game_dir: &std::path::Path, child_id: u32) -> Option<String> {
    let path = game_dir.join("stardust-crash-marker.json");
    let metadata = std::fs::metadata(&path).ok()?;
    let modified = metadata.modified().ok()?;
    let age = std::time::SystemTime::now().duration_since(modified).ok()?;
    if age.as_secs() > 60 {
        return None;
    }
    let content = std::fs::read_to_string(path).ok()?;
    if !mod_crash_marker_matches_pid(&content, child_id) {
        return None;
    }
    Some(trim_report_text(content, 900_000))
}

fn mod_crash_marker_matches_pid(content: &str, child_id: u32) -> bool {
    serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .and_then(|value| value.get("pid").and_then(|pid| pid.as_u64()))
        .map(|pid| pid == child_id as u64)
        .unwrap_or(false)
}

fn mod_crash_marker_status(content: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .and_then(|value| {
            value
                .get("status")
                .and_then(|status| status.as_str())
                .map(str::to_ascii_lowercase)
        })
}

fn trim_report_text(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let marker = "[Stardust] Лог урезан: показан конец файла.\n";
    let keep = max_bytes.saturating_sub(marker.len());
    // Ищем границу, начиная С КОНЦА хвоста: нужен минимальный idx, такой что
    // len - idx <= keep. Итерация вперёд даёт первую подходящую границу;
    // обратная (`.rev()`) цеплялась за границу у самого конца (1 байт).
    let start = text
        .char_indices()
        .find(|(idx, _)| text.len() - *idx <= keep)
        .map(|(idx, _)| idx)
        .unwrap_or(0);
    text.replace_range(..start, marker);
    text
}

// ---------- Статистика ----------

/// Получить статистику игрока с сервера (playtime, lastJoinedAt).
#[tauri::command]
async fn get_stats(state: State<'_, AppState>) -> Result<protocol::PlayerStats, String> {
    let (_uuid, token) = current_session(&state)?;
    backend::get_stats(&state.http(), &token).await
}

/// Публичный статус техработ на главном экране.
#[tauri::command]
async fn get_maintenance_status(
    state: State<'_, AppState>,
) -> Result<protocol::MaintenanceStatus, String> {
    backend::get_maintenance_status(&state.http()).await
}

/// Краткая новость для кнопки на главном экране.
#[tauri::command]
async fn get_news_highlight(state: State<'_, AppState>) -> Result<protocol::NewsHighlight, String> {
    backend::get_news_highlight(&state.http()).await
}

/// Лента новостей. Вызывается лениво, только после открытия панели.
#[tauri::command]
async fn get_news(state: State<'_, AppState>) -> Result<Vec<protocol::NewsPost>, String> {
    backend::get_news(&state.http()).await
}

// ---------- Сборка (модпак) ----------

/// Игровой каталог сборки внутри папки данных лаунчера.
fn game_dir(app: &AppHandle) -> std::path::PathBuf {
    paths::cached_game_dir(&paths::data_dir(app))
}

/// Список опциональных модов активной сборки с состоянием вкл/выкл.
#[tauri::command]
async fn list_optional_mods(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<Vec<crate::modpack::OptionalMod>, String> {
    let _guard = state.launch_lock.lock().await;
    crate::modpack::list_optional_mods(
        &state.http(),
        &paths::data_dir(&app),
    )
    .await
}

#[tauri::command]
async fn build_summary(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<crate::modpack::BuildSummary, String> {
    let _guard = state.launch_lock.lock().await;
    crate::modpack::build_summary(&state.http(), &paths::data_dir(&app)).await
}

/// Включить/выключить опциональный мод. Сохраняет выбор и, если файл уже
/// скачан, мгновенно переименовывает его (± `.dis`). Моды вне выбранного
/// профиля переключать нельзя — сначала нужно выбрать их профиль.
#[tauri::command]
async fn set_mod_enabled(
    mod_id: String,
    enabled: bool,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    let _guard = state.launch_lock.lock().await;
    if state.game.lock().unwrap().is_some() || crate::game_guard::is_running(&paths::data_dir(&app)) {
        return Err("Закройте Minecraft перед изменением модов".into());
    }
    crate::modpack::set_mod_enabled(
        &state.http(),
        &paths::data_dir(&app),
        mod_id,
        enabled,
    )
    .await
}

/// Профили модов активной сборки (пресеты «Производительность»/«Качество»):
/// какой выбран и сколько модов входит в каждый.
#[tauri::command]
async fn list_mod_profiles(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<Vec<crate::modpack::ModProfileInfo>, String> {
    let _guard = state.launch_lock.lock().await;
    crate::modpack::mod_profile_summary(
        &state.http(),
        &paths::data_dir(&app),
    )
    .await
}

/// Выбрать профиль модов (профили взаимоисключающие): сохраняет выбор и
/// применяет состояния модов к файлам (переименование ± `.dis`, без перекачки).
#[tauri::command]
async fn select_mod_profile(
    profile_key: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<usize, String> {
    let _guard = state.launch_lock.lock().await;
    if state.game.lock().unwrap().is_some() || crate::game_guard::is_running(&paths::data_dir(&app)) {
        return Err("Закройте Minecraft перед изменением профиля модов".into());
    }
    crate::modpack::select_mod_profile(
        &state.http(),
        &paths::data_dir(&app),
        &profile_key,
    )
    .await
}

fn state_for_stopped_game(app: &AppHandle, pid: u32) -> bool {
    let state = app.state::<AppState>();
    let mut stopped = state.stopped_game.lock().unwrap();
    if *stopped == Some(pid) { *stopped = None; true } else { false }
}

/// Остановить указанный запуск или принадлежащий ему процесс.
#[tauri::command]
fn stop_game(state: State<'_, AppState>, launch_id: String) -> Result<(), String> {
    let mut game = state.game.lock().unwrap();
    crate::cancel::request(&launch_id);
    if let Some(child) = game.as_mut() {
        if state.game_launch_id.lock().unwrap().as_deref() != Some(launch_id.as_str()) {
            return Err("Этот запуск больше не активен".into());
        }
        let pid = child.id();
        if child.try_wait().map_err(|e| e.to_string())?.is_none() {
            child.kill().map_err(|e| format!("Не удалось остановить игру: {e}"))?;
            *state.stopped_game.lock().unwrap() = Some(pid);
        }
    }
    Ok(())
}

/// Жив ли сейчас процесс игры. Фронт опрашивает это, чтобы держать
/// кнопку «Играть» неактивной, пока Minecraft запущен.
///
/// Каждый опрос продлевает heartbeat в game_session.json: если лаунчер
/// упадёт, восстановление посчитает длительность сессии по последней метке,
/// а не до момента следующего открытия лаунчера.
#[tauri::command]
fn game_running(state: State<'_, AppState>, app: AppHandle) -> bool {
    let data_dir = paths::data_dir(&app);
    // Heartbeat-и имеет смысл продлевать, пока PID-файл вообще существует
    // (иначе каждые 1.5с впустую перезаписываем бы файл сессии).
    let tracked_game = crate::game_guard::is_running(&data_dir);
    if tracked_game {
        crate::game_guard::touch_session(&data_dir);
    }
    // PID-файл позволяет обнаружить игру после перезапуска лаунчера, но не
    // даёт надёжной идентичности для её принудительной остановки.
    tracked_game || state.game.lock().unwrap().is_some()
}

/// Пинг Minecraft-сервера: резолвит SRV-запись `_minecraft._tcp.<host>`,
/// затем 3 раза открывает TCP и меряет ванильный Server List Ping RTT (ping→pong).
/// Возвращает `{ online, players, max, ping, sample }`; `ping` — медиана успешных замеров.
fn is_private_or_loopback(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.octets()[0] == 169 && v4.octets()[1] == 254
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unspecified() || (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

static RESOLVER: std::sync::OnceLock<hickory_resolver::TokioResolver> = std::sync::OnceLock::new();

const MC_PING_SAMPLES: usize = 3;
const MC_PING_ATTEMPT_TIMEOUT_SECS: u64 = 5;

#[tauri::command]
async fn ping_minecraft_server(host: String) -> serde_json::Value {
    use hickory_resolver::TokioResolver;
    use tokio::time::{timeout, Duration};

    // Команда открывает raw TCP по имени из аргумента: пропускаем только
    // публичные DNS-имена. Сырые IP и приватные/loopback адреса отсекаем —
    // иначе скомпрометированный фронтенд мог бы сканировать внутреннюю
    // сеть пользователя (SSRF).
    let host = host.trim().trim_end_matches('.').to_string();
    let host_lower = host.to_lowercase();
    if host.is_empty()
        || host.len() > 253
        || host_lower.parse::<std::net::IpAddr>().is_ok()
        || host_lower == "localhost"
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
        || !host_lower
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    {
        return serde_json::json!({ "online": false, "players": null, "max": null, "ping": null, "sample": [] });
    }

    // 1. SRV-запись _minecraft._tcp.<host> (один раз на все попытки)
    let (target_host, target_port): (String, u16) = {
        let resolver = RESOLVER.get_or_init(|| {
            TokioResolver::builder_tokio()
                .expect("DNS resolver builder init failed")
                .build()
        });
        let srv_name = format!("_minecraft._tcp.{host}");
        match resolver.srv_lookup(srv_name.as_str()).await {
            Ok(lookup) => match lookup.iter().next() {
                Some(srv) => {
                    let h = srv.target().to_string();
                    let h = h.trim_end_matches('.').to_string();
                    // SRV-target приходит из DNS и не проходил гейт выше:
                    // применяем те же правила (никаких IP/localhost/local).
                    let h_lower = h.to_lowercase();
                    if h.is_empty()
                        || h.len() > 253
                        || h_lower.parse::<std::net::IpAddr>().is_ok()
                        || h_lower == "localhost"
                        || h_lower.ends_with(".local")
                        || h_lower.ends_with(".internal")
                        || !h_lower
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
                    {
                        (host.clone(), 25565)
                    } else {
                        (h, srv.port())
                    }
                }
                None => (host.clone(), 25565),
            },
            Err(_) => (host.clone(), 25565),
        }
    };

    // 2. Три независимых TCP-сокета: status → ping/pong RTT
    let mut samples: Vec<u64> = Vec::with_capacity(MC_PING_SAMPLES);
    let mut first_json: Option<serde_json::Value> = None;

    for _ in 0..MC_PING_SAMPLES {
        let attempt = timeout(
            Duration::from_secs(MC_PING_ATTEMPT_TIMEOUT_SECS),
            mc_status_ping_once(&target_host, target_port),
        )
        .await;
        if let Ok(Ok((json, ping_ms))) = attempt {
            if first_json.is_none() {
                first_json = Some(json);
            }
            samples.push(ping_ms);
        }
    }

    let Some(json) = first_json else {
        return serde_json::json!({ "online": false, "players": null, "sample": [] });
    };

    let players_obj = json.get("players");
    let players = players_obj
        .and_then(|p| p.get("online"))
        .and_then(|v| v.as_u64());
    let max = players_obj
        .and_then(|p| p.get("max"))
        .and_then(|v| v.as_u64());
    let sample = players_obj
        .and_then(|p| p.get("sample"))
        .cloned()
        .unwrap_or_else(|| serde_json::json!([]));

    serde_json::json!({
        "online": true,
        "players": players,
        "max": max,
        "ping": median_u64(&mut samples),
        "sample": sample
    })
}

/// Одна попытка: TCP connect → handshake → status → ping/pong RTT.
async fn mc_status_ping_once(
    target_host: &str,
    target_port: u16,
) -> std::io::Result<(serde_json::Value, u64)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let addr = format!("{target_host}:{target_port}");
    let mut stream = TcpStream::connect(&addr).await?;
    // DNS мог зарезолвить имя в приватный/loopback-адрес: соединение уже
    // установлено, но приватные сети трогать не будем — закрываем сокет.
    if let Ok(peer) = stream.peer_addr() {
        if is_private_or_loopback(peer.ip()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "приватный адрес",
            ));
        }
    }

    // Handshake (protocol -1 = status)
    let host_bytes = target_host.as_bytes();
    let mut hs: Vec<u8> = Vec::new();
    hs.push(0x00); // packet id
    mc_write_varint(&mut hs, 0xFF_FF_FF_FF); // protocol version = -1
    mc_write_varint(&mut hs, host_bytes.len() as u32);
    hs.extend_from_slice(host_bytes);
    hs.extend_from_slice(&target_port.to_be_bytes());
    hs.push(0x01); // next state: status

    let mut pkt: Vec<u8> = Vec::new();
    mc_write_varint(&mut pkt, hs.len() as u32);
    pkt.extend_from_slice(&hs);
    stream.write_all(&pkt).await?;

    // Status request
    stream.write_all(&[0x01, 0x00]).await?;

    // Status response
    let _pkt_len = mc_read_varint(&mut stream).await?;
    let _pkt_id = mc_read_varint(&mut stream).await?;
    let str_len = mc_read_varint(&mut stream).await? as usize;
    if str_len > 1_048_576 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "status JSON too large",
        ));
    }
    let mut buf = vec![0u8; str_len];
    stream.read_exact(&mut buf).await?;
    let json: serde_json::Value = serde_json::from_slice(&buf).unwrap_or(serde_json::Value::Null);

    // Vanilla ping → pong RTT (то, что показывает клиент в списке серверов)
    let payload = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut ping_body: Vec<u8> = Vec::with_capacity(9);
    ping_body.push(0x01); // packet id
    ping_body.extend_from_slice(&payload.to_be_bytes());
    let mut ping_pkt: Vec<u8> = Vec::new();
    mc_write_varint(&mut ping_pkt, ping_body.len() as u32);
    ping_pkt.extend_from_slice(&ping_body);

    let t0 = std::time::Instant::now();
    stream.write_all(&ping_pkt).await?;

    let _pong_len = mc_read_varint(&mut stream).await?;
    let pong_id = mc_read_varint(&mut stream).await?;
    if pong_id != 1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unexpected pong packet id",
        ));
    }
    let mut pong_payload = [0u8; 8];
    stream.read_exact(&mut pong_payload).await?;
    let ping_ms = t0.elapsed().as_millis() as u64;

    Ok((json, ping_ms))
}

fn median_u64(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    let n = values.len();
    if n == 0 {
        return 0;
    }
    if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2
    }
}

fn mc_write_varint(buf: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if v == 0 {
            break;
        }
    }
}

async fn mc_read_varint(stream: &mut tokio::net::TcpStream) -> std::io::Result<u32> {
    use tokio::io::AsyncReadExt;
    let (mut result, mut shift) = (0u32, 0u32);
    loop {
        let b = stream.read_u8().await?;
        result |= ((b & 0x7f) as u32) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift >= 35 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "varint overflow",
            ));
        }
    }
    Ok(result)
}

// ─────────────────── Кастомизация ника ───────────────────

#[tauri::command]
async fn get_customization(app: tauri::AppHandle) -> Result<protocol::PlayerCustomization, String> {
    let state = app.state::<AppState>();
    let token = { state.token.lock().unwrap().clone() }
        .ok_or_else(|| "Нет токена авторизации".to_string())?;
    let base =
        std::env::var("LAUNCHER_AUTH_URL").unwrap_or_else(|_| "https://auth.zeragorn.xyz".into());
    let resp = state
        .http()
        .get(format!("{base}/api/me/customization"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|e| format!("Ошибка сети: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let msg = resp.text().await.unwrap_or_default();
        return Err(format!("Ошибка {status}: {msg}"));
    }
    resp.json().await.map_err(|e| format!("Ошибка ответа: {e}"))
}

/// Перезапускает приложение только после успешной установки signed обновления.
/// Tauri updater заменяет `.app` на macOS, но сам не завершает текущий процесс.
#[tauri::command]
fn restart_after_update(app: AppHandle) {
    tracing::info!("[update] signed update installed, restart requested");
    app.request_restart();
}

/// Публичная обёртка для вызова из update.rs (signed_install_update):
/// та же команда, но доступная из соседнего модуля.
pub(crate) fn restart_after_update_pub(app: AppHandle) {
    restart_after_update(app)
}

#[tauri::command]
async fn set_active_customization(
    app: tauri::AppHandle,
    badge_id: Option<i32>,
    gradient_id: Option<i32>,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let token = { state.token.lock().unwrap().clone() }
        .ok_or_else(|| "Нет токена авторизации".to_string())?;
    let base =
        std::env::var("LAUNCHER_AUTH_URL").unwrap_or_else(|_| "https://auth.zeragorn.xyz".into());
    let resp = state
        .http()
        .put(format!("{base}/api/me/active"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&serde_json::json!({ "badge_id": badge_id, "gradient_id": gradient_id }))
        .send()
        .await
        .map_err(|e| format!("Ошибка сети: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let msg = resp.text().await.unwrap_or_default();
        return Err(format!("Ошибка {status}: {msg}"));
    }
    Ok(())
}

/// Скин другого игрока по UUID (для аватарок в списке онлайн).
/// Использует публичный эндпоинт `/api/skin/:uuid` без авторизации.
#[tauri::command]
async fn get_player_skin(
    state: State<'_, AppState>,
    uuid: String,
) -> Result<Option<String>, String> {
    let http = state.http();
    match backend::get_skin(&http, &uuid).await? {
        Some(fetched) => Ok(Some(format!(
            "data:image/png;base64,{}",
            fetched.png_base64
        ))),
        None => Ok(None),
    }
}

/// Открыть отдельное окно для ручной проверки анимаций.
#[tauri::command]
async fn open_debug_window(state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    if !get_settings_cached(&state, &app).debug_enabled {
        return Err("Отладка выключена в настройках".into());
    }
    let (_, token) = current_session(&state)?;
    if !backend::account_info(&state.http(), &token).await?.is_admin {
        return Err("Отладка доступна только администраторам".into());
    }
    if let Some(window) = app.get_webview_window("debug-window") {
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    tauri::WebviewWindowBuilder::new(
        &app,
        "debug-window",
        tauri::WebviewUrl::App("index.html#debug".into()),
    )
    .title("Отладка анимаций")
    .inner_size(720.0, 540.0)
    .resizable(true)
    .build()
    .map_err(|e| format!("Не удалось открыть окно: {e}"))?;
    Ok(())
}

/// Регистрирует все команды и состояние в Tauri-приложении.
pub fn init(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            login,
            login_2fa,
            login_2fa_status,
            passwordless_login,
            passwordless_status,
            password_reset_start,
            password_reset_status,
            password_reset_confirm,
            register,
            logout,
            current_profile,
            crate::game_font::minecraft_glyphs,
            get_settings,
            open_debug_window,
            save_settings,
            get_memory_limits,
            set_auto_update,
            set_beta_updates,
            reset_settings,
            list_java_installations,
            list_java_installations_deep,
            list_java_download_vendors,
            get_java_status,
            download_java,
            install_fixed_java,
            download_temurin_java,
            crate::shaders::search_shaders,
            crate::shaders::list_shader_versions,
            crate::shaders::download_shader,
            crate::shaders::list_downloaded_shaders,
            crate::shaders::delete_shader,
            crate::shaders::search_resourcepacks,
            crate::shaders::list_resourcepack_versions,
            crate::shaders::download_resourcepack,
            crate::shaders::list_downloaded_resourcepacks,
            crate::shaders::delete_resourcepack,
            app_info,
            get_data_directory_info,
            choose_data_directory,
            relocate_data_directory,
            reset_data_directory,
            get_skin,
            load_skin_cache,
            set_skin,
            import_skin_from_license,
            account_info,
            crash_history,
            telegram_link_start,
            open_external,
            open_path,
            open_java_path,
            get_log_paths,
            read_log_tail,
            open_log_folder,
            telegram_unlink,
            change_username,
            change_password,
            delete_account,
            play_game,
            stop_game,
            game_running,
            get_stats,
            get_news_highlight,
            get_news,
            mark_news_seen,
            list_optional_mods,
            build_summary,
            set_mod_enabled,
            list_mod_profiles,
            select_mod_profile,
            crate::update::check_update,
            crate::update::install_update,
            crate::update::signed_check_update,
            crate::update::signed_install_update,
            restart_after_update,
            get_maintenance_status,
            ping_minecraft_server,
            get_customization,
            set_active_customization,
            get_player_skin,
        ])
}

#[cfg(test)]
mod crash_detection_tests {
    use super::*;

    /// Уникальный временный каталог для файловых тестов (tempfile в
    /// зависимостях нет). Тест обязан вызвать cleanup.
    fn temp_game_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("stardust-test-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn log_paths_expose_legacy_folder_only_when_present() {
        let mut paths = LogPaths {
            launcher_log_dir: String::new(), launcher_log_latest: String::new(),
            launcher_log_files: vec![], minecraft_logs_dir: String::new(),
            minecraft_latest_log: String::new(), minecraft_debug_log: String::new(),
            crash_reports_dir: String::new(), data_dir: String::new(),
            legacy_game_dir: None, active_game_dir: None, crash_reports_exists: false,
        };
        assert!(serde_json::to_value(&paths).unwrap().get("legacyGameDir").is_none());
        paths.legacy_game_dir = Some("/old/game".into());
        assert_eq!(serde_json::to_value(&paths).unwrap()["legacyGameDir"], "/old/game");
    }

    #[test]
    fn archive_only_touches_the_launched_game_directory() {
        let root = temp_game_dir("archive-instance");
        let a = root.join("a");
        let b = root.join("b");
        for game in [&a, &b] {
            std::fs::create_dir_all(game.join("logs")).unwrap();
            std::fs::write(game.join("logs/latest.log"), b"previous").unwrap();
        }
        archive_previous_latest_log(&a);
        assert!(!a.join("logs/latest.log").exists());
        assert!(b.join("logs/latest.log").exists());
        assert!(std::fs::read_dir(a.join("logs")).unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with("latest.previous-")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fatal_exit_codes_are_recognized() {
        // Нативные падения Windows (те же литералы, что в реализации).
        assert!(is_fatal_exit_code(0xC0000005_u32 as i32)); // ACCESS_VIOLATION
        assert!(is_fatal_exit_code(0xC0000409_u32 as i32)); // STACK_BUFFER_OVERRUN
        assert!(is_fatal_exit_code(0xC0000374_u32 as i32)); // HEAP_CORRUPTION
        assert!(is_fatal_exit_code(0x40000015_u32 as i32)); // FATAL_APP_EXIT
        assert!(is_fatal_exit_code(0xE0434352_u32 as i32)); // CLR
        // Обычные коды — не фатальные: их покрывает failed_exit.
        assert!(!is_fatal_exit_code(0));
        assert!(!is_fatal_exit_code(1));
        assert!(!is_fatal_exit_code(-1));
        assert!(!is_fatal_exit_code(255));
        // Коды, похожие по духу, но не из списка: не угадываем.
        assert!(!is_fatal_exit_code(-100));
        assert!(!is_fatal_exit_code(0x40000016_u32 as i32));
    }

    #[test]
    fn crash_report_from_previous_session_is_ignored() {
        let game_dir = temp_game_dir("prev-session");
        let reports = game_dir.join("crash-reports");
        std::fs::create_dir_all(&reports).unwrap();
        std::fs::write(
            reports.join("crash-2026-10-30_20.00.00-client.txt"),
            "old crash",
        )
        .unwrap();

        // session_start «в будущем» относительно mtime файла — отчёт прошлой
        // сессии не должен попадать в репорт текущей.
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        assert!(latest_session_crash_report(&game_dir, future).is_none());

        let _ = std::fs::remove_dir_all(&game_dir);
    }

    #[test]
    fn crash_report_of_current_session_is_picked() {
        let game_dir = temp_game_dir("cur-session");
        let reports = game_dir.join("crash-reports");
        std::fs::create_dir_all(&reports).unwrap();

        // Сессия «началась» до создания отчёта.
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::write(
            reports.join("crash-2026-10-31_01.00.00-client.txt"),
            "fresh crash",
        )
        .unwrap();
        let picked = latest_session_crash_report(&game_dir, past).unwrap();
        assert_eq!(
            picked.file_name().unwrap(),
            "crash-2026-10-31_01.00.00-client.txt"
        );

        let _ = std::fs::remove_dir_all(&game_dir);
    }

    #[test]
    fn newest_session_crash_report_wins() {
        let game_dir = temp_game_dir("newest");
        let reports = game_dir.join("crash-reports");
        std::fs::create_dir_all(&reports).unwrap();
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::write(reports.join("crash-a.txt"), "a").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(reports.join("crash-b.txt"), "b").unwrap();
        let picked = latest_session_crash_report(&game_dir, past).unwrap();
        assert_eq!(picked.file_name().unwrap(), "crash-b.txt");
        let _ = std::fs::remove_dir_all(&game_dir);
    }

    #[test]
    fn normal_shutdown_log_is_recognized() {
        let log = "[20:00:00] [Server thread/INFO]: Stopping server\n[20:00:01] [Server thread/INFO]: Saving worlds\n[20:00:02] [Server thread/INFO]: Stopping!\n";
        assert!(minecraft_log_shows_normal_shutdown(log));
        let crash_log = "[20:00:00] [Render thread/FATAL]: Reported exception thrown!\n";
        assert!(!minecraft_log_shows_normal_shutdown(crash_log));
    }

    #[test]
    fn crash_marker_overrides_shutdown_epilogue() {
        // Java-краш без crash-report: VerifyError в CompletableFuture —
        // краш-обработчик Minecraft печатает стек и штатно останавливает
        // сервер. Реальный лог с 26.2 (сокращён).
        let log = "[11:11:38] [Server thread/INFO]: Zeragorn присоединился к игре\n\
[11:11:39] [Render thread/ERROR]: Unreported exception thrown!\n\
java.util.concurrent.CompletionException: java.lang.VerifyError: Bad type on operand stack\n\
    at java.base/java.util.concurrent.CompletableFuture.wrapInCompletionException(Unknown Source)\n\
[11:11:40] [Server thread/INFO]: Stopping server\n\
[11:11:40] [Server thread/INFO]: Saving worlds\n\
[11:11:41] [Server thread/INFO]: Stopping!\n";
        assert!(minecraft_log_has_crash_marker(log));
        assert!(!minecraft_log_shows_normal_shutdown(log));
    }

    #[test]
    fn realms_noise_is_not_a_crash_marker() {
        // Realms-шум от authlib-подмены есть почти в каждом логе: ERROR с
        // исключением, но не краш.
        let log = "[11:10:49] [Download-1/INFO]: Could not authorize you against Realms server: java.lang.RuntimeException: Failed to parse into SignedJWT: 51a9...\n\
[11:10:49] [Download-1/ERROR]: Failed to fetch Realms feature flags\n\
com.mojang.realmsclient.exception.RealmsServiceException: Realms authentication error\n\
[11:11:41] [Server thread/INFO]: Stopping!\n";
        assert!(!minecraft_log_has_crash_marker(log));
        assert!(minecraft_log_shows_normal_shutdown(log));
    }

    #[test]
    fn crash_marker_far_from_tail_is_found() {
        // Длинный эпилог шатдауна (сохранение чанков) не должен вытеснять
        // маркер краша из окна.
        let mut log = String::from("[19:00:00] [Render thread/ERROR]: Unreported exception thrown!\njava.lang.VerifyError\n");
        for i in 0..150 {
            log.push_str(&format!("[19:00:{:02}] [Server thread/INFO]: Saving chunks\n", i % 60));
        }
        log.push_str("[19:00:59] [Server thread/INFO]: Stopping!\n");
        assert!(minecraft_log_has_crash_marker(&log));
        assert!(!minecraft_log_shows_normal_shutdown(&log));
    }
    #[test]
    fn pending_crash_roundtrips_through_disk() {
        let dir = temp_game_dir("pending-crash");
        let req = backend::ReportCrashRequest {
            exit_code: Some(-1),
            log: "boom".into(),
            crash_report: None,
            debug_log: None,
            launcher_log: None,
            mod_report: None,
            environment: None,
            mods: Some(vec!["fabric-api".into()]),
            jvm_log: None,
            gc_log: None,
            launcher_version: None,
            manifest_sha: None,
            player_choices: None,
        };
        save_pending_crash(&dir, "profile-1", uuid::Uuid::new_v4(), req).unwrap();
        let raw = std::fs::read(pending_crashes_path(&dir)).unwrap();
        let restored: Vec<PendingCrash> = serde_json::from_slice(&raw).unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].profile_id, "profile-1");
        assert_eq!(restored[0].request.log, "boom");
        assert_eq!(restored[0].request.mods.as_deref(), Some(&["fabric-api".to_string()][..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_crash_queue_is_capped() {
        let dir = temp_game_dir("pending-crash-cap");
        for i in 0..(MAX_PENDING_CRASHES + 3) {
            save_pending_crash(
                &dir,
                "profile-1",
                uuid::Uuid::new_v4(),
                backend::ReportCrashRequest {
                    exit_code: None,
                    log: format!("crash {i}"),
                    crash_report: None,
                    debug_log: None,
                    launcher_log: None,
                    mod_report: None,
                    environment: None,
                    mods: None,
                    jvm_log: None,
                    gc_log: None,
                    launcher_version: None,
                    manifest_sha: None,
                    player_choices: None,
                },
            ).unwrap();
        }
        let raw = std::fs::read(pending_crashes_path(&dir)).unwrap();
        let stored: Vec<PendingCrash> = serde_json::from_slice(&raw).unwrap();
        assert_eq!(stored.len(), MAX_PENDING_CRASHES);
        // Держим самые свежие.
        assert_eq!(
            stored.last().unwrap().request.log,
            format!("crash {}", MAX_PENDING_CRASHES + 2)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shrink_crash_request_fits_escaped_json() {
        // Лог с кириллицей, кавычками и переводами строк: в JSON он
        // раздувается в разы, и обрезка по сырым байтам не спасает.
        let line = "[00:00:00] [Render thread/INFO]: строка с кириллицей и \"кавычками\" \\ backslash\n";
        let req = backend::ReportCrashRequest {
            exit_code: Some(1),
            log: line.repeat(120_000),
            crash_report: Some(line.repeat(120_000)),
            debug_log: Some(line.repeat(120_000)),
            launcher_log: Some(line.repeat(120_000)),
            mod_report: None,
            environment: Some(serde_json::json!({ "os": "test" })),
            mods: Some((0..200).map(|i| format!("mod-{i}.jar")).collect()),
            jvm_log: Some(line.repeat(120_000)),
            gc_log: Some(line.repeat(120_000)),
            launcher_version: None,
            manifest_sha: None,
            player_choices: None,
        };
        assert!(serde_json::to_vec(&req).unwrap().len() > PENDING_CRASH_BODY_LIMIT);
        let shrunk = shrink_crash_request(req);
        let body = serde_json::to_vec(&shrunk).unwrap();
        assert!(
            body.len() <= PENDING_CRASH_BODY_LIMIT,
            "сериализованный отчёт {} > лимита",
            body.len()
        );
        // Хвост лога сохраняется — там причина краша.
        assert!(shrunk.log.contains("backslash"));
    }

    #[test]
    fn shrink_crash_request_keeps_small_report_intact() {
        let req = backend::ReportCrashRequest {
            exit_code: Some(1),
            log: "boom".into(),
            crash_report: Some("report".into()),
            debug_log: Some("debug".into()),
            launcher_log: None,
            mod_report: Some("mods".into()),
            environment: None,
            mods: None,
            jvm_log: None,
            gc_log: None,
            launcher_version: None,
            manifest_sha: None,
            player_choices: None,
        };
        let shrunk = shrink_crash_request(req);
        assert_eq!(shrunk.log, "boom");
        assert_eq!(shrunk.crash_report.as_deref(), Some("report"));
        assert_eq!(shrunk.debug_log.as_deref(), Some("debug"));
    }

    fn crash_req(tag: &str) -> backend::ReportCrashRequest {
        backend::ReportCrashRequest {
            exit_code: None,
            log: tag.to_string(),
            crash_report: None,
            debug_log: None,
            launcher_log: None,
            mod_report: None,
            environment: None,
            mods: None,
            jvm_log: None,
            gc_log: None,
            launcher_version: None,
            manifest_sha: None,
            player_choices: None,
        }
    }

    #[test]
    fn crash_gc_log_reads_only_fresh_tail() {
        let dir = temp_game_dir("gc-log");
        let path = dir.join(crate::minecraft::GC_LOG_FILE);
        let session_start = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
        std::fs::write(&path, format!("старый заголовок\n{}последняя пауза\n", "gc\n".repeat(100_000))).unwrap();
        let log = collect_gc_log(&dir, session_start).unwrap();
        assert!(log.len() <= 200_000);
        assert!(!log.contains("старый заголовок"));
        assert!(log.ends_with("последняя пауза\n"));
        let later = std::fs::metadata(&path).unwrap().modified().unwrap() + std::time::Duration::from_secs(1);
        assert!(collect_gc_log(&dir, later).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_crash_is_kept_until_ack_and_does_not_overwrite_new_reports() {
        let dir = temp_game_dir("pending-ack");
        let path = pending_crashes_path(&dir);
        let id = uuid::Uuid::new_v4();
        let fresh = uuid::Uuid::new_v4();
        save_pending_crash(&dir, "p", id, crash_req("old")).unwrap();
        assert_eq!(prepare_pending_crashes(&path).unwrap()[0].submission_id, Some(id));
        assert_eq!(read_pending_crashes(&path)[0].submission_id, Some(id));
        save_pending_crash(&dir, "p", fresh, crash_req("new")).unwrap();
        finish_pending_crash(&path, id, true);
        assert_eq!(read_pending_crashes(&path)[0].attempts, 1);
        finish_pending_crash(&path, id, false);
        let pending = read_pending_crashes(&path);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].submission_id, Some(fresh));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_pending_crash_gets_id_on_disk_before_sending() {
        let dir = temp_game_dir("pending-legacy");
        let path = pending_crashes_path(&dir);
        let legacy = PendingCrash {
            profile_id: "p".into(),
            attempts: 2,
            submission_id: None,
            delivered: false,
            request: crash_req("legacy"),
        };
        write_pending_crashes(&path, &[legacy]).unwrap();
        let id = prepare_pending_crashes(&path).unwrap()[0].submission_id;
        assert!(id.is_some());
        assert_eq!(read_pending_crashes(&path)[0].submission_id, id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_queue_is_side_lined_not_silently_reused() {
        let dir = temp_game_dir("pending-corrupt");
        let path = pending_crashes_path(&dir);
        std::fs::write(&path, b"{ not json").unwrap();
        let read = read_pending_crashes(&path);
        assert!(read.is_empty());
        assert!(!path.exists(), "битый файл должен быть убран с пути");
        assert!(dir.join("pending-crashes.json.corrupt").exists());
        // Очередь продолжает работать после этого.
        save_pending_crash(&dir, "p", uuid::Uuid::new_v4(), crash_req("after-corrupt")).unwrap();
        assert_eq!(read_pending_crashes(&path).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn queue_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_game_dir("pending-perms");
        save_pending_crash(&dir, "p", uuid::Uuid::new_v4(), crash_req("secret-log")).unwrap();
        let mode = std::fs::metadata(pending_crashes_path(&dir)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "в отчётах логи и окружение машины");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
