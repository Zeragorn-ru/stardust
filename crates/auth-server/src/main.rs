//! auth-server: регистрация, логин и скины для лаунчера.
//!
//! Шаг 1 дорожной карты. Эндпоинты, нужные лаунчеру прямо сейчас:
//!
//! - `POST /api/register` — `{username, password}` → профиль `{id, name}`
//!   (UUID `id` генерируется строго случайно на сервере).
//! - `POST /api/login` — `{username, password}` → профиль.
//! - `POST /api/skin/import` — импорт скина с лицензии Mojang по нику/UUID.
//! - `GET  /api/skin/:uuid` — отдаёт сохранённый PNG-скин.
//! - `GET  /api/profile/:uuid` — профиль по UUID.
//! - `GET  /health` — проверка живости.
//!
//! Yggdrasil-эндпоинты для authlib-injector (тот же процесс/контейнер):
//!
//! - `GET  /` — метаданные API (skinDomains, signaturePublickey).
//! - `POST /authserver/{authenticate,refresh,validate,invalidate}` — токены.
//! - `POST /sessionserver/session/minecraft/join` — регистрация входа.
//! - `POST /minecraftservices/player/certificates` — ключи профиля для
//!   подписанного чата (опционально, `AUTH_ENABLE_PROFILE_KEY=true`).
//! - `GET  /sessionserver/session/minecraft/hasJoined` — проверка сервером.
//! - `GET  /sessionserver/session/minecraft/profile/:uuid` — профиль с текстурами.
//! - `POST /api/profiles/minecraft` — пакетный поиск профилей по имени.
//! - `GET  /textures/:hash` — отдаёт PNG-текстуру по её SHA-256.

mod mojang;
mod yggdrasil;

use std::sync::Arc;
use std::time::Duration;


use axum::{
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, FromRequest, Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::map_response,
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower_http::cors::CorsLayer;

use protocol::{
    AccountInfo, AuthResponse, ChallengeStatus, ChallengeStatusRequest, ChangePasswordRequest,
    ChangeUsernameRequest, Credentials, DeleteAccountRequest, LoginResult, PasswordResetConfirm,
    PasswordResetRequest, PasswordlessLoginRequest, PlayerProfile, PlayerStats, RecordSessionRequest,
    SessionResponse, SkinImportRequest, SkinModel, SkinUploadRequest, TelegramLinkResponse,
    TwoFactorRequest,
};

use crate::yggdrasil::Keys;
use store::{
    Account, ChallengeOutcome, Store, StoreError, StoredSkin, CHALLENGE_LOGIN_2FA,
    CHALLENGE_PASSWORDLESS, CHALLENGE_PASSWORD_RESET, SETTING_TELEGRAM_USERNAME,
    constant_time_eq,
};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

/// Общее состояние сервера.
struct AppState {
    store: Store,
    http: reqwest::Client,
    /// Ключ подписи профилей Yggdrasil.
    keys: Keys,
    /// Публичный базовый URL (без завершающего слэша), под которым
    /// сервер виден игре. Из него строятся URL текстур и skinDomains.
    public_url: String,
    /// Разрешить выдачу ключей для подписанного чата.
    profile_key_enabled: bool,
    xaero_rate: std::sync::Mutex<XaeroRate>,
    xaero_uploads: tokio::sync::Semaphore,
}

type Shared = Arc<AppState>;

/// Период фонового обновления импортированных скинов.
const SKIN_REFRESH_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60); // 6 часов

#[tokio::main]
async fn main() {
    let log_dir = std::env::var("LOG_DIR").unwrap_or_else(|_| "logs".into());
    // rolling::daily паникует при незаписываемом каталоге (expect внутри
    // конструктора). Builder возвращает Err — тогда логируем только в stdout:
    // старт важнее файловых логов (как в лаунчере, см. его lib.rs).
    let stdout_layer = tracing_subscriber::fmt::layer().with_writer(std::io::stdout);
    let file_layer = tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("auth-server.log")
        .max_log_files(7)
        .build(&log_dir)
        .map(|appender| {
            let (non_blocking, _guard) = tracing_appender::non_blocking(appender);
            // Guard должен жить весь процесс, иначе хвост логов теряется.
            std::mem::forget(_guard);
            tracing_subscriber::fmt::layer().with_writer(non_blocking)
        });

    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "auth_server=info,tower_http=warn".into());

    use tracing_subscriber::prelude::*;
    match file_layer {
        Ok(file_layer) => {
            tracing_subscriber::registry()
                .with(env_filter)
                .with(stdout_layer)
                .with(file_layer)
                .init();
        }
        Err(_) => {
            tracing_subscriber::registry()
                .with(env_filter)
                .with(stdout_layer)
                .init();
        }
    }

    let http = reqwest::Client::builder()
        .user_agent("launcher-auth-server/0.1")
        // Общий таймаут: без него один зависший (не оборванный) ответ
        // sessionserver/хоста текстур подвешивал skin_import навечно и
        // стопорил фоновый skin_refresh_loop — он ходит по аккаунтам
        // последовательно в одном цикле.
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("failed to build http client");

    // Публичный URL для текстур и skinDomains. Должен быть доступен игре.
    let public_url = std::env::var("AUTH_PUBLIC_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:8080".to_string());
    let profile_key_enabled = std::env::var("AUTH_ENABLE_PROFILE_KEY")
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
        .unwrap_or(false);

    // Ключ подписи профилей персистится, чтобы не меняться между перезапусками.
    // Fail hard при битом/нечитаемом ключе: тихая ротация протухляла все подписи.
    let key_path = std::env::var("AUTH_KEY_PATH").unwrap_or_else(|_| "yggdrasil_key.pem".into());
    let keys = Keys::load_or_generate(std::path::Path::new(&key_path))
        .unwrap_or_else(|e| panic!("ключ подписи Yggdrasil: {e}"));

    // PostgreSQL через общий фасад `store`.
    let database_url = std::env::var("DATABASE_URL")
        .expect("переменная окружения DATABASE_URL обязательна (строка подключения PostgreSQL)");
    let store = Store::connect(&database_url)
        .await
        .unwrap_or_else(|e| panic!("не удалось подключиться к БД: {e:?}"));
    tracing::info!("хранилище: PostgreSQL");

    let state = Arc::new(AppState {
        store,
        http,
        keys,
        public_url,
        profile_key_enabled,
        xaero_rate: std::sync::Mutex::new(XaeroRate::default()),
        xaero_uploads: tokio::sync::Semaphore::new(XAERO_SYNC_MAX_UPLOADS),
    });

    // Фоновое обновление скинов, импортированных с лицензии.
    tokio::spawn(skin_refresh_loop(state.clone()));
    // Фоновое обновление времени игры из Minecraft stats по SFTP.
    tokio::spawn(playtime_refresh_loop(state.clone()));
    // Периодическая чистка протухших сессий (validate_session их не пускает,
    // но строки копились бы бесконечно).
    tokio::spawn(session_cleanup_loop(state.clone()));
    tokio::spawn(external_sample_cleanup_loop(state.clone()));

    let app = Router::new()
        .route("/health", get(health))
        .route("/api/register", post(register))
        .route("/api/login", post(login))
        .route("/api/login/2fa", post(login_2fa))
        .route("/api/login/2fa/status", post(login_2fa_status))
        .route("/api/login/passwordless", post(login_passwordless))
        .route(
            "/api/login/passwordless/status",
            post(login_passwordless_status),
        )
        .route("/api/password/reset", post(password_reset_start))
        .route("/api/password/reset/status", post(password_reset_status))
        .route("/api/password/reset/confirm", post(password_reset_confirm))
        .route("/api/logout", post(logout))
        .route("/api/session", get(session))
        .route("/api/account", get(account_me))
        .route("/api/external-policy", get(external_policy))
        .route("/api/account/username", post(change_username))
        .route("/api/account/password", post(change_password))
        .route("/api/account/delete", post(delete_account))
        .route("/api/account/telegram/start", post(telegram_link_start))
        .route("/api/account/telegram/unlink", post(telegram_unlink))
        .route("/api/me/customization", get(me_customization))
        .route("/api/me/active", put(me_set_active))
        .route("/api/profile/:uuid", get(profile))
        .route("/api/skin/import", post(skin_import))
        .route("/api/skin/upload", post(skin_upload))
        .route("/api/skin/:uuid", get(skin))
        .route("/api/cape/:uuid", get(cape))
        .route("/api/stats", get(stats_get))
        .route("/api/stats/session", post(stats_record_session))
        .route("/api/client-telemetry", post(client_telemetry))
        .route("/api/coins", get(coins_get))
        .route("/api/report-crash", post(report_crash))
        .route("/api/crash-analysis/:id", get(crash_analysis))
        .route("/api/crash-history", get(crash_history))
        .route("/api/server/report-crash", post(report_server_crash))
        .route("/api/news/seen", post(update_news_seen))
        // --- Yggdrasil / authlib-injector ---
        .route("/", get(ygg_meta))
        .route("/authserver/authenticate", post(ygg_authenticate))
        .route("/authserver/refresh", post(ygg_refresh))
        .route("/authserver/validate", post(ygg_validate))
        .route("/authserver/invalidate", post(ygg_invalidate))
        .route("/sessionserver/session/minecraft/join", post(ygg_join))
        .route(
            "/minecraftservices/player/certificates",
            post(ygg_profile_key),
        )
        .route(
            "/sessionserver/session/minecraft/hasJoined",
            get(ygg_has_joined),
        )
        .route(
            "/sessionserver/session/minecraft/profile/:uuid",
            get(ygg_profile),
        )
        .route("/api/profiles/minecraft", post(ygg_profiles_by_name))
        .route("/api/server/customization", get(server_customization))
        .route("/api/server/telemetry", post(server_telemetry))
        .route("/api/server/maintenance", get(server_maintenance))
        .route("/textures/:hash", get(texture))
        .with_state(state.clone())
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(cors_layer());

    // Отчёт о сторонних файлах несёт base64-образцы — ему нужен свой лимит
    // тела, поэтому роут живёт отдельным подроутером.
    let external_report = Router::new()
        .route("/api/report-external-mods", post(report_external_mods))
        .with_state(state.clone())
        .layer(DefaultBodyLimit::max(EXTERNAL_REPORT_BODY_BYTES));
    let app = app.merge(external_report);

    // Лимит тела и запрет кэширования действуют только на Xaero.
    let xaero_sync = Router::new()
        .route("/api/xaero-sync/manifest", get(xaero_sync_manifest))
        .route(
            "/api/xaero-sync/files/:sha256",
            put(xaero_sync_put_file).get(xaero_sync_get_file),
        )
        .with_state(state.clone())
        .layer(DefaultBodyLimit::max(protocol::XAERO_SYNC_MAX_FILE_BYTES))
        .layer(map_response(xaero_no_store));
    let app = app.merge(xaero_sync);

    let addr = std::env::var("AUTH_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("не удалось привязаться к {addr}: {e}"));
    tracing::info!("auth-server слушает на http://{addr}");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .expect("ошибка сервера");
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("получен сигнал остановки, завершаюсь");
}

/// Единый тип ошибки HTTP-слоя.
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        #[derive(Serialize)]
        struct Body {
            error: String,
        }
        (
            self.status,
            Json(Body {
                error: self.message,
            }),
        )
            .into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NameTaken => ApiError::new(StatusCode::CONFLICT, "Это имя уже занято"),
            StoreError::NotFound => ApiError::new(StatusCode::NOT_FOUND, "Аккаунт не найден"),
            StoreError::BadPassword => {
                ApiError::new(StatusCode::UNAUTHORIZED, "Неверный логин или пароль")
            }
            StoreError::TooMany => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Слишком часто. Подождите немного и попробуйте снова",
            ),
            StoreError::Quota => ApiError::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "Превышен лимит хранения",
            ),
            StoreError::Backend(msg) => {
                tracing::error!("ошибка хранилища: {msg}");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Внутренняя ошибка сервера",
                )
            }
        }
    }
}

async fn health() -> &'static str {
    "ok"
}

/// Лимит чувствительных auth-эндпоинтов: 5 запросов / 60 с на IP.
const AUTH_RATE_MAX: usize = 5;
const AUTH_RATE_WINDOW_SECS: u64 = 60;

/// Лимит тела запроса. Дефолтный лимит axum (2 МБ) режет crash-репорты
/// лаунчера: до четырёх текстовых полей по 900 КБ плюс JSON-экранирование.
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024; // 8 МБ

// Отчёт о сторонних файлах несёт до 32 образцов в base64 (лимит лаунчера —
// 16 МБ сырых байтов ≈ 22 МБ base64 + метаданные). Лимит применяется только
// к этому роуту (см. route layer в main()).
const EXTERNAL_REPORT_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Максимальная длина пароля. Argon2 хеширует всё, что дали: без потолка
/// мегабайтный «пароль» из запроса ложится в CPU на каждом логине. 512 байт
/// заведомо хватает любому реальному паролю.
const MAX_PASSWORD_BYTES: usize = 512;

/// Проверяет длину нового пароля. Минимум 6 символов, максимум — потолок
/// хеширования; оба сообщения одинаковы на всех эндпоинтах смены пароля.
fn validate_new_password(password: &str) -> Result<(), ApiError> {
    if password.len() < 6 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Пароль: минимум 6 символов",
        ));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Пароль слишком длинный",
        ));
    }
    Ok(())
}

