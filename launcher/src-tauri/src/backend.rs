// HTTP-клиент к auth-серверу.
//
// Базовый URL берётся из переменной окружения `LAUNCHER_AUTH_URL`
// (напр. `http://127.0.0.1:8080`). Если она не задана — используется
// локальный сервер по умолчанию, удобно для разработки.

use base64::Engine;
use protocol::{
    AccountInfo, AuthResponse, ChallengeStatus, ChallengeStatusRequest, ChangePasswordRequest,
    ChangeUsernameRequest, Credentials, DeleteAccountRequest, LoginResult, NewsHighlight, NewsPost,
    PasswordResetConfirm, PasswordResetRequest, PasswordlessLoginRequest, PlayerProfile,
    PlayerStats, RecordSessionRequest, SessionResponse, SkinImportRequest, SkinUploadRequest,
    TelegramLinkResponse, TwoFactorRequest,
};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// URL auth-сервера по умолчанию (продакшен). Для локальной разработки
/// перекрывается переменной окружения `LAUNCHER_AUTH_URL`.
const DEFAULT_AUTH_URL: &str = "https://auth.zeragorn.xyz";

/// URL admin-сервиса (раздаёт манифест активной сборки и файлы модпака).
/// Перекрывается переменной окружения `LAUNCHER_ADMIN_URL`.
const DEFAULT_ADMIN_URL: &str = "https://admin.zeragorn.xyz";

/// Базовый URL auth-сервера без завершающего слэша.
pub fn base_url() -> &'static str {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        std::env::var("LAUNCHER_AUTH_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_AUTH_URL.to_string())
    })
}

/// Базовый URL admin-сервиса без завершающего слэша.
pub fn admin_base_url() -> &'static str {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        std::env::var("LAUNCHER_ADMIN_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_ADMIN_URL.to_string())
    })
}

/// Получить компактную новость для главного экрана. Новости не требуют сессии.
pub async fn get_news_highlight(client: &reqwest::Client) -> Result<NewsHighlight, String> {
    client
        .get(format!("{}/news", admin_base_url()))
        .send()
        .await
        .map_err(network_error)?
        .error_for_status()
        .map_err(|e| format!("Не удалось получить новости ({e})"))?
        .json()
        .await
        .map_err(|e| format!("Некорректный ответ новостей: {e}"))
}

/// Полная лента загружается только после открытия панели новостей.
pub async fn get_news(client: &reqwest::Client) -> Result<Vec<NewsPost>, String> {
    client
        .get(format!("{}/news/all", admin_base_url()))
        .send()
        .await
        .map_err(network_error)?
        .error_for_status()
        .map_err(|e| format!("Не удалось получить новости ({e})"))?
        .json()
        .await
        .map_err(|e| format!("Некорректный ответ новостей: {e}"))
}

/// GET `/manifest`. Манифест активной сборки.
///
/// `Ok(None)` — активной сборки нет (404): это не ошибка, лаунчер просто
/// запускает игру без модпака. `Err` — реальная сетевая/серверная проблема.
///
/// При успешном скачивании манифест кешируется на диск (`cached-manifest.json`).
/// При сетевой ошибке отдаёт последнюю известную версию из кеша.
pub async fn fetch_manifest(
    client: &reqwest::Client,
    data_dir: &std::path::Path,
) -> Result<Option<protocol::Manifest>, String> {
    let cache_path = data_dir.join("cached-manifest.json");

    match client
        .get(format!("{}/manifest", admin_base_url()))
        .send()
        .await
    {
        Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => {
            // Активной сборки нет — удаляем кеш.
            let _ = std::fs::remove_file(&cache_path);
            Ok(None)
        }
        Ok(resp) if resp.status().is_success() => {
            match resp.json::<protocol::Manifest>().await {
                Ok(manifest) => {
                    // Сохраняем в кеш (best-effort). Атомарно: обрезанный
                    // cached-manifest.json иначе станет фоллбэком при сбое сети
                    // и синхронизация пойдёт по пустому манифесту.
                    if let Ok(bytes) = serde_json::to_vec(&manifest) {
                        let _ = crate::fsutil::write_atomic(&cache_path, &bytes);
                    }
                    tracing::debug!("[manifest] скачан и закеширован");
                    Ok(Some(manifest))
                }
                Err(e) => Err(format!("Некорректный манифест сборки: {e}")),
            }
        }
        Ok(resp) => {
            let status = resp.status();
            tracing::warn!("[manifest] сервер сборок вернул {status}, пробуем кеш");
            if let Some(manifest) = read_cached_manifest(&cache_path) {
                return Ok(Some(manifest));
            }
            Err(format!("Ошибка сервера сборок ({})", status.as_u16()))
        }
        Err(e) => {
            // Сетевая ошибка — пробуем кеш.
            tracing::warn!("[manifest] сетевая ошибка ({e}), пробуем кеш");
            if let Some(manifest) = read_cached_manifest(&cache_path) {
                return Ok(Some(manifest));
            }
            Err(network_error(e))
        }
    }
}