/// CORS для браузерных клиентов. Раньше стоял `CorsLayer::permissive()`:
/// любой сайт мог звать auth API из браузера пользователя и читать ответ
/// (включая логин/регистрацию и публичные `?players=`-запросы). Теперь
/// origins задаются явно через `CORS_ALLOWED_ORIGINS` (через запятую), как
/// у admin-server. Пусто — cross-origin запрещён вовсе (same-origin работает
/// без CORS-заголовков). Лаунчер и мод ходят из нативных клиентов, CORS их
/// не касается.
fn cors_layer() -> CorsLayer {
    let origins = std::env::var("CORS_ALLOWED_ORIGINS")
        .ok()
        .map(|s| {
            s.split(',')
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    match origins {
        Some(origins) => {
            tracing::info!("CORS: разрешённые origins: {:?}", origins);
            let origins = origins
                .iter()
                .filter_map(|origin| origin.parse().ok())
                .collect::<Vec<_>>();
            CorsLayer::new().allow_origin(origins)
        }
        None => {
            tracing::warn!(
                "CORS: CORS_ALLOWED_ORIGINS не заданы — cross-origin запросы запрещены (same-origin работает)"
            );
            CorsLayer::new()
        }
    }
}

fn rate_limited(state: &Shared, ip: std::net::IpAddr) -> Result<(), ApiError> {
    if state
        .store
        .check_rate_limit(ip, AUTH_RATE_MAX, AUTH_RATE_WINDOW_SECS)
    {
        Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Слишком много попыток. Подождите немного и попробуйте снова",
        ))
    } else {
        Ok(())
    }
}

/// Правила ника как в Minecraft: 3–16 символов, латиница/цифры/подчёркивание.
/// Ник уходит в Yggdrasil и на MC-сервер — прочие символы там ломаются.
/// Возвращает локализованную ошибку для ответа 400.
fn validate_username(username: &str) -> Result<(), ApiError> {
    let len = username.chars().count();
    if !(3..=16).contains(&len) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Имя игрока: от 3 до 16 символов",
        ));
    }
    if !username
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Имя игрока: только латинские буквы, цифры и _",
        ));
    }
    Ok(())
}

async fn register(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(creds): Json<Credentials>,
) -> Result<Json<AuthResponse>, ApiError> {
    rate_limited(&state, get_client_ip(&headers, addr))?;
    let username = creds.username.trim();
    validate_username(username)?;
    validate_new_password(&creds.password)?;
    let profile = state.store.register(username, &creds.password).await?;
    let token = state.store.create_session(&profile.id).await?;

    // Уведомляем админов о новой регистрации (через outbox; если бот не
    // настроен — сообщения просто полежат в очереди). Ошибка не должна
    // ломать регистрацию, поэтому только логируем.
    if let Err(e) = state
        .store
        .notify_admins(&format!("Новая регистрация: «{}»", profile.name))
        .await
    {
        tracing::warn!(?e, "не удалось поставить уведомление о регистрации");
    }

    Ok(Json(AuthResponse { profile, token }))
}

async fn login(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(creds): Json<Credentials>,
) -> Result<Json<LoginResult>, ApiError> {
    let ip = get_client_ip(&headers, addr);
    rate_limited(&state, ip)?;
    // Единый ответ при NotFound и BadPassword — без enumeration аккаунтов.
    let invalid = || ApiError::new(StatusCode::UNAUTHORIZED, "Неверный логин или пароль");
    let profile = state
        .store
        .login(creds.username.trim(), &creds.password)
        .await
        .map_err(|e| match e {
            StoreError::NotFound | StoreError::BadPassword => invalid(),
            other => other.into(),
        })?;
    // Если у аккаунта привязан Telegram — требуем второй фактор: генерируем
    // код, кладём его в outbox на доставку ботом и возвращаем challenge.
    // start_2fa возвращает None, если Telegram не привязан (2FA неприменима).
    let client_ip = ip.to_string();
    match state.store.start_2fa(&profile.id, Some(&client_ip)).await? {
        Some(challenge) => Ok(Json(LoginResult::TwoFactorRequired {
            challenge,
            hint: Some("Подтвердите вход в Telegram или введите код".to_string()),
            button_approval: true,
        })),
        None => {
            let token = state.store.create_session(&profile.id).await?;
            Ok(Json(LoginResult::Ok(AuthResponse { profile, token })))
        }
    }
}

/// Подтверждение второго фактора: проверяем код по `challenge` и выдаём сессию.
async fn login_2fa(
    State(state): State<Shared>,
    Json(req): Json<TwoFactorRequest>,
) -> Result<Json<AuthResponse>, ApiError> {
    let uuid = state
        .store
        .verify_2fa(&req.challenge, &req.code)
        .await
        .map_err(|e| match e {
            StoreError::BadPassword => ApiError::new(StatusCode::UNAUTHORIZED, "Неверный код"),
            StoreError::NotFound => {
                ApiError::new(StatusCode::UNAUTHORIZED, "Код истёк, войдите заново")
            }
            other => other.into(),
        })?;
    let account = state
        .store
        .find_by_uuid(&uuid)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Аккаунт не найден"))?;
    let token = state.store.create_session(&uuid).await?;
    Ok(Json(AuthResponse {
        profile: account.profile(),
        token,
    }))
}

/// Опрос статуса 2FA при подтверждении кнопкой «Это я» в Telegram. Лаунчер
/// периодически опрашивает этот эндпоинт после `TwoFactorRequired`. При
/// подтверждении выдаёт сессию; при отклонении/истечении просит начать заново.
async fn login_2fa_status(
    State(state): State<Shared>,
    Json(req): Json<ChallengeStatusRequest>,
) -> Result<Json<ChallengeStatus>, ApiError> {
    Ok(Json(
        challenge_login_status(&state, &req.challenge, CHALLENGE_LOGIN_2FA).await?,
    ))
}

/// Опрос статуса входа без пароля. Аналогичен `login_2fa_status`, но проверяет
/// назначение `passwordless`.
async fn login_passwordless_status(
    State(state): State<Shared>,
    Json(req): Json<ChallengeStatusRequest>,
) -> Result<Json<ChallengeStatus>, ApiError> {
    Ok(Json(
        challenge_login_status(&state, &req.challenge, CHALLENGE_PASSWORDLESS).await?,
    ))
}

/// Вход без пароля: по нику. Если у аккаунта привязан Telegram — отправляет
/// запрос с кнопкой подтверждения и возвращает `TwoFactorRequired`. Лаунчер
/// затем опрашивает `/api/login/2fa/status`.
///
/// Намеренно не раскрываем, существует ли аккаунт и привязан ли у него
/// Telegram: при отсутствии любого из условий возвращаем единый отказ.
async fn login_passwordless(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(req): Json<PasswordlessLoginRequest>,
) -> Result<Json<LoginResult>, ApiError> {
    let unavailable = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Вход без пароля недоступен для этого аккаунта",
        )
    };
    // Иначе любой IP мог бы пуш-бомбить все Telegram-аккаунты каждые 30 с
    // (кулдаун есть только per-account).
    rate_limited(&state, get_client_ip(&headers, addr))?;
    let uuid = state
        .store
        .uuid_for_telegram_login(req.username.trim())
        .await?
        .ok_or_else(unavailable)?;
    let client_ip = get_client_ip(&headers, addr).to_string();
    let challenge = state
        .store
        .start_challenge(&uuid, CHALLENGE_PASSWORDLESS, Some(&client_ip))
        .await?
        .ok_or_else(unavailable)?;
    Ok(Json(LoginResult::TwoFactorRequired {
        challenge,
        hint: Some("Подтвердите вход в Telegram".to_string()),
        button_approval: true,
    }))
}

/// Начинает сброс пароля: по нику аккаунта с привязанным Telegram. Шлёт запрос
/// с кнопкой подтверждения и возвращает challenge.
async fn password_reset_start(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(req): Json<PasswordResetRequest>,
) -> Result<Json<LoginResult>, ApiError> {
    let unavailable = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Сброс пароля недоступен для этого аккаунта",
        )
    };
    // Как и passwordless: защита от пуш-бомбинга произвольных ников.
    rate_limited(&state, get_client_ip(&headers, addr))?;
    let uuid = state
        .store
        .uuid_for_telegram_login(req.username.trim())
        .await?
        .ok_or_else(unavailable)?;
    let client_ip = get_client_ip(&headers, addr).to_string();
    let challenge = state
        .store
        .start_challenge(&uuid, CHALLENGE_PASSWORD_RESET, Some(&client_ip))
        .await?
        .ok_or_else(unavailable)?;
    Ok(Json(LoginResult::TwoFactorRequired {
        challenge,
        hint: Some("Введите код подтверждения из Telegram".to_string()),
        button_approval: false,
    }))
}

/// Опрос статуса сброса пароля. При подтверждении возвращает `Approved` БЕЗ
/// сессии (`auth: None`) — пароль ещё не сменён, лаунчер должен вызвать
/// `/api/password/reset/confirm` с новым паролем. Запись challenge при этом не
/// удаляется (нужна для confirm), поэтому используем `peek_challenge`.
async fn password_reset_status(
    State(state): State<Shared>,
    Json(req): Json<ChallengeStatusRequest>,
) -> Result<Json<ChallengeStatus>, ApiError> {
    let status = match state
        .store
        .peek_challenge(&req.challenge, Some(CHALLENGE_PASSWORD_RESET))
        .await?
    {
        ChallengeOutcome::Pending => ChallengeStatus::Pending,
        ChallengeOutcome::Approved(_) => ChallengeStatus::Approved { auth: None },
        ChallengeOutcome::Denied => ChallengeStatus::Denied,
        ChallengeOutcome::Expired | ChallengeOutcome::NotFound => ChallengeStatus::Expired,
    };
    Ok(Json(status))
}