/// Политика сторонних файлов для лаунчера (запрос по токену игрока).
/// Единый ответ auth-server: общие allowlist и block rules плюс
/// индивидуальный запрет — клиент ничего не склеивает сам.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalPolicy {
    /// Удалять при запуске всё чужое (режим «непослушных игроков»).
    #[serde(default)]
    pub purge_external: bool,
    /// Разрешённые сторонние моды.
    #[serde(default)]
    pub allowlist: Vec<protocol::ExternalModAllowlistEntry>,
    /// Правила блокировки сторонних модов и паков.
    #[serde(default)]
    pub block_rules: Vec<protocol::ExternalModBlockRule>,
}

/// Сколько живёт кеш политики. `purgeExternal` удаляет файлы игрока, поэтому
/// вечно применять последний ответ нельзя: после снятия запрета он бы ещё
/// долго стирал моды, а после включения мог бы не дойти до офлайн-клиента.
const EXTERNAL_POLICY_CACHE_TTL_SECS: u64 = 24 * 60 * 60;

/// Ответ auth-server вместе со временем сохранения: без него свежий запрет
/// не отличить от включённого неделю назад.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedExternalPolicy {
    saved_at: u64,
    policy: ExternalPolicy,
}

/// Файл кеша политики — отдельный на аккаунт: иначе на одной машине игрок A
/// унаследует запрет игрока B при сбое сети. UUID приходит с сервера, поэтому
/// в имя попадают только безопасные символы.
fn external_policy_cache_path(
    data_dir: &std::path::Path,
    account_uuid: &str,
) -> std::path::PathBuf {
    let key: String = account_uuid
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
        .collect();
    let key = if key.is_empty() {
        "unknown".to_string()
    } else {
        key
    };
    data_dir.join(format!("cached-external-policy-{key}.json"))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Запрашивает per-player политику у auth-server'а. При сетевой ошибке
/// отдаёт последнюю известную версию из кеша, пока ей меньше суток: запрет
/// должен действовать и офлайн, но не бесконечно.
pub async fn fetch_external_policy(
    client: &reqwest::Client,
    token: &str,
    data_dir: &std::path::Path,
    account_uuid: &str,
) -> ExternalPolicy {
    let cache_path = external_policy_cache_path(data_dir, account_uuid);
    match client
        .get(format!("{}/api/external-policy", base_url()))
        .bearer_auth(token)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => match resp.json::<ExternalPolicy>().await {
            Ok(policy) => {
                let cached = CachedExternalPolicy {
                    saved_at: unix_now(),
                    policy: policy.clone(),
                };
                if let Ok(bytes) = serde_json::to_vec(&cached) {
                    let _ = crate::fsutil::write_atomic(&cache_path, &bytes);
                }
                policy
            }
            Err(e) => {
                tracing::warn!("[policy] некорректный ответ external-policy: {e}");
                read_cached_policy(&cache_path, unix_now())
            }
        },
        Ok(resp) => {
            tracing::warn!(
                "[policy] external-policy вернул {}, используем кеш",
                resp.status()
            );
            read_cached_policy(&cache_path, unix_now())
        }
        Err(e) => {
            tracing::warn!("[policy] external-policy недоступен ({e}), используем кеш");
            read_cached_policy(&cache_path, unix_now())
        }
    }
}