/// Завершает сброс пароля: проверяет, что challenge подтверждён кнопкой, и
/// устанавливает новый пароль. Challenge затем уничтожается (одноразовость),
/// а все активные сессии аккаунта аннулируются.
async fn password_reset_confirm(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(req): Json<PasswordResetConfirm>,
) -> Result<StatusCode, ApiError> {
    let ip = get_client_ip(&headers, addr);
    rate_limited(&state, ip)?;
    validate_new_password(&req.new_password)?;
    let client_ip = ip.to_string();
    let uuid = state
        .store
        .verify_reset_challenge(&req.challenge, &req.code, &client_ip)
        .await
        .map_err(|e| match e {
            StoreError::NotFound => ApiError::new(
                StatusCode::UNAUTHORIZED,
                "Запрос не подтверждён, не совпадает IP или истёк, начните заново",
            ),
            StoreError::BadPassword => {
                ApiError::new(StatusCode::BAD_REQUEST, "Неверный код подтверждения")
            }
            other => other.into(),
        })?;
    // set_password уже сбрасывает сессии аккаунта.
    state.store.set_password(&uuid, &req.new_password).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Общая логика опроса для сценариев входа (2FA и passwordless): при
/// подтверждении выдаёт сессию.
async fn challenge_login_status(
    state: &Shared,
    challenge: &str,
    purpose: &str,
) -> Result<ChallengeStatus, ApiError> {
    match state.store.poll_challenge(challenge, Some(purpose)).await? {
        ChallengeOutcome::Pending => Ok(ChallengeStatus::Pending),
        ChallengeOutcome::Approved(uuid) => {
            let account = state
                .store
                .find_by_uuid(&uuid)
                .await
                .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Аккаунт не найден"))?;
            let token = state.store.create_session(&uuid).await?;
            Ok(ChallengeStatus::Approved {
                auth: Some(AuthResponse {
                    profile: account.profile(),
                    token,
                }),
            })
        }
        ChallengeOutcome::Denied => Ok(ChallengeStatus::Denied),
        ChallengeOutcome::Expired | ChallengeOutcome::NotFound => Ok(ChallengeStatus::Expired),
    }
}

async fn logout(State(state): State<Shared>, headers: HeaderMap) -> Result<StatusCode, ApiError> {
    let token = bearer_token(&headers)?;
    state.store.destroy_session(&token).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn session(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<SessionResponse>, ApiError> {
    let token = bearer_token(&headers)?;
    let uuid = state
        .store
        .validate_session(&token)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Сессия недействительна"))?;
    let account = state
        .store
        .find_by_uuid(&uuid)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Аккаунт сессии не найден"))?;
    Ok(Json(SessionResponse {
        profile: account.profile(),
    }))
}

async fn profile(
    State(state): State<Shared>,
    Path(uuid): Path<String>,
) -> Result<Json<PlayerProfile>, ApiError> {
    let account = state
        .store
        .find_by_uuid(&uuid)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Аккаунт не найден"))?;
    Ok(Json(account.profile()))
}

/// IP для rate-limit и привязки challenge. Заголовки `X-Forwarded-For` /
/// `X-Real-IP` учитываются только при `TRUST_PROXY=1|true`; иначе — `ConnectInfo`.
///
/// Из `X-Forwarded-For` берём ПОСЛЕДНИЙ элемент: nginx с
/// `$proxy_add_x_forwarded_for` дописывает реальный адрес в конец, а элементы
/// слева клиент мог подделать сам (первый элемент = спуф, обход rate-limit).
fn get_client_ip(headers: &HeaderMap, addr: std::net::SocketAddr) -> std::net::IpAddr {
    let trust_proxy = std::env::var("TRUST_PROXY")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if trust_proxy {
        if let Some(forwarded_for) = headers.get("x-forwarded-for") {
            if let Ok(val) = forwarded_for.to_str() {
                if let Some(last_ip) = val.split(',').next_back() {
                    if let Ok(ip) = last_ip.trim().parse::<std::net::IpAddr>() {
                        return ip;
                    }
                }
            }
        }
        if let Some(real_ip) = headers.get("x-real-ip") {
            if let Ok(val) = real_ip.to_str() {
                if let Ok(ip) = val.trim().parse::<std::net::IpAddr>() {
                    return ip;
                }
            }
        }
    }
    addr.ip()
}

/// Разрешает беарер-сессию в аккаунт владельца.
async fn current_account(state: &Shared, headers: &HeaderMap) -> Result<Account, ApiError> {
    let token = bearer_token(headers)?;
    let uuid = state
        .store
        .validate_session(&token)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Сессия недействительна"))?;
    state
        .store
        .find_by_uuid(&uuid)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Аккаунт сессии не найден"))
}

/// Сведения об аккаунте владельца для вкладки «Аккаунт».
async fn account_me(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<AccountInfo>, ApiError> {
    let account = current_account(&state, &headers).await?;
    let profile = account.profile();
    let ban = profile.ban.clone();
    Ok(Json(AccountInfo {
        profile,
        telegram_linked: account.has_telegram(),
        is_admin: account.is_admin(),
        ban,
    }))
}

/// Полная политика сторонних файлов для лаунчера: общий allowlist и
/// block rules плюс per-player запрет («непослушные игроки»). Запрашивается
/// по сессии игрока, чтобы сервер сам решил, что применить, а клиент не
/// склеивал ответы из разных источников.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ExternalPolicyResponse {
    allowlist: Vec<protocol::ExternalModAllowlistEntry>,
    block_rules: Vec<protocol::ExternalModBlockRule>,
    purge_external: bool,
}

async fn external_policy(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<ExternalPolicyResponse>, ApiError> {
    let account = current_account(&state, &headers).await?;
    let policy = state
        .store
        .external_mod_policy()
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let purge_external = state
        .store
        .external_purge_for(&account.uuid)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(ExternalPolicyResponse {
        allowlist: policy.allowlist,
        block_rules: policy.block_rules,
        purge_external,
    }))
}

/// Смена ника владельца сессии.
async fn change_username(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<ChangeUsernameRequest>,
) -> Result<Json<PlayerProfile>, ApiError> {
    let account = current_account(&state, &headers).await?;
    let new_name = req.new_username.trim();
    validate_username(new_name)?;
    let profile = state.store.rename(&account.uuid, new_name).await?;
    Ok(Json(profile))
}

/// Смена пароля владельца сессии (с проверкой текущего).
async fn change_password(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<ChangePasswordRequest>,
) -> Result<StatusCode, ApiError> {
    let account = current_account(&state, &headers).await?;
    validate_new_password(&req.new_password)?;
    state
        .store
        .change_password(&account.uuid, &req.current_password, &req.new_password)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Само-удаление аккаунта владельцем сессии (с подтверждением пароля).
async fn delete_account(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<DeleteAccountRequest>,
) -> Result<StatusCode, ApiError> {
    let account = current_account(&state, &headers).await?;
    state
        .store
        .delete_account_with_password(&account.uuid, &req.password)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Начинает привязку Telegram: генерирует одноразовый код для `/start <code>`
/// и возвращает его вместе с deep-link на бота (если username бота известен).
///
/// Сама привязка происходит на стороне бота, когда пользователь отправит
/// `/start <code>`. После этого при следующем входе включится 2FA.
async fn telegram_link_start(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<TelegramLinkResponse>, ApiError> {
    let account = current_account(&state, &headers).await?;
    let code = state.store.create_link_token(&account.uuid).await?;

    let bot_username = state
        .store
        .get_setting(SETTING_TELEGRAM_USERNAME)
        .await
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let deep_link = bot_username
        .as_deref()
        .map(|bot| format!("https://t.me/{bot}?start={code}"));

    Ok(Json(TelegramLinkResponse {
        code,
        bot_username,
        deep_link,
    }))
}

/// Отвязка Telegram от аккаунта владельца сессии (отключает 2FA).
/// Требует текущий пароль: как смена пароля и удаление аккаунта — угнанного
/// bearer-токена не должно хватать на необратимое снятие второго фактора.
async fn telegram_unlink(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<UnlinkTelegramRequest>,
) -> Result<StatusCode, ApiError> {
    let account = current_account(&state, &headers).await?;
    state
        .store
        .unlink_telegram_with_password(&account.uuid, &req.password)
        .await
        .map_err(|e| match e {
            StoreError::BadPassword => {
                ApiError::new(StatusCode::UNAUTHORIZED, "Неверный пароль")
            }
            other => other.into(),
        })?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct UnlinkTelegramRequest {
    password: String,
}

async fn skin_import(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(req): Json<SkinImportRequest>,
) -> Result<Json<PlayerProfile>, ApiError> {
    // Каждый импорт гонит 2-4 исходящих запроса к Mojang: без лимита спам
    // ловил бы троттлинг Mojang на egress-IP платформы.
    rate_limited(&state, get_client_ip(&headers, addr))?;
    authorize_owner(&state, &headers, &req.uuid).await?;

    // Аккаунт-получатель должен существовать.
    let account = state
        .store
        .find_by_uuid(&req.uuid)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Аккаунт не найден"))?;

    let imported = mojang::import_skin(&state.http, req.source.trim())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e.to_string()))?;

    let stored = StoredSkin::new(
        imported.png,
        imported.model,
        imported.cape_png,
        req.keep_synced.then_some(imported.source_uuid),
    );
    state.store.set_skin(&account.uuid, stored).await?;

    Ok(Json(account.profile()))
}

async fn skin_upload(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<SkinUploadRequest>,
) -> Result<Json<PlayerProfile>, ApiError> {
    use base64::Engine;

    authorize_owner(&state, &headers, &req.uuid).await?;

    let account = state
        .store
        .find_by_uuid(&req.uuid)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Аккаунт не найден"))?;

    let png = base64::engine::general_purpose::STANDARD
        .decode(req.png_base64.trim().as_bytes())
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Не удалось декодировать PNG"))?;

    // Минимальная валидация: сигнатура PNG.
    if png.len() < 8 || png[..8] != [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'] {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Файл не является PNG",
        ));
    }

    // Собственный скин отменяет синхронизацию с Mojang. Плащ при ручной
    // загрузке не задаётся (отдельный поток не требуется сейчас).
    let stored = StoredSkin::new(png, req.model, None, None);
    state.store.set_skin(&account.uuid, stored).await?;

    Ok(Json(account.profile()))
}

fn short_id(value: &str) -> String {
    const MAX: usize = 12;
    if value.chars().count() <= MAX {
        value.to_string()
    } else {
        format!("{}…", value.chars().take(MAX).collect::<String>())
    }
}

fn bearer_token(headers: &HeaderMap) -> Result<String, ApiError> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Нужна авторизация"))?;
    let token = value
        .strip_prefix("Bearer ")
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Нужен Bearer-токен"))?
        .trim();
    if token.is_empty() {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "Пустой токен"));
    }
    Ok(token.to_string())
}

async fn authorize_owner(
    state: &Shared,
    headers: &HeaderMap,
    requested_uuid: &str,
) -> Result<(), ApiError> {
    let token = bearer_token(headers)?;
    let session_uuid = state
        .store
        .validate_session(&token)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Сессия недействительна"))?;
    let requested_uuid = requested_uuid.replace('-', "").to_lowercase();
    if session_uuid != requested_uuid {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Нельзя менять данные другого аккаунта",
        ));
    }
    Ok(())
}

async fn skin(State(state): State<Shared>, Path(uuid): Path<String>) -> Result<Response, ApiError> {
    let account = state
        .store
        .find_by_uuid(&uuid)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Аккаунт не найден"))?;
    let skin = account
        .skin
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Скин не задан"))?;

    let model = match skin.model {
        SkinModel::Slim => "slim",
        SkinModel::Classic => "classic",
    };

    // Если скин импортирован с лицензии с включённой синхронизацией —
    // отдаём UUID источника, чтобы лаунчер смог показать вкладку «С лицензии».
    let mut response = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::HeaderName::from_static("x-skin-model"), model),
        ],
        skin.png,
    )
        .into_response();
    if let Some(source) = skin.sync_source.as_deref() {
        if let Ok(value) = header::HeaderValue::from_str(source) {
            response
                .headers_mut()
                .insert(header::HeaderName::from_static("x-skin-source"), value);
        }
    }
    Ok(response)
}

async fn cape(State(state): State<Shared>, Path(uuid): Path<String>) -> Result<Response, ApiError> {
    let account = state
        .store
        .find_by_uuid(&uuid)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Аккаунт не найден"))?;
    let cape = account
        .skin
        .and_then(|s| s.cape)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Плащ не задан"))?;

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        cape.png,
    )
        .into_response())
}

// ===================== Yggdrasil / authlib-injector =====================

/// Ошибка в формате Yggdrasil.
fn ygg_error(status: StatusCode, error: &str, message: &str) -> Response {
    (
        status,
        Json(json!({ "error": error, "errorMessage": message })),
    )
        .into_response()
}

/// Хост (без схемы и порта) из публичного URL — для skinDomains.
fn host_of(url: &str) -> Option<String> {
    let without_scheme = url.split("://").nth(1).unwrap_or(url);
    let host_port = without_scheme.split('/').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    (!host.is_empty()).then(|| host.to_string())
}

/// Собирает Yggdrasil-профиль аккаунта (с URL текстуры, если скин есть).
fn account_profile_json(
    state: &Shared,
    account: &Account,
    with_textures: bool,
    signed: bool,
) -> serde_json::Value {
    let profile = account.profile();
    let (skin_url, cape_url, model) = match &account.skin {
        Some(skin) => (
            Some(format!("{}/textures/{}", state.public_url, skin.sha256)),
            skin.cape
                .as_ref()
                .map(|c| format!("{}/textures/{}", state.public_url, c.sha256)),
            skin.model,
        ),
        None => (None, None, SkinModel::Classic),
    };
    yggdrasil::profile_json(
        &state.keys,
        &profile,
        skin_url.as_deref(),
        cape_url.as_deref(),
        model,
        with_textures,
        signed,
    )
}

/// `GET /` — метаданные API для authlib-injector.
async fn ygg_meta(State(state): State<Shared>) -> Response {
    let mut skin_domains = Vec::new();
    if let Some(host) = host_of(&state.public_url) {
        skin_domains.push(host.clone());
        skin_domains.push(format!(".{host}"));
    }
    Json(json!({
        "meta": {
            "serverName": "Launcher Auth",
            "implementationName": "launcher-auth-server",
            "implementationVersion": env!("CARGO_PKG_VERSION"),
            "feature.non_email_login": true,
            "feature.enable_profile_key": state.profile_key_enabled,
        },
        "skinDomains": skin_domains,
        "signaturePublickey": state.keys.public_pem(),
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthenticateReq {
    username: String,
    password: String,
    #[serde(default)]
    client_token: Option<String>,
}

/// `POST /authserver/authenticate` — логин по нику/паролю, выдаёт токен.
/// При привязанном Telegram сессию не выдаём: тот же gate, что у `/api/login`
/// (Ygg-клиент не умеет пройти 2FA — нужен лаунчер).
async fn ygg_authenticate(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(req): Json<AuthenticateReq>,
) -> Response {
    let ip = get_client_ip(&headers, addr);
    if state
        .store
        .check_rate_limit(ip, AUTH_RATE_MAX, AUTH_RATE_WINDOW_SECS)
    {
        return ygg_error(
            StatusCode::TOO_MANY_REQUESTS,
            "ForbiddenOperationException",
            "Too many requests.",
        );
    }
    let profile = match state.store.login(req.username.trim(), &req.password).await {
        Ok(p) => p,
        Err(_) => {
            return ygg_error(
                StatusCode::FORBIDDEN,
                "ForbiddenOperationException",
                "Invalid credentials. Invalid username or password.",
            )
        }
    };
    // Не стартуем 2FA-challenge здесь (спам в Telegram): только проверяем привязку.
    let needs_2fa = state
        .store
        .find_by_uuid(&profile.id)
        .await
        .map(|a| a.has_telegram())
        .unwrap_or(false);
    if needs_2fa {
        return ygg_error(
            StatusCode::FORBIDDEN,
            "ForbiddenOperationException",
            "Account requires two-factor authentication. Sign in via the launcher.",
        );
    }
    let access_token = match state.store.create_session(&profile.id).await {
        Ok(t) => t,
        Err(_) => {
            return ygg_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error",
                "Failed to create session.",
            )
        }
    };
    let client_token = req
        .client_token
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let p = json!({ "id": profile.id, "name": profile.name });
    Json(json!({
        "accessToken": access_token,
        "clientToken": client_token,
        "availableProfiles": [p.clone()],
        "selectedProfile": p,
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RefreshReq {
    access_token: String,
    #[serde(default)]
    client_token: Option<String>,
}

/// `POST /authserver/refresh` — выдаёт новый токен взамен старого.
async fn ygg_refresh(State(state): State<Shared>, Json(req): Json<RefreshReq>) -> Response {
    let Some(uuid) = state.store.validate_session(&req.access_token).await else {
        return ygg_error(
            StatusCode::FORBIDDEN,
            "ForbiddenOperationException",
            "Invalid token.",
        );
    };
    let Some(account) = state.store.find_by_uuid(&uuid).await else {
        return ygg_error(
            StatusCode::FORBIDDEN,
            "ForbiddenOperationException",
            "Invalid token.",
        );
    };
    // Забаненный юзер не получает токен — даже если токен валиден.
    if let Some(ref ban) = account.ban {
        if !ban.is_expired(OffsetDateTime::now_utc()) {
            return ygg_error(
                StatusCode::FORBIDDEN,
                "ForbiddenOperationException",
                "Account is banned.",
            );
        }
    }
    let access_token = match state.store.create_session(&uuid).await {
        Ok(t) => t,
        Err(_) => {
            return ygg_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error",
                "Failed to create session.",
            )
        }
    };
    // Старый токен гасим только после успешного создания нового — иначе
    // сбой create_session оставлял бы пользователя без доступа вовсе.
    state.store.destroy_session(&req.access_token).await.ok();
    let client_token = req
        .client_token
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let profile = account.profile();
    Json(json!({
        "accessToken": access_token,
        "clientToken": client_token,
        "selectedProfile": { "id": profile.id, "name": profile.name },
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenReq {
    access_token: String,
}

/// `POST /authserver/validate` — 204, если токен жив.
async fn ygg_validate(State(state): State<Shared>, Json(req): Json<TokenReq>) -> Response {
    if state
        .store
        .validate_session(&req.access_token)
        .await
        .is_some()
    {
        StatusCode::NO_CONTENT.into_response()
    } else {
        ygg_error(
            StatusCode::FORBIDDEN,
            "ForbiddenOperationException",
            "Invalid token.",
        )
    }
}

/// `POST /authserver/invalidate` — отзывает токен, всегда 204.
async fn ygg_invalidate(State(state): State<Shared>, Json(req): Json<TokenReq>) -> Response {
    state.store.destroy_session(&req.access_token).await.ok();
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JoinReq {
    access_token: String,
    selected_profile: String,
    server_id: String,
}

/// `POST /minecraftservices/player/certificates` — выдаёт ключевую пару
/// профиля для подписанного чата. Endpoint выключен по умолчанию: включайте его
/// только вместе с поддержкой `enforce-secure-profile` на Paper/Proxy.
async fn ygg_profile_key(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !state.profile_key_enabled {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Поддержка ключей профиля отключена",
        ));
    }
    rate_limited(&state, get_client_ip(&headers, addr))?;
    let account = current_account(&state, &headers).await?;
    // Генерация RSA-2048 — секунды CPU: спам этим эндпоинтом блокировал бы
    // executor. Выносим в blocking-пул + rate-limit выше.
    let keys = state.keys.clone();
    let uuid = account.uuid.clone();
    let response = tokio::task::spawn_blocking(move || {
        yggdrasil::profile_key_response(&keys, &uuid)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:?}")))?
    .ok_or_else(|| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Не удалось создать ключ профиля")
    })?;
    Ok(Json(response))
}

/// `POST /sessionserver/session/minecraft/join` — клиент входит на сервер.
async fn ygg_join(State(state): State<Shared>, Json(req): Json<JoinReq>) -> Response {
    let Some(uuid) = state.store.validate_session(&req.access_token).await else {
        tracing::warn!(
            server_id = %short_id(&req.server_id),
            profile = %req.selected_profile,
            "yggdrasil join rejected: invalid access token"
        );
        return ygg_error(
            StatusCode::FORBIDDEN,
            "ForbiddenOperationException",
            "Invalid token.",
        );
    };
    let selected_profile = req.selected_profile.replace('-', "").to_lowercase();
    if uuid != selected_profile {
        tracing::warn!(
            server_id = %short_id(&req.server_id),
            session_uuid = %uuid,
            selected_profile = %selected_profile,
            "yggdrasil join rejected: selected profile does not match token"
        );
        return ygg_error(
            StatusCode::FORBIDDEN,
            "ForbiddenOperationException",
            "Invalid token.",
        );
    }
    tracing::info!(
        server_id = %short_id(&req.server_id),
        uuid = %uuid,
        "yggdrasil join recorded"
    );
    state.store.record_join(&req.server_id, &req.access_token);
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct HasJoinedQuery {
    username: String,
    #[serde(rename = "serverId")]
    server_id: String,
    #[allow(dead_code)]
    #[serde(default)]
    ip: Option<String>,
}

/// `GET /sessionserver/session/minecraft/hasJoined` — сервер проверяет клиента.
async fn ygg_has_joined(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Query(q): Query<HasJoinedQuery>,
) -> Response {
    // Публичный эндпоинт с БД-запросом и логами: без лимита флуд бил бы
    // запросы и неограниченные warn-логи (log injection). 60/мин хватает
    // с запасом для легитимного MC-сервера (проверка при каждом входе).
    if state
        .store
        .check_rate_limit(get_client_ip(&headers, addr), 60, 60)
    {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let Some(access_token) = state.store.join_access_token(&q.server_id) else {
        tracing::warn!(
            username = %q.username,
            server_id = %short_id(&q.server_id),
            "yggdrasil hasJoined missed: join not found"
        );
        return StatusCode::NO_CONTENT.into_response();
    };
    let Some(uuid) = state.store.validate_session(&access_token).await else {
        tracing::warn!(
            username = %q.username,
            server_id = %short_id(&q.server_id),
            "yggdrasil hasJoined missed: stored token is invalid"
        );
        return StatusCode::NO_CONTENT.into_response();
    };
    let Some(account) = state.store.find_by_uuid(&uuid).await else {
        tracing::warn!(
            username = %q.username,
            server_id = %short_id(&q.server_id),
            uuid = %uuid,
            "yggdrasil hasJoined missed: account not found"
        );
        return StatusCode::NO_CONTENT.into_response();
    };
    if !account.username.eq_ignore_ascii_case(&q.username) {
        tracing::warn!(
            username = %q.username,
            account = %account.username,
            server_id = %short_id(&q.server_id),
            "yggdrasil hasJoined missed: username mismatch"
        );
        return StatusCode::NO_CONTENT.into_response();
    }
    if account.is_banned() {
        tracing::warn!(
            username = %q.username,
            uuid = %uuid,
            server_id = %short_id(&q.server_id),
            "yggdrasil hasJoined rejected: account banned"
        );
        return StatusCode::NO_CONTENT.into_response();
    }
    if let Err(e) = state.store.mark_server_joined(&uuid).await {
        tracing::warn!(uuid = %uuid, "failed to update last server join time: {e:?}");
    }
    tracing::info!(
        username = %q.username,
        uuid = %uuid,
        server_id = %short_id(&q.server_id),
        "yggdrasil hasJoined accepted"
    );
    Json(account_profile_json(&state, &account, true, true)).into_response()
}

#[derive(Deserialize)]
struct ProfileQuery {
    #[serde(default)]
    unsigned: Option<bool>,
}

/// `GET /sessionserver/session/minecraft/profile/:uuid` — профиль с текстурами.
async fn ygg_profile(
    State(state): State<Shared>,
    Path(uuid): Path<String>,
    Query(q): Query<ProfileQuery>,
) -> Response {
    let Some(account) = state.store.find_by_uuid(&uuid).await else {
        return StatusCode::NO_CONTENT.into_response();
    };
    // unsigned по умолчанию true — т.е. без подписи.
    let signed = !q.unsigned.unwrap_or(true);
    Json(account_profile_json(&state, &account, true, signed)).into_response()
}

/// `POST /api/profiles/minecraft` — пакетный поиск профилей по имени.
async fn ygg_profiles_by_name(
    State(state): State<Shared>,
    Json(names): Json<Vec<String>>,
) -> Response {
    let names: Vec<String> = names.into_iter().take(10).collect();
    let accounts = state.store.find_by_names(&names).await;
    let out: Vec<serde_json::Value> = accounts
        .iter()
        .map(|a| {
            let p = a.profile();
            json!({ "id": p.id, "name": p.name })
        })
        .collect();
    Json(out).into_response()
}

/// `GET /textures/:hash` — отдаёт PNG-текстуру по её SHA-256.
async fn texture(State(state): State<Shared>, Path(hash): Path<String>) -> Response {
    let hash = hash.strip_suffix(".png").unwrap_or(&hash);
    let Some(png) = state.store.find_texture_by_hash(hash).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=31536000"),
        ],
        png,
    )
        .into_response()
}

/// `GET /api/stats` — суммарное время игры и дата последнего захода на сервер.
async fn stats_get(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<PlayerStats>, ApiError> {
    let account = current_account(&state, &headers).await?;
    let (playtime_seconds, last_joined_at) = state.store.get_playtime(&account.uuid).await?;
    Ok(Json(PlayerStats {
        playtime_seconds,
        last_joined_at: last_joined_at.map(|t| t.format(&Rfc3339).unwrap_or_default()),
    }))
}

/// `POST /api/stats/session` — лаунчер сообщает о завершившейся игровой
/// сессии. Пишет событие в журнал, но НЕ прибавляет время игры:
/// единственный источник `playtime_seconds` — абсолют из Minecraft-статистики
/// по SFTP (GREATEST, см. `refresh_playtime_once`). Раньше сессии
/// прибавлялись поверх (двойной учёт): после возвращения эндпоинта 09.10.2026
/// очередь неотправленных сессий за лето дренировалась на уже посчитанные
/// SFTP-абсолютом часы, и у активных игроков время выросло в 2–4 раза.
async fn stats_record_session(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(req): Json<RecordSessionRequest>,
) -> Result<StatusCode, ApiError> {
    // Запись в server_logs по каждому завершению сессии: лимитим частоту.
    rate_limited(&state, get_client_ip(&headers, addr))?;
    let account = current_account(&state, &headers).await?;
    if req.duration_seconds <= 0 || req.duration_seconds > 24 * 60 * 60 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Недопустимая длительность сессии",
        ));
    }
    state
        .store
        .record_server_log(
            "game_session",
            Some(&account.username),
            Some(&account.uuid),
            "Игровая сессия завершена",
            serde_json::json!({
                "durationSeconds": req.duration_seconds,
                "launchedAt": req.launched_at,
            }),
        )
        .await?;
    Ok(StatusCode::OK)
}

/// Лимит размера payload клиентской телеметрии: JSONB-поля (настройки
/// графики, опции шейдерпака) ограничиваются на уровне БД-колонок не
/// явно, поэтому верхняя граница тела нужна здесь.
const CLIENT_TELEMETRY_MAX_JSON_CHARS: usize = 64 * 1024;

/// `POST /api/client-telemetry` — отчёт клиентской телеметрии одного
/// запуска. Присылает лаунчер после завершения сессии, авторизация —
/// сессией игрока (как у report-crash). Отчёты без внутриигровых метрик
/// (мод не успел записать файл) тоже принимаются — они подтверждают факт
/// запуска и окружение.
async fn client_telemetry(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(report): Json<protocol::ClientTelemetryReport>,
) -> Result<StatusCode, ApiError> {
    rate_limited(&state, get_client_ip(&headers, addr))?;
    let account = current_account(&state, &headers).await?;

    // Ограничение свободных JSONB-полей: без него один клиент может
    // отправить гигантский video_settings/pack_options и раздуть таблицу.
    let oversized = [
        report.video_settings.as_ref(),
        report.shaders.as_ref().and_then(|s| s.pack_options.as_ref()),
    ]
    .into_iter()
    .flatten()
    .any(|v| v.to_string().len() > CLIENT_TELEMETRY_MAX_JSON_CHARS);
    if oversized {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Слишком большой payload телеметрии",
        ));
    }

    state
        .store
        .record_client_telemetry(&account.uuid, &report)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// 20 тыс. файлов укладываются в одно окно даже при первой синхронизации.
// Манифест гораздо тяжелее одного типичного файла, поэтому у него своя квота.
const XAERO_SYNC_FILE_REQUESTS: u32 = 20_000;
const XAERO_SYNC_MANIFEST_REQUESTS: u32 = 12;
const XAERO_SYNC_RATE_WINDOW: Duration = Duration::from_secs(60);
// При максимальном размере файла не буферизуем больше восьми тел одновременно.
const XAERO_SYNC_MAX_UPLOADS: usize = 8;

#[derive(Default)]
struct XaeroRate {
    accounts: std::collections::HashMap<String, XaeroRateWindow>,
    last_cleanup: Option<std::time::Instant>,
}

struct XaeroRateWindow {
    start: std::time::Instant,
    files: u32,
    manifests: u32,
}

impl XaeroRate {
    fn allow(&mut self, uuid: &str, manifest: bool, now: std::time::Instant) -> bool {
        if self
            .last_cleanup
            .is_none_or(|last| now.duration_since(last) >= XAERO_SYNC_RATE_WINDOW)
        {
            self.accounts
                .retain(|_, window| now.duration_since(window.start) < XAERO_SYNC_RATE_WINDOW);
            self.last_cleanup = Some(now);
        }
        let new_window = || XaeroRateWindow {
            start: now,
            files: 0,
            manifests: 0,
        };
        let window = self
            .accounts
            .entry(uuid.to_owned())
            .or_insert_with(new_window);
        if now.duration_since(window.start) >= XAERO_SYNC_RATE_WINDOW {
            *window = new_window();
        }
        let (count, max) = if manifest {
            (&mut window.manifests, XAERO_SYNC_MANIFEST_REQUESTS)
        } else {
            (&mut window.files, XAERO_SYNC_FILE_REQUESTS)
        };
        if *count >= max {
            return false;
        }
        *count += 1;
        true
    }
}

async fn xaero_account(
    state: &Shared,
    headers: &HeaderMap,
    manifest: bool,
) -> Result<String, ApiError> {
    // Сессия ссылается на аккаунт внешним ключом; не читаем запись аккаунта
    // со скином и прочими полями на каждый запрос файла.
    let token = bearer_token(headers)?;
    let uuid = state
        .store
        .validate_session(&token)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "Сессия недействительна"))?;
    let mut rate = state.xaero_rate.lock().unwrap();
    if !rate.allow(&uuid, manifest, std::time::Instant::now()) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Слишком много запросов синхронизации. Подождите немного",
        ));
    }
    Ok(uuid)
}

async fn xaero_no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

fn xaero_sha256(hash: &str) -> Result<String, ApiError> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Некорректный SHA-256",
        ));
    }
    Ok(hash.to_ascii_lowercase())
}