/// Читает кеш, если он свежий. Просроченный или старый формат считаем
/// отсутствующим: удалять файлы по догадке хуже, чем не применить запрет.
fn read_cached_policy(path: &std::path::Path, now: u64) -> ExternalPolicy {
    let Ok(bytes) = std::fs::read(path) else {
        return ExternalPolicy::default();
    };
    let Ok(cached) = serde_json::from_slice::<CachedExternalPolicy>(&bytes) else {
        return ExternalPolicy::default();
    };
    if now.saturating_sub(cached.saved_at) > EXTERNAL_POLICY_CACHE_TTL_SECS {
        tracing::warn!("[policy] кеш external-policy устарел, запрет не применяем");
        return ExternalPolicy::default();
    }
    cached.policy
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalModReport {
    pub jar_name: String,
    pub mod_id: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub sha256: String,
    /// Содержимое JAR в base64 (античит-образец): прикладывается, только если
    /// файл уложился в лимиты сканера (см. minecraft.rs). None — файл не влез.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

/// Сторонний пак для отчёта серверу (в уведомление админам).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalPackReport {
    pub filename: String,
    pub sha256: String,
    /// Тип пака: `resourcepack` (по умолчанию для старых клиентов) или
    /// `shader` — сервер хранит его в `external_mod_files.kind`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Образец пак-файла в base64 — те же лимиты, что у модов.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

pub async fn report_external_mods(
    client: &reqwest::Client,
    token: &str,
    mods: &[ExternalModReport],
    packs: &[ExternalPackReport],
) -> Result<(), String> {
    if mods.is_empty() && packs.is_empty() {
        return Ok(());
    }
    client
        .post(format!("{}/api/report-external-mods", base_url()))
        .bearer_auth(token)
        .json(&serde_json::json!({ "mods": mods, "packs": packs }))
        .send()
        .await
        .map_err(network_error)?
        .error_for_status()
        .map(|_| ())
        .map_err(|e| format!("Не удалось отправить отчёт о сторонних файлах ({e})"))
}

fn read_cached_manifest(cache_path: &std::path::Path) -> Option<protocol::Manifest> {
    let bytes = std::fs::read(cache_path).ok()?;
    let manifest = serde_json::from_slice(&bytes).ok()?;
    tracing::info!("[manifest] использован кешированный манифест");
    Some(manifest)
}

/// Тело ошибки, которое отдаёт auth-сервер: `{ "error": "..." }`.
#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

/// Общая обработка ответа: 2xx → профиль+токен, иначе — текст ошибки сервера.
async fn parse_auth(resp: reqwest::Response) -> Result<AuthResponse, String> {
    let status = resp.status();
    if status.is_success() {
        return resp
            .json::<AuthResponse>()
            .await
            .map_err(|e| format!("Некорректный ответ сервера: {e}"));
    }

    // Пытаемся достать осмысленное сообщение из тела `{error}`.
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err(format!("Ошибка сервера ({})", status.as_u16())),
    }
}

/// Общая обработка ответа на опрос статуса challenge: 2xx → `ChallengeStatus`,
/// иначе — текст ошибки сервера.
async fn parse_challenge_status(resp: reqwest::Response) -> Result<ChallengeStatus, String> {
    let status = resp.status();
    if status.is_success() {
        return resp
            .json::<ChallengeStatus>()
            .await
            .map_err(|e| format!("Некорректный ответ сервера: {e}"));
    }

    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err(format!("Ошибка сервера ({})", status.as_u16())),
    }
}

/// Общая обработка ответа, возвращающего `LoginResult` (вход / passwordless /
/// старт сброса пароля).
async fn parse_login_result(resp: reqwest::Response) -> Result<LoginResult, String> {
    let status = resp.status();
    if status.is_success() {
        return resp
            .json::<LoginResult>()
            .await
            .map_err(|e| format!("Некорректный ответ сервера: {e}"));
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err(format!("Ошибка сервера ({})", status.as_u16())),
    }
}

/// Превращает сетевую ошибку reqwest в понятное пользователю сообщение.
fn network_error(e: reqwest::Error) -> String {
    let e = e.without_url();
    tracing::warn!(error = ?e, "Ошибка запроса к серверу авторизации");
    if e.is_timeout() {
        "Сервер авторизации не отвечает".to_string()
    } else if e.is_connect() {
        "Не удалось подключиться к серверу авторизации".to_string()
    } else {
        format!("Сетевая ошибка: {e}")
    }
}

/// POST `/api/login`. Возвращает либо сессию, либо требование 2FA.
pub async fn login(
    client: &reqwest::Client,
    username: &str,
    password: &str,
) -> Result<LoginResult, String> {
    let creds = Credentials {
        username: username.to_string(),
        password: password.to_string(),
    };
    let resp = client
        .post(format!("{}/api/login", base_url()))
        .json(&creds)
        .send()
        .await
        .map_err(network_error)?;
    parse_login_result(resp).await
}

/// POST `/api/login/2fa`. Подтверждение кода из Telegram, выдаёт сессию.
pub async fn login_2fa(
    client: &reqwest::Client,
    challenge: &str,
    code: &str,
) -> Result<AuthResponse, String> {
    let req = TwoFactorRequest {
        challenge: challenge.to_string(),
        code: code.to_string(),
    };
    let resp = client
        .post(format!("{}/api/login/2fa", base_url()))
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    parse_auth(resp).await
}

/// POST `/api/login/2fa/status`. Опрос подтверждения входа кнопкой в Telegram.
pub async fn login_2fa_status(
    client: &reqwest::Client,
    challenge: &str,
) -> Result<ChallengeStatus, String> {
    let req = ChallengeStatusRequest {
        challenge: challenge.to_string(),
    };
    let resp = client
        .post(format!("{}/api/login/2fa/status", base_url()))
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    parse_challenge_status(resp).await
}

/// POST `/api/login/passwordless`. Вход без пароля: по нику. Возвращает
/// требование подтверждения кнопкой в Telegram.
pub async fn passwordless_login(
    client: &reqwest::Client,
    username: &str,
) -> Result<LoginResult, String> {
    let req = PasswordlessLoginRequest {
        username: username.to_string(),
    };
    let resp = client
        .post(format!("{}/api/login/passwordless", base_url()))
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    parse_login_result(resp).await
}

/// POST `/api/login/passwordless/status`. Опрос подтверждения входа без пароля.
pub async fn passwordless_status(
    client: &reqwest::Client,
    challenge: &str,
) -> Result<ChallengeStatus, String> {
    let req = ChallengeStatusRequest {
        challenge: challenge.to_string(),
    };
    let resp = client
        .post(format!("{}/api/login/passwordless/status", base_url()))
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    parse_challenge_status(resp).await
}

/// POST `/api/password/reset`. Запуск сброса пароля: по нику. Возвращает
/// challenge для подтверждения кнопкой в Telegram.
pub async fn password_reset_start(
    client: &reqwest::Client,
    username: &str,
) -> Result<LoginResult, String> {
    let req = PasswordResetRequest {
        username: username.to_string(),
    };
    let resp = client
        .post(format!("{}/api/password/reset", base_url()))
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    parse_login_result(resp).await
}

/// POST `/api/password/reset/status`. Опрос подтверждения сброса пароля. При
/// подтверждении возвращает `Approved` без сессии — нужно вызвать `confirm`.
pub async fn password_reset_status(
    client: &reqwest::Client,
    challenge: &str,
) -> Result<ChallengeStatus, String> {
    let req = ChallengeStatusRequest {
        challenge: challenge.to_string(),
    };
    let resp = client
        .post(format!("{}/api/password/reset/status", base_url()))
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    parse_challenge_status(resp).await
}

/// POST `/api/password/reset/confirm`. Установка нового пароля после
/// подтверждения сброса кнопкой в Telegram.
pub async fn password_reset_confirm(
    client: &reqwest::Client,
    challenge: &str,
    code: &str,
    new_password: &str,
) -> Result<(), String> {
    let req = PasswordResetConfirm {
        challenge: challenge.to_string(),
        code: code.to_string(),
        new_password: new_password.to_string(),
    };
    let resp = client
        .post(format!("{}/api/password/reset/confirm", base_url()))
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return Ok(());
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось установить новый пароль".to_string()),
    }
}

/// POST `/api/register`.
pub async fn register(
    client: &reqwest::Client,
    username: &str,
    password: &str,
) -> Result<AuthResponse, String> {
    let creds = Credentials {
        username: username.to_string(),
        password: password.to_string(),
    };
    let resp = client
        .post(format!("{}/api/register", base_url()))
        .json(&creds)
        .send()
        .await
        .map_err(network_error)?;
    parse_auth(resp).await
}

/// Скин, полученный с сервера: PNG в base64 и модель.
pub struct FetchedSkin {
    pub png_base64: String,
    pub model: String,
    /// UUID лицензии-источника, если скин синхронизируется с Mojang.
    pub source: Option<String>,
}

/// GET `/api/skin/:uuid`. Возвращает `None`, если скин у аккаунта не задан.
pub async fn get_skin(client: &reqwest::Client, uuid: &str) -> Result<Option<FetchedSkin>, String> {
    let resp = client
        .get(format!("{}/api/skin/{uuid}", base_url()))
        .send()
        .await
        .map_err(network_error)?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("Ошибка сервера ({})", resp.status().as_u16()));
    }

    let model = resp
        .headers()
        .get("x-skin-model")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "classic".to_string());

    // UUID лицензии-источника, если скин синхронизируется с Mojang.
    let source = resp
        .headers()
        .get("x-skin-source")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let bytes = resp.bytes().await.map_err(network_error)?;
    let png_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(Some(FetchedSkin {
        png_base64,
        model,
        source,
    }))
}