/// `GET /api/xaero-sync/manifest` — манифест файлов текущего аккаунта.
async fn xaero_sync_manifest(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<protocol::XaeroSyncManifest>, ApiError> {
    let uuid = xaero_account(&state, &headers, true).await?;
    let entries = state.store.xaero_sync_manifest(&uuid).await?;
    Ok(Json(protocol::XaeroSyncManifest {
        files: entries
            .into_iter()
            .map(|e| protocol::XaeroSyncFile {
                path: e.path,
                sha256: e.sha256,
                size: e.size,
                updated_at_unix: e.updated_at_unix,
            })
            .collect(),
    }))
}

/// `PUT /api/xaero-sync/files/:sha256?path=...&expected=...` — условная
/// запись файла. Без `expected` создаём путь; иначе заменяем указанную
/// версию. Повтор уже записанного хеша успешен, другое состояние — 409.
async fn xaero_sync_put_file(
    State(state): State<Shared>,
    Path(sha256): Path<String>,
    Query(query): Query<XaeroSyncQuery>,
    request: Request,
) -> Result<Response, ApiError> {
    let uuid = xaero_account(&state, request.headers(), false).await?;
    let sha256 = xaero_sha256(&sha256)?;
    let expected = query.expected.as_deref().map(xaero_sha256).transpose()?;
    if !protocol::valid_xaero_sync_path(&query.path) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Недопустимый путь синхронизации",
        ));
    }
    // Даём штатным параллельным загрузкам подождать свободного слота.
    let _slot = tokio::time::timeout(Duration::from_secs(10), state.xaero_uploads.acquire())
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Слишком много параллельных загрузок",
            )
        })?;
    // Проверяем сессию и лимиты до буферизации тела запроса; медленный
    // отправитель не может удерживать слот бесконечно.
    let body = match tokio::time::timeout(
        Duration::from_secs(60),
        Bytes::from_request(request, &state),
    )
    .await
    {
        Ok(Ok(body)) => body,
        Ok(Err(err)) => return Ok(err.into_response()),
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::REQUEST_TIMEOUT,
                "Истекло время загрузки файла",
            ))
        }
    };
    let actual = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&body));
    if actual != sha256 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "SHA-256 содержимого не совпадает",
        ));
    }
    match state
        .store
        .xaero_sync_put_file(&uuid, &query.path, &sha256, expected.as_deref(), &body)
        .await?
    {
        store::xaero_sync::XaeroSyncPut::Stored => Ok(StatusCode::NO_CONTENT.into_response()),
        store::xaero_sync::XaeroSyncPut::Conflict => Err(ApiError::new(
            StatusCode::CONFLICT,
            "Файл на сервере уже изменился",
        )),
    }
}

#[derive(Deserialize)]
struct XaeroSyncQuery {
    path: String,
    expected: Option<String>,
}

/// `GET /api/xaero-sync/files/:sha256` — блоб, на который ссылается
/// манифест текущего аккаунта. Отсутствующий/чужой блоб возвращает 404.
async fn xaero_sync_get_file(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(sha256): Path<String>,
) -> Result<Response, ApiError> {
    let uuid = xaero_account(&state, &headers, false).await?;
    let sha256 = xaero_sha256(&sha256)?;
    let bytes = state
        .store
        .xaero_sync_account_blob(&uuid, &sha256)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Файл не найден"))?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response())
}

/// `GET /api/coins` — баланс и последние операции текущего аккаунта.
async fn coins_get(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<protocol::CoinAccount>, ApiError> {
    let account = current_account(&state, &headers).await?;
    let history = state.store.coin_history(&account.uuid, 50).await?;
    let balance = state.store.coin_balance(&account.uuid).await?;
    Ok(Json(protocol::CoinAccount {
        balance,
        history: history
            .into_iter()
            .map(|entry| protocol::CoinTransaction {
                id: entry.id,
                amount: entry.amount,
                reason: entry.reason,
                created_at: entry.created_at,
            })
            .collect(),
    }))
}

#[derive(serde::Deserialize)]
struct ReportCrashRequest {
    exit_code: Option<i32>,
    log: String,
    crash_report: Option<String>,
    debug_log: Option<String>,
    launcher_log: Option<String>,
    mod_report: Option<String>,
    /// Окружение клиента (ОС/арх/версии/память) — контекст для AI-разбора.
    #[serde(default)]
    environment: Option<serde_json::Value>,
    /// Имена jar'ов из каталога mods/ на момент краша.
    #[serde(default)]
    mods: Option<Vec<String>>,
    /// JVM-лог нативного краша (hs_err_pid*.log): без него нативные
    /// падения рендерера не диагностируются.
    #[serde(default)]
    jvm_log: Option<String>,
    #[serde(default)]
    gc_log: Option<String>,
    /// Версия лаунчера на момент краша.
    #[serde(default)]
    launcher_version: Option<String>,
    /// SHA-1 кешированного манифеста сборки — какая сборка крашнулась.
    #[serde(default)]
    manifest_sha: Option<String>,
    /// Выборы игрока: опциональные моды в формате «имя: вкл/выкл».
    #[serde(default)]
    player_choices: Option<Vec<String>>,
}

async fn report_crash(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(req): Json<ReportCrashRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Репорты несут мегабайты логов (лимит тела — 8 МБ) и пишутся в outbox
    // + server_logs: без лимита один клиент замусоривает очередь Telegram
    // и таблицу логов.
    rate_limited(&state, get_client_ip(&headers, addr))?;
    let account = current_account(&state, &headers).await?;
    let submission_id = headers
        .get("x-crash-submission-id")
        .map(|header| {
            header.to_str().ok()
                .and_then(|value| uuid::Uuid::parse_str(value).ok())
                .map(|id| id.to_string())
                .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Некорректный ID отправки отчёта"))
        })
        .transpose()?;
    let username = &account.username;

    let exit_code_str = match req.exit_code {
        Some(code) => format!("Код выхода: {code}"),
        None => "Код выхода: неизвестен".to_string(),
    };

    let mut summary =
        format!("⚠️ Minecraft у игрока «{username}» завершился аварийно\n{exit_code_str}");
    append_report_summary(&mut summary, "Stardust mod", req.mod_report.as_deref());
    append_report_summary(&mut summary, "crash-report", req.crash_report.as_deref());
    append_report_summary(&mut summary, "latest.log", Some(&req.log));
    append_report_summary(&mut summary, "debug.log", req.debug_log.as_deref());
    append_report_summary(&mut summary, "launcher.log", req.launcher_log.as_deref());
    // Сначала журнал, затем уведомление. Запись — то, из чего игрок видит
    // историю крашей и на что опирается AI-разбор; сорвавшаяся доставка в
    // Telegram не должна её отменять (в отличие от регистрации, здесь
    // уведомление — вспомогательное: отчёт всё равно виден в админке).
    let (log_id, inserted) = state
        .store
        .record_client_crash(
            username,
            &account.uuid,
            &crash_db_summary(req.exit_code, req.mod_report.as_deref(), req.crash_report.as_deref(), Some(&req.log)),
            serde_json::json!({
                "exitCode": req.exit_code,
                "crashReport": req.crash_report,
                "latestLog": req.log,
                "debugLog": req.debug_log,
                "launcherLog": req.launcher_log,
                "modReport": req.mod_report,
                "environment": req.environment,
                "mods": req.mods,
                "jvmLog": req.jvm_log,
                "gcLog": req.gc_log,
                "launcherVersion": req.launcher_version,
                "manifestSha": req.manifest_sha,
                "playerChoices": req.player_choices,
            }),
            submission_id.as_deref(),
        )
        .await?;
    if inserted {
        if let Err(e) = state
            .store
            .notify_admins_with_document(&summary, "latest.log", req.log.as_bytes())
            .await
        {
            tracing::warn!("[crash] уведомление админов о краше #{log_id}: {e}");
        }
        if let Some(gc_log) = req.gc_log.as_deref().filter(|text| !text.trim().is_empty()) {
            let caption = format!("Журнал GC и safepoint: краш #{log_id}, игрок «{username}»");
            if let Err(e) = state.store
                .notify_admins_with_document(&caption, "gc-client.log", gc_log.as_bytes())
                .await
            {
                tracing::warn!("[crash] вложение GC для краша #{log_id}: {e}");
            }
        }
    }

    // Немедленный AI-разбор: игрок ждёт вердикт на экране краша, поэтому не
    // полагаемся на фоновый воркер admin-server (тот раз в 5 минут и служит
    // страховкой для пропущенного). «pending» прячет запись от воркера на
    // время разбора; застрявший pending воркер подберёт через 30 минут.
    // AI выключен/не настроен — просто возвращаем reportId.
    let ai_enabled = crash_ai::load_config(&state.store)
        .await
        .ok()
        .flatten()
        .is_some();
    if ai_enabled && inserted {
        let _ = state
            .store
            .set_crash_ai(log_id, "pending", &serde_json::json!({}))
            .await;
        let ai_state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = analyze_crash_now(&ai_state, log_id).await {
                tracing::warn!("[crash-ai] немедленный анализ #{log_id}: {e}");
            }
        });
    }

    // Старые лаунчеры тело игнорируют (проверяют только 2xx) — ответ
    // обратно совместим.
    Ok(Json(serde_json::json!({
        "reportId": log_id,
        "aiEnabled": ai_enabled,
    })))
}

/// Разбирает свежий краш через AI-провайдера и пишет вердикт в server_logs
/// (те же поля ai_status/ai_analysis, что читает админка). Уведомляет
/// админов общим с admin-server форматом.
async fn analyze_crash_now(state: &Shared, log_id: i64) -> Result<(), String> {
    let Some(config) = crash_ai::load_config(&state.store).await? else {
        return Ok(());
    };
    let log = state
        .store
        .server_log(log_id)
        .await
        .map_err(|e| format!("журнал #{log_id}: {e}"))?;
    if !matches!(log.event_type.as_str(), "client_crash" | "server_crash") {
        return Ok(());
    }
    let username = log.username.clone();
    let input = crash_ai::CrashInput {
        id: log.id,
        event_type: log.event_type,
        username,
        summary: log.summary,
        details: log.details.clone(),
        launcher_version: log
            .details
            .get("launcherVersion")
            .and_then(|v| v.as_str())
            .map(String::from),
        modpack_manifest_sha: log
            .details
            .get("manifestSha")
            .and_then(|v| v.as_str())
            .map(String::from),
        player_choices: log
            .details
            .get("playerChoices")
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
    };
    match crash_ai::analyze(&state.http, &config, &input).await {
        Ok(verdict) => {
            let json = serde_json::to_value(&verdict).unwrap_or_default();
            state
                .store
                .set_crash_ai(log_id, "done", &json)
                .await
                .map_err(|e| format!("запись вердикта: {e}"))?;
            let text = crash_ai::admin_notification(log_id, input.username.as_deref(), &verdict);
            if let Err(e) = state.store.notify_admins(&text).await {
                tracing::warn!("[crash-ai] уведомление админов: {e}");
            }
        }
        Err(error) => {
            let failure = crash_ai::Failure::new(error.clone());
            let json = serde_json::to_value(&failure).unwrap_or_default();
            if let Err(e) = state.store.set_crash_ai(log_id, "failed", &json).await {
                tracing::warn!("[crash-ai] запись ошибки #{log_id}: {e}");
            }
            return Err(error);
        }
    }
    Ok(())
}

/// AI-разбор краша для опроса из лаунчера. Игрок видит только СВОИ записи:
/// вердикт может содержать детали его системы и логов.
async fn crash_analysis(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let account = current_account(&state, &headers).await?;
    // Владелец — по uuid аккаунта, а не по нику: ник можно сменить, и тогда
    // сравнение строк отдало бы игроку 403 на его же старый отчёт, а новый
    // владелец освободившегося ника — чужой.
    let owner = state
        .store
        .server_log_account_uuid(id)
        .await
        .map_err(|e| match e {
            StoreError::NotFound => ApiError::new(StatusCode::NOT_FOUND, "Отчёт не найден"),
            other => other.into(),
        })?;
    if owner.as_deref() != Some(account.uuid.as_str()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Чужой отчёт"));
    }
    // Явное сообщение: дефолтный From<StoreError> ответил бы «Аккаунт не
    // найден», что для отсутствующего отчёта вводит в заблуждение.
    let log = state
        .store
        .server_log(id)
        .await
        .map_err(|e| match e {
            StoreError::NotFound => ApiError::new(StatusCode::NOT_FOUND, "Отчёт не найден"),
            other => other.into(),
        })?;
    Ok(Json(serde_json::json!({
        "status": log.ai_status,
        "analysis": log.ai_analysis,
    })))
}

/// История крашей текущего игрока (свежие сверху, до 50): id, время, сводка
/// и AI-вердикт, если он готов. Без полных логов — список лёгкий.
async fn crash_history(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<Vec<store::server_telemetry::ServerLogEntry>>, ApiError> {
    let account = current_account(&state, &headers).await?;
    // Ключ — uuid аккаунта: ник изменяем, поэтому старые записи после смены
    // ника по нику не найти, а по освободившемуся нику их получил бы новый
    // владелец (вместе с AI-вердиктом, где окружение чужой машины).
    let logs = state.store.crash_history_for(&account.uuid, 50).await?;
    Ok(Json(logs))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportServerCrashRequest {
    server: String,
    thread: String,
    error_class: String,
    message: String,
    stack_trace: String,
}

async fn report_server_crash(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<ReportServerCrashRequest>,
) -> Result<StatusCode, ApiError> {
    require_server_token(&state, &headers).await?;

    let mut summary = format!(
        "⚠️ Dedicated server «{}» завершился аварийно\nПоток: {}\nОшибка: {}: {}",
        clean_alert_field(&req.server),
        clean_alert_field(&req.thread),
        clean_alert_field(&req.error_class),
        clean_alert_field(&req.message),
    );
    append_report_summary(&mut summary, "stack trace", Some(&req.stack_trace));
    // Журнал — первым: он источник для AI-разбора и админки, а сбой доставки
    // в Telegram не должен отменять запись (тот же порядок, что в report_crash).
    state
        .store
        .record_server_log(
            "server_crash",
            None,
            None,
            "Dedicated server завершился аварийно",
            serde_json::json!({
                "server": req.server,
                "thread": req.thread,
                "errorClass": req.error_class,
                "message": req.message,
                "stackTrace": req.stack_trace,
            }),
        )
        .await?;
    if let Err(e) = state.store.notify_admins(&summary).await {
        tracing::warn!("[crash] уведомление админов о краше сервера: {e}");
    }
    Ok(StatusCode::OK)
}

#[derive(Debug, Deserialize)]
struct ExternalModReportRequest {
    mods: Vec<ExternalModEntry>,
    /// Сторонние ресурспаки (поле появилось позже — старые клиенты его
    /// не присылают).
    #[serde(default)]
    packs: Vec<ExternalPackEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalModEntry {
    jar_name: String,
    mod_id: Option<String>,
    name: Option<String>,
    version: Option<String>,
    sha256: String,
    /// Античит-образец: сам JAR в base64 (опционально — лаунчер прикладывает
    /// файл только если он уложился в лимиты). В журнал байты не пишем.
    #[serde(default, skip_serializing)]
    content: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalPackEntry {
    filename: String,
    sha256: String,
    /// Тип пака: `resourcepack` / `shader`. Старые клиенты поле не шлют —
    /// считаем ресурспаком.
    #[serde(default)]
    kind: Option<String>,
    /// Образец пак-файла в base64 (см. ExternalModEntry.content).
    #[serde(default, skip_serializing)]
    content: Option<String>,
}

/// Максимальный размер распакованного образца: лимит лаунчера — 8 МБ на
/// файл, но и на сервере страхуемся от аномалий.
const EXTERNAL_SAMPLE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Сохраняет античит-образец из отчёта: дедуп по sha256 (файл с известным
/// хэшем не перезаписывается — переименование не порождает второй копии).
/// Ошибка сохранения не валит отчёт: метаданные важнее.
async fn save_external_sample(
    store: &store::Store,
    kind: &str,
    filename: &str,
    sha256: &str,
    username: Option<&str>,
    content: Option<&str>,
) {
    let Some(content) = content else {
        return;
    };
    // base64 стандартного алфавита; строгость к паддингу не критична.
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(content.trim())
        .unwrap_or_default();
    if bytes.is_empty() || bytes.len() > EXTERNAL_SAMPLE_MAX_BYTES {
        return;
    }
    if let Err(e) = store
        .put_external_mod_file(sha256, kind, filename, &bytes, username)
        .await
    {
        tracing::warn!("[external_mods] сохранение образца {sha256}: {e}");
    }
}

async fn report_external_mods(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(req): Json<ExternalModReportRequest>,
) -> Result<StatusCode, ApiError> {
    // Пишет в server_logs и пушит админам в Telegram — как report_crash,
    // требует лимита, иначе замусоривается очередь доставки.
    rate_limited(&state, get_client_ip(&headers, addr))?;
    let account = current_account(&state, &headers).await?;
    if req.mods.is_empty() && req.packs.is_empty() {
        return Ok(StatusCode::OK);
    }

    let mods = req.mods;
    // Античит-образцы сохраняем сразу (до любых ранних выходов): даже если
    // все моды в allowlist, содержимое файла может понадобиться позже.
    for entry in mods.iter().take(32) {
        save_external_sample(
            &state.store,
            "mod",
            &entry.jar_name,
            &entry.sha256,
            Some(&account.username),
            entry.content.as_deref(),
        )
        .await;
    }
    // Моды, уже проверенные нейронкой (готовый вердикт по sha256), в Telegram
    // не дублируются: админам интересно только новое/непроверенное.
    let mut unapproved = Vec::new();
    let mut fresh = Vec::new();
    for entry in mods.iter().take(32) {
        let mod_id = entry.mod_id.as_deref().unwrap_or(&entry.jar_name);
        if !state
            .store
            .is_external_mod_allowed(mod_id, &entry.jar_name, &entry.sha256)
            .await?
        {
            let known = state
                .store
                .external_file_has_verdict(&entry.sha256)
                .await
                .unwrap_or(false);
            unapproved.push(entry);
            if !known {
                fresh.push(entry);
            }
        }
    }
    // Секцию модов собираем в отдельную строку до перемещения mods в журнал —
    // ссылки в fresh должны умереть до move.
    let mut mods_section = String::new();
    if !fresh.is_empty() {
        mods_section.push_str(&format!(
            "⚠️ Обнаружены сторонние моды при запуске Minecraft\nИгрок: «{}»\n\n",
            clean_alert_field(&account.username)
        ));
        for entry in fresh.iter() {
            let jar_name = clean_alert_field(&entry.jar_name);
            let name = entry
                .name
                .as_deref()
                .map(clean_alert_field)
                .unwrap_or_else(|| "неизвестно".to_string());
            let mod_id = entry
                .mod_id
                .as_deref()
                .map(clean_alert_field)
                .unwrap_or_else(|| "неизвестно".to_string());
            let version = entry
                .version
                .as_deref()
                .map(clean_alert_field)
                .unwrap_or_else(|| "неизвестно".to_string());
            mods_section.push_str(&format!(
                "• {jar_name}\n  {name} | id: {mod_id} | версия: {version}\n  sha256: {}\n",
                clean_alert_field(&entry.sha256)
            ));
        }
    }
    if !mods.is_empty() && unapproved.is_empty() {
        state
            .store
            .record_server_log(
                "external_mods_allowed",
                Some(&account.username),
                Some(&account.uuid),
                "Запуск только с разрешенными сторонними модами",
                serde_json::json!({ "mods": mods }),
            )
            .await?;
    } else if !mods.is_empty() {
        // Журнал пишем всегда — отчёт о сторонних модах нужен админке и
        // после того, как игрок запустился, — сбой доставки в Telegram его
        // не отменяет. А вот в Telegram дублировать уже проверенные моды
        // не нужно: алерт уходит только по непроверенным.
        state
            .store
            .record_server_log(
                "external_mods",
                Some(&account.username),
                Some(&account.uuid),
                "Запуск Minecraft со сторонними модами",
                serde_json::json!({ "mods": mods }),
            )
            .await?;
    }

    // Сторонние ресурспаки: отдельная запись журнала; в Telegram идут в общем
    // сообщении с модами (без кнопки бана — пак сам по себе не повод).
    let packs = req.packs;
    let mut fresh_packs: Vec<&ExternalPackEntry> = Vec::new();
    for entry in packs.iter().take(32) {
        // Старые клиенты без kind — ресурспаки; шейдеры помечены kind = "shader".
        let kind = entry
            .kind
            .as_deref()
            .filter(|kind| kind == &"shader" || kind == &"resourcepack")
            .unwrap_or("resourcepack");
        save_external_sample(
            &state.store,
            kind,
            &entry.filename,
            &entry.sha256,
            Some(&account.username),
            entry.content.as_deref(),
        )
        .await;
        // Уже проверенные нейронкой паки в Telegram не дублируем.
        let known = state
            .store
            .external_file_has_verdict(&entry.sha256)
            .await
            .unwrap_or(false);
        if !known {
            fresh_packs.push(entry);
        }
    }
    // Секция паков — тоже до перемещения packs в журнал.
    let mut packs_section = String::new();
    if !fresh_packs.is_empty() {
        let has_shaders = packs.iter().take(32).any(|entry| {
            entry
                .kind
                .as_deref()
                .is_some_and(|kind| kind == "shader")
        });
        let pack_noun = if has_shaders { "паки" } else { "ресурспаки" };
        if mods_section.is_empty() {
            // Модов нет — имя игрока указываем в заголовке паков.
            packs_section.push_str(&format!(
                "📦 Обнаружены сторонние {} при запуске Minecraft\nИгрок: «{}»\n\n",
                pack_noun,
                clean_alert_field(&account.username)
            ));
        } else {
            packs_section.push_str(&format!("\n📦 Обнаружены сторонние {}\n", pack_noun));
        }
        for entry in fresh_packs.iter() {
            packs_section.push_str(&format!(
                "• {}\n  sha256: {}\n",
                clean_alert_field(&entry.filename),
                clean_alert_field(&entry.sha256)
            ));
        }
    }
    if !packs.is_empty() {
        state
            .store
            .record_server_log(
                "external_resourcepacks",
                Some(&account.username),
                Some(&account.uuid),
                "Запуск Minecraft со сторонними ресурспаками",
                serde_json::json!({ "packs": packs }),
            )
            .await?;
    }

    // Одно общее уведомление админам: сначала моды (⚠️, с кнопкой бана),
    // затем паки (📦) — предыдущее сначала.
    let has_fresh_mods = !mods_section.is_empty();
    let mut summary = mods_section;
    summary.push_str(&packs_section);
    if !summary.is_empty() {
        let summary = summary.chars().take(3900).collect::<String>();
        let reply_markup = has_fresh_mods.then(|| {
            format!(
                r#"{{"inline_keyboard":[[{{"text":"🚫 Забанить на час","callback_data":"ban1h:{}"}}]]}}"#,
                account.uuid
            )
        });
        if let Err(e) = state
            .store
            .notify_admins_with_markup(&summary, reply_markup.as_deref(), None)
            .await
        {
            tracing::warn!("[external_files] уведомление админов: {e}");
        }
    }
    Ok(StatusCode::OK)
}

fn clean_alert_field(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(160)
        .collect()
}

fn append_report_summary(summary: &mut String, name: &str, report: Option<&str>) {
    let Some(report) = report.filter(|value| !value.trim().is_empty()) else {
        return;
    };
    let lines: Vec<&str> = report
        .lines()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("error")
                || lower.contains("exception")
                || lower.contains("crash")
                || lower.contains("caused by")
        })
        .take(3)
        .collect();
    let details = if lines.is_empty() {
        "данные получены, сигнальных строк нет".to_string()
    } else {
        lines.join("\n")
    };
    summary.push_str(&format!("\n\n{name}: {details}"));
    if summary.len() > 3900 {
        let boundary = summary
            .char_indices()
            .take_while(|(index, _)| *index < 3900)
            .map(|(index, _)| index)
            .last()
            .unwrap_or(0);
        summary.truncate(boundary);
        summary.push_str("\n[сводка обрезана]");
    }
}

/// Короткая однострочная сводка краша для `server_logs.summary` — то, что
/// видит игрок в «Истории крашей» и админ в списке логов. В отличие от
/// Telegram-уведомления (`append_report_summary`, до 3900 символов, много
/// строк) здесь нужна ОДНА содержательная строка: код выхода + первая
/// сигнальная строка из crash-отчёта / отчёта мода / latest.log.
///
/// Раньше в базу писалась фиксированная строка «Клиент Minecraft завершился
/// аварийно», из-за чего все записи истории были неразличимы.
fn crash_db_summary(
    exit_code: Option<i32>,
    mod_report: Option<&str>,
    crash_report: Option<&str>,
    latest_log: Option<&str>,
) -> String {
    // Порядок источников: crash-отчёт Minecraft самый точный, затем отчёт
    // нашего мода, затем latest.log. Берём первую найденную сигнальную строку.
    let signal = [crash_report, mod_report, latest_log]
        .into_iter()
        .flatten()
        .find_map(first_signal_line);

    let code = match exit_code {
        Some(code) => format!("код {code}"),
        None => "код неизвестен".to_string(),
    };
    let mut line = match signal {
        Some(text) => format!("Клиент Minecraft завершился аварийно ({code}): {text}"),
        None => format!("Клиент Minecraft завершился аварийно ({code})"),
    };
    // Одна строка, без переносов (в UI рендерится nowrap+ellipsis, но в базе
    // и Telegram-превью не должна расползаться). Ограничиваем длину.
    line = line
        .chars()
        .filter(|ch| !ch.is_control())
        .take(300)
        .collect::<String>()
        .trim()
        .to_string();
    line
}

/// Первая строка, которая действительно объясняет падение: «Description:»
/// из crash-отчёта, либо строка с исключением/фатальной ошибкой. Пустые и
/// чисто декоративные строки (заголовок отчёта, «// There are four lights!»)
/// пропускаем. Возвращает строку без ведущих пробелов, обрезанную до 200 симв.
fn first_signal_line(report: &str) -> Option<String> {
    // Сначала — явный «Description:» (crash-отчёт Minecraft).
    for line in report.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Description:") {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(rest.chars().take(200).collect());
            }
        }
    }
    // Затем — первая строка с исключением / фатальной ошибкой / «Caused by».
    for line in report.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let is_signal = lower.contains("exception")
            || lower.contains("error")
            || lower.contains("caused by")
            || lower.contains("fatal")
            || lower.contains("crash");
        if is_signal {
            return Some(trimmed.chars().take(200).collect());
        }
    }
    None
}