/// GET `/api/cape/:uuid`. Возвращает `None`, если плащ у аккаунта не задан.
pub async fn get_cape(client: &reqwest::Client, uuid: &str) -> Result<Option<String>, String> {
    let resp = client
        .get(format!("{}/api/cape/{uuid}", base_url()))
        .send()
        .await
        .map_err(network_error)?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("Ошибка сервера ({})", resp.status().as_u16()));
    }

    let bytes = resp.bytes().await.map_err(network_error)?;
    Ok(Some(
        base64::engine::general_purpose::STANDARD.encode(&bytes),
    ))
}

/// POST `/api/skin/import`. Импорт скина+плаща с лицензионного аккаунта.
///
/// `source` — ник Mojang или UUID. `keep_synced` — периодически обновлять
/// скин по этому источнику (UUID лицензии хранится на сервере).
pub async fn import_skin(
    client: &reqwest::Client,
    token: &str,
    uuid: &str,
    source: &str,
    keep_synced: bool,
) -> Result<(), String> {
    let req = SkinImportRequest {
        uuid: uuid.to_string(),
        source: source.to_string(),
        keep_synced,
    };
    let resp = client
        .post(format!("{}/api/skin/import", base_url()))
        .bearer_auth(token)
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;

    if resp.status().is_success() {
        return Ok(());
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось импортировать скин с лицензии".to_string()),
    }
}

/// Ошибка проверки сессии: важно отличать невалидный токен от оффлайна.
#[derive(Debug)]
pub enum SessionError {
    /// 401/403 — токен протух или отозван; локальную сессию нужно очистить.
    Unauthorized(String),
    /// Сеть недоступна / таймаут — можно работать оффлайн с кешем.
    Network(String),
    /// Прочий ответ сервера (5xx и т.п.) — тоже не сбрасываем сессию.
    Other(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized(m) | Self::Network(m) | Self::Other(m) => f.write_str(m),
        }
    }
}

/// GET `/api/session`. Проверяет сохранённый токен и возвращает профиль.
pub async fn session(client: &reqwest::Client, token: &str) -> Result<PlayerProfile, SessionError> {
    let resp = client
        .get(format!("{}/api/session", base_url()))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| SessionError::Network(network_error(e)))?;

    let status = resp.status();
    if status.is_success() {
        return resp
            .json::<SessionResponse>()
            .await
            .map(|s| s.profile)
            .map_err(|e| SessionError::Other(format!("Некорректный ответ сервера: {e}")));
    }

    let message = match resp.json::<ErrorBody>().await {
        Ok(body) => body.error,
        Err(_) => format!("Ошибка сервера ({})", status.as_u16()),
    };

    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        Err(SessionError::Unauthorized(message))
    } else {
        Err(SessionError::Other(message))
    }
}

/// POST `/api/logout`.
pub async fn logout(client: &reqwest::Client, token: &str) -> Result<(), String> {
    let resp = client
        .post(format!("{}/api/logout", base_url()))
        .bearer_auth(token)
        .send()
        .await
        .map_err(network_error)?;

    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("Ошибка сервера ({})", resp.status().as_u16()))
    }
}

pub async fn upload_skin(
    client: &reqwest::Client,
    token: &str,
    uuid: &str,
    png_base64: &str,
    model: protocol::SkinModel,
) -> Result<(), String> {
    let req = SkinUploadRequest {
        uuid: uuid.to_string(),
        png_base64: png_base64.to_string(),
        model,
    };
    let resp = client
        .post(format!("{}/api/skin/upload", base_url()))
        .bearer_auth(token)
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;

    if resp.status().is_success() {
        return Ok(());
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось загрузить скин".to_string()),
    }
}

// ---------- Аккаунт ----------

/// GET `/api/account`. Расширенные сведения об аккаунте владельца.
pub async fn account_info(client: &reqwest::Client, token: &str) -> Result<AccountInfo, String> {
    let resp = client
        .get(format!("{}/api/account", base_url()))
        .bearer_auth(token)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return resp
            .json::<AccountInfo>()
            .await
            .map_err(|e| format!("Некорректный ответ сервера: {e}"));
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось получить данные аккаунта".to_string()),
    }
}

/// POST `/api/account/username`. Смена ника, возвращает обновлённый профиль.
pub async fn change_username(
    client: &reqwest::Client,
    token: &str,
    new_username: &str,
) -> Result<PlayerProfile, String> {
    let req = ChangeUsernameRequest {
        new_username: new_username.to_string(),
    };
    let resp = client
        .post(format!("{}/api/account/username", base_url()))
        .bearer_auth(token)
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return resp
            .json::<PlayerProfile>()
            .await
            .map_err(|e| format!("Некорректный ответ сервера: {e}"));
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось сменить имя".to_string()),
    }
}

/// POST `/api/account/password`. Смена пароля (требует текущий).
pub async fn change_password(
    client: &reqwest::Client,
    token: &str,
    current_password: &str,
    new_password: &str,
) -> Result<(), String> {
    let req = ChangePasswordRequest {
        current_password: current_password.to_string(),
        new_password: new_password.to_string(),
    };
    let resp = client
        .post(format!("{}/api/account/password", base_url()))
        .bearer_auth(token)
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return Ok(());
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось сменить пароль".to_string()),
    }
}

/// POST `/api/account/delete`. Само-удаление аккаунта (требует пароль).
pub async fn delete_account(
    client: &reqwest::Client,
    token: &str,
    password: &str,
) -> Result<(), String> {
    let req = DeleteAccountRequest {
        password: password.to_string(),
    };
    let resp = client
        .post(format!("{}/api/account/delete", base_url()))
        .bearer_auth(token)
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return Ok(());
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось удалить аккаунт".to_string()),
    }
}

/// POST `/api/account/telegram/start`. Запрашивает код привязки Telegram.
pub async fn telegram_link_start(
    client: &reqwest::Client,
    token: &str,
) -> Result<TelegramLinkResponse, String> {
    let resp = client
        .post(format!("{}/api/account/telegram/start", base_url()))
        .bearer_auth(token)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return resp
            .json::<TelegramLinkResponse>()
            .await
            .map_err(|e| format!("Некорректный ответ сервера: {e}"));
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось начать привязку Telegram".to_string()),
    }
}

/// POST `/api/account/telegram/unlink`. Отвязывает Telegram (отключает 2FA);
/// требуется текущий пароль аккаунта.
pub async fn telegram_unlink(
    client: &reqwest::Client,
    token: &str,
    password: &str,
) -> Result<(), String> {
    let resp = client
        .post(format!("{}/api/account/telegram/unlink", base_url()))
        .bearer_auth(token)
        .json(&serde_json::json!({ "password": password }))
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return Ok(());
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось отвязать Telegram".to_string()),
    }
}

/// GET `/api/stats`. Получить статистику игрока (playtime, lastJoinedAt).
pub async fn get_stats(client: &reqwest::Client, token: &str) -> Result<PlayerStats, String> {
    let resp = client
        .get(format!("{}/api/stats", base_url()))
        .bearer_auth(token)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return resp
            .json::<PlayerStats>()
            .await
            .map_err(|e| format!("Некорректный ответ сервера: {e}"));
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось получить статистику".to_string()),
    }
}

/// POST `/api/stats/session`. Записать завершившуюся игровую сессию.
pub async fn record_session(
    client: &reqwest::Client,
    token: &str,
    duration_seconds: i64,
    launched_at: &str,
) -> Result<(), String> {
    let req = RecordSessionRequest {
        duration_seconds,
        launched_at: launched_at.to_string(),
    };
    let resp = client
        .post(format!("{}/api/stats/session", base_url()))
        .bearer_auth(token)
        .json(&req)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return Ok(());
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось записать сессию".to_string()),
    }
}

// Поля — snake_case, как ждёт auth-server (ReportCrashRequest без rename_all).
// Deserialize нужен очереди неотправленных отчётов: лежащий на диске запрос
// переживает перезапуск лаунчера и отправляется после входа.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct ReportCrashRequest {
    pub exit_code: Option<i32>,
    pub log: String,
    pub crash_report: Option<String>,
    pub debug_log: Option<String>,
    pub launcher_log: Option<String>,
    pub mod_report: Option<String>,
    /// Окружение клиента (ОС/арх/версии/память) — контекст для AI-разбора.
    /// Сервер старше этого поля игнорирует его (неизвестные поля отбрасывает).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<serde_json::Value>,
    /// Имена jar'ов из каталога mods/ на момент краша.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mods: Option<Vec<String>>,
    /// JVM-лог нативного краша (hs_err_pid*.log).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jvm_log: Option<String>,
    /// Версия лаунчера на момент краша (для AI-разбора).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launcher_version: Option<String>,
    /// SHA-1 кешированного манифеста сборки — какая именно сборка крашнулась.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_sha: Option<String>,
    /// Выборы игрока: опциональные моды в формате «имя: вкл/выкл».
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_choices: Option<Vec<String>>,
}