// ─────────────────── Кастомизация ника ───────────────────

async fn me_customization(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<protocol::PlayerCustomization>, ApiError> {
    let account = current_account(&state, &headers).await?;
    let available_badges = state.store.player_available_badges(&account.uuid).await?;
    let available_gradients = state
        .store
        .player_available_gradients(&account.uuid)
        .await?;
    Ok(Json(protocol::PlayerCustomization {
        available_badges,
        available_gradients,
        active_badge_id: account.active_badge_id,
        active_gradient_id: account.active_gradient_id,
        owned_badge_ids: None,
        owned_gradient_ids: None,
    }))
}

#[derive(serde::Deserialize)]
struct ActiveInput {
    badge_id: Option<i32>,
    gradient_id: Option<i32>,
}

async fn me_set_active(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(input): Json<ActiveInput>,
) -> Result<StatusCode, ApiError> {
    let account = current_account(&state, &headers).await?;
    state
        .store
        .set_active_customization(&account.uuid, input.badge_id, input.gradient_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewsSeenInput {
    seen_at: String,
}

async fn update_news_seen(
    State(state): State<Shared>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Json(input): Json<NewsSeenInput>,
) -> Result<Json<PlayerProfile>, ApiError> {
    // Триггерится на каждый просмотр новости: без лимита спам бил бы
    // UPDATE в БД с произвольной строкой в колонке.
    rate_limited(&state, get_client_ip(&headers, addr))?;
    let account = current_account(&state, &headers).await?;
    let seen_at = input.seen_at.trim();
    if seen_at.is_empty() || seen_at.len() > 64 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "Пустой или слишком длинный seen_at"));
    }
    state.store.set_news_seen(&account.uuid, seen_at).await?;
    let updated_account = state
        .store
        .find_by_uuid(&account.uuid)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Аккаунт не найден"))?;
    Ok(Json(updated_account.profile()))
}

/// Публичный эндпоинт для серверного мода: lookup кастомизации по никам.
/// GET /api/server/customization?players=Notch,Steve,...
async fn server_customization(
    State(state): State<Shared>,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<std::collections::HashMap<String, protocol::ServerPlayerCustomization>>, ApiError>
{
    // Публичный эндпоинт без авторизации: он ходит в БД по списку имён, поэтому
    // нуждается в rate-limit не меньше, чем логин — иначе любой может дёргать
    // его сколько угодно часто (N+1 запросов на каждый вызов).
    let ip = get_client_ip(&headers, addr);
    if state.store.check_rate_limit(ip, 30, 60) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Слишком много запросов. Попробуйте позже.",
        ));
    }
    let names_str = params
        .get("players")
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "missing 'players' param"))?;
    let names: Vec<String> = names_str
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    // Лимит на размер списка: онлайн-сервер шлёт фактический список игроков,
    // но без потолка произвольный запрос разворачивался в сотни SQL-запросов.
    const MAX_NAMES: usize = 100;
    if names.len() > MAX_NAMES {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Не больше {MAX_NAMES} имён за один запрос"),
        ));
    }
    if names.is_empty() {
        return Ok(Json(std::collections::HashMap::new()));
    }
    let lookup = state.store.server_customization_lookup(&names).await?;
    let result: std::collections::HashMap<String, protocol::ServerPlayerCustomization> = lookup
        .into_iter()
        .map(|(name, (badge, gradient, name_color))| {
            let sc = protocol::ServerPlayerCustomization {
                badge: badge.as_ref().map(|b| b.emoji.clone()),
                badge_label: badge.as_ref().map(|b| b.label.clone()),
                badge_description: badge.as_ref().map(|b| b.description.clone()),
                badge_bold: badge.as_ref().is_some_and(|b| b.bold),
                badge_color: badge.map(|b| b.color),
                name_color,
                gradient_label: gradient.as_ref().map(|g| g.label.clone()),
                gradient_description: gradient.as_ref().map(|g| g.description.clone()),
                gradient_start: gradient.as_ref().map(|g| g.color_start.clone()),
                gradient_bold: gradient.as_ref().is_some_and(|g| g.bold),
                gradient_end: gradient.map(|g| g.color_end),
            };
            (name, sc)
        })
        .collect();
    Ok(Json(result))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerMaintenanceDto {
    #[serde(flatten)]
    status: protocol::MaintenanceStatus,
    admin_uuids: Vec<String>,
}

async fn server_maintenance(
    State(state): State<Shared>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_server_token(&state, &headers).await?;
    let mut status = state.store.maintenance_status().await?;
    let admin_uuids = if status.enabled {
        state.store.maintenance_admin_uuids().await?
    } else {
        status.comment.clear();
        Vec::new()
    };
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(ServerMaintenanceDto { status, admin_uuids }),
    )
        .into_response())
}

async fn require_server_token(state: &Shared, headers: &HeaderMap) -> Result<(), ApiError> {
    let expected = state
        .store
        .get_setting(store::server_telemetry::SETTING_SERVER_TELEMETRY_TOKEN)
        .await?;
    let supplied = headers.get("authorization").and_then(|v| v.to_str().ok());
    let authorized = expected
        .as_deref()
        .map(|token| {
            supplied
                .map(|s| constant_time_eq(s.as_bytes(), format!("Bearer {token}").as_bytes()))
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if !authorized {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Неверный токен сервера",
        ));
    }
    Ok(())
}

async fn server_telemetry(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(heartbeat): Json<store::server_telemetry::TelemetryHeartbeat>,
) -> Result<StatusCode, ApiError> {
    require_server_token(&state, &headers).await?;
    state.store.record_telemetry(&heartbeat).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Фоновый цикл: периодически перечитывает скины с Mojang для аккаунтов,
/// у которых включена синхронизация (`keep_synced`).
async fn skin_refresh_loop(state: Shared) {
    let mut ticker = tokio::time::interval(SKIN_REFRESH_INTERVAL);
    // Первый тик срабатывает сразу — пропускаем, чтобы не дёргать Mojang на старте.
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let targets = state.store.synced_skins().await;
        if targets.is_empty() {
            continue;
        }
        tracing::info!("обновляю {} импортированных скинов", targets.len());
        for (uuid, source) in targets {
            match mojang::import_skin(&state.http, &source).await {
                Ok(imported) => {
                    let stored = StoredSkin::new(
                        imported.png,
                        imported.model,
                        imported.cape_png,
                        Some(imported.source_uuid),
                    );
                    if let Err(e) = state.store.set_skin(&uuid, stored).await {
                        tracing::warn!("не удалось сохранить скин {uuid}: {e:?}");
                    }
                }
                Err(e) => tracing::warn!("обновление скина {uuid} не удалось: {e}"),
            }
        }
    }
}

/// Интервал между опросами Minecraft stats по SFTP.
const PLAYTIME_REFRESH_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// Фоновый цикл: каждые 15 мин читает `<stats_path>/<uuid>.json` по SFTP
/// и обновляет `playtime_seconds` для всех аккаунтов.
async fn playtime_refresh_loop(state: Shared) {
    let mut ticker = tokio::time::interval(PLAYTIME_REFRESH_INTERVAL);
    ticker.tick().await; // первый тик — немедленно, пропускаем
    loop {
        ticker.tick().await;
        if let Err(e) = refresh_playtime_once(&state).await {
            tracing::warn!("playtime refresh failed: {e}");
        }
    }
}