/// Ответ `/api/report-crash`: id записи журнала (для опроса AI-разбора)
/// и включён ли анализ на сервере. `ai_enabled == false` — лаунчер не
/// тратит время на опрос.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportCrashResponse {
    pub report_id: i64,
    #[serde(default)]
    pub ai_enabled: bool,
}

/// Отказ отправки отчёта о краше.
///
/// Повторяется всё, что зависит от времени: сеть, 5xx, 429 и 401. Протухшая
/// сессия (401) — не «навсегда»: лаунчер держит токен с момента запуска игры,
/// а истёк он мог ещё внутри сессии, и следующий вход даёт новый. Поэтому
/// 401 обязан попадать в очередь, а не выбрасываться.
///
/// Постоянные отказы — 400/403/413: тело или права отвергнуты по существу,
/// повтор только забьёт очередь.
pub enum ReportCrashError {
    /// Нет связи, таймаут, 5xx, 429, 401 — отчёт имеет смысл повторить позже.
    Retryable(String),
    /// Сервер отверг запрос по существу (400/403/413) — повтор не поможет.
    Permanent(String),
}

impl std::fmt::Display for ReportCrashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Retryable(m) | Self::Permanent(m) => f.write_str(m),
        }
    }
}

pub async fn report_crash(
    client: &reqwest::Client,
    token: &str,
    req: &ReportCrashRequest,
) -> Result<Option<ReportCrashResponse>, ReportCrashError> {
    let resp = client
        .post(format!("{}/api/report-crash", base_url()))
        .bearer_auth(token)
        .json(&req)
        .send()
        .await
        .map_err(|e| ReportCrashError::Retryable(network_error(e)))?;
    let status = resp.status();
    if status.is_success() {
        // Сервер старше reportId отвечает пустым 200 — это не ошибка.
        return Ok(resp.json::<ReportCrashResponse>().await.ok());
    }
    let message = match resp.json::<ErrorBody>().await {
        Ok(body) => body.error,
        Err(_) => format!("Не удалось отправить отчет о краше ({status})"),
    };
    // 429/408/401 — «попробуй позже»: 401 значит протухший токен, а новый
    // появится при следующем входе. Остальные 4xx окончательны.
    let retryable = status.is_server_error()
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status == reqwest::StatusCode::REQUEST_TIMEOUT
        || status == reqwest::StatusCode::UNAUTHORIZED;
    if retryable {
        Err(ReportCrashError::Retryable(message))
    } else {
        Err(ReportCrashError::Permanent(message))
    }
}

/// Статус AI-разбора краша по id записи журнала.
#[derive(serde::Deserialize, Clone)]
pub struct CrashAnalysis {
    /// `pending` / `done` / `failed`; null — сервер ещё не взялся.
    pub status: Option<String>,
    /// Вердикт `{summary, cause, suggestion, severity}` или `{error}`.
    pub analysis: Option<serde_json::Value>,
}

/// Запись истории крашей игрока (без полных логов — список лёгкий).
#[derive(serde::Deserialize, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashHistoryEntry {
    pub id: i64,
    pub recorded_at: String,
    pub summary: String,
    /// `done` / `failed` / null — разбор ещё не готов.
    pub ai_status: Option<String>,
    pub ai_analysis: Option<serde_json::Value>,
}

pub async fn fetch_crash_history(
    client: &reqwest::Client,
    token: &str,
) -> Result<Vec<CrashHistoryEntry>, String> {
    let resp = client
        .get(format!("{}/api/crash-history", base_url()))
        .bearer_auth(token)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return resp
            .json::<Vec<CrashHistoryEntry>>()
            .await
            .map_err(|e| format!("Не удалось разобрать ответ сервера: {e}"));
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось получить историю крашей".to_string()),
    }
}

pub async fn fetch_crash_analysis(
    client: &reqwest::Client,
    token: &str,
    report_id: i64,
) -> Result<CrashAnalysis, String> {
    let resp = client
        .get(format!("{}/api/crash-analysis/{report_id}", base_url()))
        .bearer_auth(token)
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return resp
            .json::<CrashAnalysis>()
            .await
            .map_err(|e| format!("Не удалось разобрать ответ сервера: {e}"));
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось получить AI-разбор краша".to_string()),
    }
}

pub async fn mark_news_seen(
    client: &reqwest::Client,
    token: &str,
    seen_at: &str,
) -> Result<PlayerProfile, String> {
    let resp = client
        .post(format!("{}/api/news/seen", base_url()))
        .bearer_auth(token)
        .json(&serde_json::json!({ "seenAt": seen_at }))
        .send()
        .await
        .map_err(network_error)?;
    if resp.status().is_success() {
        return resp
            .json::<PlayerProfile>()
            .await
            .map_err(|e| format!("ошибка разбора ответа: {e}"));
    }
    match resp.json::<ErrorBody>().await {
        Ok(body) => Err(body.error),
        Err(_) => Err("Не удалось отметить новости прочитанными".to_string()),
    }
}

#[cfg(test)]
mod report_crash_error_tests {
    use reqwest::StatusCode;

    /// Зеркалит условие в `report_crash`: повторяем только временные отказы.
    fn retryable(status: StatusCode) -> bool {
        status.is_server_error()
            || status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::REQUEST_TIMEOUT
            || status == StatusCode::UNAUTHORIZED
    }

    #[test]
    fn transient_statuses_are_retryable() {
        for s in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::REQUEST_TIMEOUT,
        ] {
            assert!(retryable(s), "{s} должен ретраиться");
        }
    }

    #[test]
    fn stale_session_is_retryable() {
        // Ровно сценарий из 59aba55d: пароль сменили во время игры, токен
        // отозван — отчёт должен ждать следующего входа, а не сгорать.
        assert!(retryable(StatusCode::UNAUTHORIZED));
    }

    #[test]
    fn rejected_bodies_are_permanent() {
        for s in [
            StatusCode::BAD_REQUEST,
            StatusCode::FORBIDDEN,
            StatusCode::PAYLOAD_TOO_LARGE,
        ] {
            assert!(!retryable(s), "{s} не должен ретраиться");
        }
    }
}

#[cfg(test)]
mod external_policy_cache_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn temp_dir() -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "stardust-policy-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_cache(path: &Path, saved_at: u64, purge: bool) {
        let cached = CachedExternalPolicy {
            saved_at,
            policy: ExternalPolicy {
                purge_external: purge,
                ..Default::default()
            },
        };
        std::fs::write(path, serde_json::to_vec(&cached).unwrap()).unwrap();
    }

    #[test]
    fn external_policy_deserializes_full_server_response() {
        let policy: ExternalPolicy = serde_json::from_str(
            r#"{"purgeExternal":true,"allowlist":[{"id":1,"modId":"sodium","jarName":"sodium.jar","sha256":"aa","createdAt":"2026-01-01"}],"blockRules":[{"id":2,"sha256":"bb","nameSubstring":null,"createdAt":"2026-01-01"}]}"#,
        )
        .unwrap();
        assert!(policy.purge_external);
        assert_eq!(policy.allowlist.len(), 1);
        assert_eq!(policy.block_rules.len(), 1);
    }

    #[test]
    fn external_policy_cache_path_is_per_account_and_sanitized() {
        let dir = Path::new("/data");
        assert_eq!(
            external_policy_cache_path(dir, "abc-123"),
            dir.join("cached-external-policy-abc-123.json")
        );
        let evil = external_policy_cache_path(dir, "../../etc/passwd");
        assert_eq!(
            evil,
            dir.join("cached-external-policy-etcpasswd.json")
        );
        assert!(!evil.to_string_lossy().contains(".."));
    }

    #[test]
    fn cached_policy_expires_after_ttl() {
        let dir = temp_dir();
        let path = dir.join("policy.json");
        write_cache(&path, 1_000, true);
        assert!(read_cached_policy(&path, 1_060).purge_external);
        assert!(
            read_cached_policy(&path, 1_000 + EXTERNAL_POLICY_CACHE_TTL_SECS).purge_external
        );
        assert!(
            !read_cached_policy(&path, 1_000 + EXTERNAL_POLICY_CACHE_TTL_SECS + 1)
                .purge_external
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_policy_ignores_legacy_and_missing_cache() {
        let dir = temp_dir();
        let path = dir.join("policy.json");
        assert!(!read_cached_policy(&path, 0).purge_external);
        std::fs::write(&path, br#"{"purgeExternal":true}"#).unwrap();
        assert!(!read_cached_policy(&path, 0).purge_external);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