/// Удаляет байты просроченных образцов при запуске и каждый час.
async fn external_sample_cleanup_loop(state: Shared) {
    loop {
        match state.store.purge_expired_external_sample_bytes().await {
            Ok(0) => {}
            Ok(n) => tracing::info!("[external_mods] удалены байты {n} просроченных образцов"),
            Err(e) => tracing::warn!("[external_mods] ошибка очистки образцов: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    }
}

/// Раз в сутки удаляет сессии старше TTL (см. `SESSION_TTL_DAYS` в store).
async fn session_cleanup_loop(state: Shared) {
    let mut ticker = tokio::time::interval(Duration::from_secs(24 * 60 * 60));
    ticker.tick().await; // первый тик — немедленно, пропускаем
    loop {
        ticker.tick().await;
        match state.store.purge_expired_sessions().await {
            Ok(n) if n > 0 => tracing::info!("удалено протухших сессий: {n}"),
            Ok(_) => {}
            Err(e) => tracing::warn!("session cleanup failed: {e}"),
        }
        // Заодно вычищаем истёкшие Telegram-challenge — они удаляются только
        // при следующих действиях по аккаунту, а «забытые» копились бы вечно.
        match state.store.purge_expired_challenges().await {
            Ok(n) if n > 0 => tracing::info!("удалено истёкших challenge: {n}"),
            Ok(_) => {}
            Err(e) => tracing::warn!("challenge cleanup failed: {e}"),
        }
        // И старый outbox: тексты 2FA-кодов и логи игроков после отправки
        // в БД больше не нужны, а строк добавляется много.
        match state.store.purge_old_outbox().await {
            Ok(n) if n > 0 => tracing::info!("удалено старых outbox-сообщений: {n}"),
            Ok(_) => {}
            Err(e) => tracing::warn!("outbox cleanup failed: {e}"),
        }
    }
}

/// Обработчик SSH-клиента с пиннингом ключа хоста. Отпечаток текущего
/// Minecraft-сервера читается из настроек ДО подключения и сравнивается
/// с предъявленным ключом: совпал — доверяем; не совпал при заполненном
/// отпечатке — вероятный MITM, отклоняем. Пустой отпечаток = первое
/// подключение: ключ принимается и запоминается (trust on first use).
struct SftpHandler {
    /// Ожидаемый SHA-256-отпечаток ключа хоста (None — первый коннект).
    expected_fingerprint: Option<String>,
    /// Куда `check_server_key` складывает отпечаток предъявленного ключа:
    /// общий с вызывающим кодом Arc, т.к. хендлер уезжает в russh-Handle.
    seen_fingerprint: Arc<tokio::sync::Mutex<Option<String>>>,
}

impl russh::client::Handler for SftpHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &russh::keys::ssh_key::PublicKey,
    ) -> Result<bool, Self::Error> {
        let fp = key
            .fingerprint(russh::keys::ssh_key::HashAlg::Sha256)
            .to_string();
        match &self.expected_fingerprint {
            Some(known) if known == &fp => Ok(true),
            Some(_) => {
                let expected = self.expected_fingerprint.clone().unwrap_or_default();
                tracing::error!(
                    "[sftp] отпечаток ключа хоста изменился (ожидали {expected}, \
                     предъявлен {fp}) — возможен MITM, подключение отклонено"
                );
                Err(russh::Error::UnknownKey)
            }
            None => {
                if let Ok(mut g) = self.seen_fingerprint.try_lock() {
                    *g = Some(fp);
                }
                Ok(true)
            }
        }
    }
}

/// Имя файла статистики Minecraft для uuid из БД.
///
/// `accounts.uuid` хранится без дефисов (`Uuid::simple`), а Minecraft называет
/// `world/*/stats/<uuid>.json` каноническим uuid С дефисами. Пока путь
/// собирался из uuid как есть, `open` всегда падал, а ошибка глушилась
/// `continue` — фоновый цикл молча не обновлял ни одного игрока.
fn mc_stats_file_uuid(stored_uuid: &str) -> String {
    uuid::Uuid::try_parse(stored_uuid)
        .map(|parsed| parsed.hyphenated().to_string())
        .unwrap_or_else(|_| stored_uuid.to_string())
}

async fn refresh_playtime_once(state: &AppState) -> Result<(), String> {
    use russh_sftp::protocol::OpenFlags;
    use tokio::io::AsyncReadExt;

    let get = |key| {
        let store = &state.store;
        async move {
            store
                .get_setting(key)
                .await
                .map_err(|e| format!("db: {e}"))?
                .filter(|s| {
                    if key == store::SETTING_SFTP_PASSWORD {
                        !s.is_empty()
                    } else {
                        !s.trim().is_empty()
                    }
                })
                .ok_or_else(|| format!("настройка `{key}` не задана"))
        }
    };

    let host = get(store::SETTING_SFTP_HOST).await?;
    let username = get(store::SETTING_SFTP_USERNAME).await?;
    let password = get(store::SETTING_SFTP_PASSWORD).await?;
    let stats_path = get(store::SETTING_SFTP_STATS_PATH).await?;
    // Пиннинг ключа хоста (см. SftpHandler): пусто — первый коннект, TOFU.
    let pinned_fp = state
        .store
        .get_setting(store::SETTING_SFTP_HOST_FINGERPRINT)
        .await
        .map_err(|e| format!("db: {e}"))?
        .filter(|s| !s.trim().is_empty());

    // host или host:port
    let (host_part, port) = match host.rsplit_once(':') {
        Some((h, p)) => match p.parse::<u16>() {
            Ok(port) => (h.to_string(), port),
            Err(_) => (host.clone(), 22),
        },
        None => (host.clone(), 22),
    };

    let config = Arc::new(russh::client::Config::default());
    // Отпечаток предъявленного ключа хендлер складывает в общий Arc: сам
    // хендлер уезжает внутрь russh-Handle и наружу не возвращается.
    let seen_fp: Arc<tokio::sync::Mutex<Option<String>>> = Arc::new(tokio::sync::Mutex::new(None));
    let handler = SftpHandler {
        expected_fingerprint: pinned_fp.clone(),
        seen_fingerprint: seen_fp.clone(),
    };
    let mut ssh =
        match russh::client::connect(config, (host_part.as_str(), port), handler).await {
            Ok(handle) => handle,
            Err(e) => return Err(format!("ssh connect: {e}")),
        };
    // Первый коннект к этому хосту — запоминаем отпечаток (TOFU), чтобы
    // дальше отличать смену ключа (MITM) от легитимной перестановки сервера.
    // Пиннинг целиком под advisory-блокировкой (pin_sftp_host_fingerprint):
    // pair acquire/release через пул оставлял сессионный pg_advisory_lock
    // на вернувшемся в пул соединении навсегда — после этого и наш пиннинг,
    // и ручной сброс отпечатка в admin-server молча пропускались.
    if pinned_fp.is_none() {
        if let Some(fp) = seen_fp.lock().await.clone() {
            match state.store.pin_sftp_host_fingerprint(&fp).await {
                Ok(true) => tracing::info!("[sftp] отпечаток ключа хоста запиннен (TOFU)"),
                Ok(false) => tracing::warn!(
                    "[sftp] advisory lock занят — TOFU-пиннинг отпечатка отложен до следующего подключения"
                ),
                Err(e) => tracing::warn!("не удалось запиннить отпечаток SFTP-хоста: {e:?}"),
            }
        }
    }
    let ok = ssh
        .authenticate_password(&username, &password)
        .await
        .map_err(|e| format!("ssh auth: {e}"))?;
    if !matches!(ok, russh::client::AuthResult::Success) {
        return Err("SFTP-аутентификация не прошла".into());
    }
    let channel = ssh
        .channel_open_session()
        .await
        .map_err(|e| format!("channel: {e}"))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| format!("sftp subsystem: {e}"))?;
    let sftp = russh_sftp::client::SftpSession::new(channel.into_stream())
        .await
        .map_err(|e| format!("sftp session: {e}"))?;

    // Читаем все uuid аккаунтов из БД
    let uuids = state
        .store
        .all_account_uuids()
        .await
        .map_err(|e| format!("db uuids: {e}"))?;

    let stats_path = stats_path.trim_end_matches('/');
    for uuid in &uuids {
        let path = format!("{stats_path}/{}.json", mc_stats_file_uuid(uuid));
        let mut file = match sftp.open_with_flags(&path, OpenFlags::READ).await {
            Ok(f) => f,
            Err(_) => continue, // файл не существует — игрок ещё не играл
        };
        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).await.is_err() {
            continue;
        }
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&buf) else {
            continue;
        };
        let stats = parse_minecraft_stats(&json);
        if let Err(e) = state
            .store
            .set_playtime_absolute(uuid, stats.playtime_ticks / 20)
            .await
        {
            tracing::warn!("set playtime for {uuid}: {e:?}");
            continue;
        }
        if let Err(e) = state
            .store
            .set_player_stats_absolute(uuid, stats.deaths, stats.blocks_mined, stats.distance_cm)
            .await
        {
            tracing::warn!("set Minecraft stats for {uuid}: {e:?}");
        }
    }
    Ok(())
}

struct MinecraftStats {
    playtime_ticks: i64,
    deaths: i64,
    blocks_mined: i64,
    distance_cm: i64,
}

fn sum_stat_group(value: Option<&serde_json::Value>) -> i64 {
    value
        .and_then(serde_json::Value::as_object)
        .map(|stats| {
            stats
                .values()
                .filter_map(serde_json::Value::as_i64)
                .fold(0i64, i64::saturating_add)
        })
        .unwrap_or(0)
}

/// Извлекает выбранные счётчики из стандартного Minecraft stats JSON.
fn parse_minecraft_stats(json: &serde_json::Value) -> MinecraftStats {
    let custom = json.pointer("/stats/minecraft:custom");
    let playtime_ticks = custom
        .and_then(|stats| stats.get("minecraft:play_time"))
        .or_else(|| custom.and_then(|stats| stats.get("minecraft:play_one_minute")))
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let distance_cm = custom
        .and_then(serde_json::Value::as_object)
        .map(|stats| {
            stats
                .iter()
                .filter(|(name, _)| name.ends_with("_one_cm"))
                .filter_map(|(_, value)| value.as_i64())
                .fold(0i64, i64::saturating_add)
        })
        .unwrap_or(0);
    MinecraftStats {
        playtime_ticks,
        deaths: custom
            .and_then(|stats| stats.get("minecraft:deaths"))
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0),
        blocks_mined: sum_stat_group(json.pointer("/stats/minecraft:mined")),
        distance_cm,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xaero_rate_is_account_scoped_and_supports_initial_sync() {
        let mut rate = XaeroRate::default();
        let now = std::time::Instant::now();
        for _ in 0..XAERO_SYNC_FILE_REQUESTS {
            assert!(rate.allow("alice", false, now));
        }
        assert!(!rate.allow("alice", false, now));
        for _ in 0..XAERO_SYNC_MANIFEST_REQUESTS {
            assert!(rate.allow("alice", true, now));
        }
        assert!(!rate.allow("alice", true, now));
        assert!(rate.allow("bob", false, now));
        assert!(rate.allow("alice", false, now + XAERO_SYNC_RATE_WINDOW));
        assert!(rate.allow("alice", true, now + XAERO_SYNC_RATE_WINDOW));
        assert_eq!(rate.accounts.len(), 1);
    }

    #[test]
    fn xaero_sha256_accepts_hex_only_and_normalizes_case() {
        assert_eq!(xaero_sha256(&"A".repeat(64)).ok(), Some("a".repeat(64)));
        for invalid in [
            String::new(),
            "a".repeat(63),
            "g".repeat(64),
            format!(" {}", "a".repeat(64)),
        ] {
            assert_eq!(
                xaero_sha256(&invalid).err().unwrap().status,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[tokio::test]
    async fn xaero_no_store_covers_error_responses() {
        let response = xaero_no_store(StatusCode::NOT_FOUND.into_response()).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
    }

    #[test]
    fn server_maintenance_snapshot_matches_mod_contract() {
        let snapshot = ServerMaintenanceDto {
            status: protocol::MaintenanceStatus {
                enabled: true,
                comment: "Обновляем сборку".to_owned(),
            },
            admin_uuids: vec!["123456781234123412341234567890ab".to_owned()],
        };
        assert_eq!(
            serde_json::to_value(snapshot).unwrap(),
            json!({
                "enabled": true,
                "comment": "Обновляем сборку",
                "adminUuids": ["123456781234123412341234567890ab"],
            }),
        );
    }

    #[test]
    fn validate_new_password_enforces_both_bounds() {
        // Короткий — отказ, минимально допустимый и обычный — ок.
        assert!(validate_new_password("12345").is_err());
        assert!(validate_new_password("123456").is_ok());
        assert!(validate_new_password("нормальный пароль").is_ok());
        // Потолок в байтах, а не символах: Argon2 хеширует байты.
        assert!(validate_new_password(&"a".repeat(MAX_PASSWORD_BYTES)).is_ok());
        assert!(validate_new_password(&"a".repeat(MAX_PASSWORD_BYTES + 1)).is_err());
        assert!(validate_new_password(&"я".repeat(MAX_PASSWORD_BYTES)).is_err());
    }

    #[test]
    fn db_summary_prefers_crash_report_description() {
        let crash = "---- Minecraft Crash Report ----\n// There are four lights!\n\nTime: 2026-10-30\nDescription: Ticking entity\n\njava.lang.NullPointerException: Ticking entity\n\tat net.minecraft.world.level.Level.tick(Level.java:123)\n";
        let summary = crash_db_summary(Some(-1), None, Some(crash), Some("[INFO] Stopping!"));
        assert_eq!(
            summary,
            "Клиент Minecraft завершился аварийно (код -1): Ticking entity"
        );
    }

    #[test]
    fn db_summary_falls_back_to_exception_line() {
        let latest = "[20:00:01] [main/INFO]: Building unoptimized datafixer\n[20:00:09] [Render thread/FATAL]: Reported exception thrown!\nnet.minecraft.ReportedException: Rendering screen\n";
        let summary = crash_db_summary(None, None, None, Some(latest));
        assert_eq!(
            summary,
            "Клиент Minecraft завершился аварийно (код неизвестен): [20:00:09] [Render thread/FATAL]: Reported exception thrown!"
        );
    }

    #[test]
    fn db_summary_without_signals_keeps_base_line() {
        let summary = crash_db_summary(Some(0), None, None, Some("пустой лог без сигналов"));
        assert_eq!(
            summary,
            "Клиент Minecraft завершился аварийно (код 0)"
        );
        // Совсем ничего не прислали — та же базовая строка.
        let summary = crash_db_summary(None, None, None, None);
        assert_eq!(
            summary,
            "Клиент Minecraft завершился аварийно (код неизвестен)"
        );
    }

    #[test]
    fn db_summary_strips_control_chars_and_caps_length() {
        let crash = "Description: очень длинная строка\tс управляющими символами \u{0} и текстом, который превышает двести символов ".to_string() + &"а".repeat(250);
        let summary = crash_db_summary(Some(1), None, Some(&crash), None);
        assert!(!summary.contains('\t') && !summary.contains('\u{0}'));
        assert!(summary.chars().count() <= 300);
        assert!(summary.starts_with("Клиент Minecraft завершился аварийно (код 1): очень длинная строка"));
    }

    #[test]
    fn signal_line_skips_empty_description() {
        let report = "Description:   \njava.lang.IllegalStateException: bad state\n";
        assert_eq!(
            first_signal_line(report).as_deref(),
            Some("java.lang.IllegalStateException: bad state")
        );
    }
}

#[cfg(test)]
mod external_policy_tests {
    use super::*;

    #[test]
    fn external_report_keeps_sample_bytes_out_of_log_json() {
        let report: ExternalModReportRequest = serde_json::from_value(serde_json::json!({
            "mods": [{"jarName": "test.jar", "sha256": "mod-hash", "content": "YQ=="}],
            "packs": [{"filename": "test.zip", "sha256": "pack-hash", "kind": "shader", "content": "Yg=="}],
        }))
        .unwrap();

        assert_eq!(report.mods[0].content.as_deref(), Some("YQ=="));
        assert_eq!(report.packs[0].content.as_deref(), Some("Yg=="));
        let log = serde_json::json!({ "mods": report.mods, "packs": report.packs });
        assert!(log["mods"][0].get("content").is_none());
        assert!(log["packs"][0].get("content").is_none());
        assert_eq!(log["mods"][0]["sha256"], "mod-hash");
        assert_eq!(log["packs"][0]["kind"], "shader");
    }

    #[test]
    fn external_policy_response_keeps_single_camel_case_shape() {
        let response = ExternalPolicyResponse {
            allowlist: Vec::new(),
            block_rules: Vec::new(),
            purge_external: true,
        };
        let json = serde_json::to_value(response).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "allowlist": [],
                "blockRules": [],
                "purgeExternal": true
            })
        );
    }
}

#[cfg(test)]
mod mc_stats_path_tests {
    //! Путь к файлу статистики: в БД uuid без дефисов, у Minecraft — с ними.
    use super::mc_stats_file_uuid;

    #[test]
    fn hyphenates_stored_uuid() {
        assert_eq!(
            mc_stats_file_uuid("2e5a60b27f2d46519770d63f9fcbb91c"),
            "2e5a60b2-7f2d-4651-9770-d63f9fcbb91c"
        );
    }

    #[test]
    fn keeps_already_hyphenated_uuid() {
        assert_eq!(
            mc_stats_file_uuid("2e5a60b2-7f2d-4651-9770-d63f9fcbb91c"),
            "2e5a60b2-7f2d-4651-9770-d63f9fcbb91c"
        );
    }
}
