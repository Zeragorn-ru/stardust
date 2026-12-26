//! Клиентская телеметрия: отчёт о запуске игры.
//!
//! Мод пишет внутриигровые метрики (FPS, настройки графики, шейдеры) в
//! `stardust-client-telemetry.json` в `gameDir`. Лаунчер после завершения
//! сессии читает файл (только если он обновлялся в этой сессии), добавляет
//! железо и контекст сборки, отправляет на auth-server
//! `POST /api/client-telemetry`. Схема полей — `protocol::ClientTelemetryReport`.
//!
//! Сетевые сбои — не повод терять отчёт: он кладётся в очередь
//! `pending-telemetry.json` (по образцу `pending-crashes.json`) и доедет при
//! следующем входе. Файл телеметрии читается лениво, GL и Java не трогаем.

use std::path::{Path, PathBuf};

use protocol::ClientTelemetryReport;

/// Файл, который пишет мод (имя согласовано с StardustClientTelemetry.java).
pub const CLIENT_TELEMETRY_FILE: &str = "stardust-client-telemetry.json";

/// Очередь неотправленных отчётов.
const PENDING_FILE: &str = "pending-telemetry.json";
/// Отчёты старше этого срока выбрасываются: сессии недельной давности уже
/// не о чём читать, а вечные ретраи только распухают очередь.
const MAX_PENDING_AGE_DAYS: i64 = 14;
/// Сколько отчётов держим в очереди и шлём за один заход.
const MAX_PENDING: usize = 10;
const PENDING_BATCH: usize = 2;
/// Лимит попыток отправки.
const MAX_ATTEMPTS: u32 = 5;

#[derive(serde::Serialize, serde::Deserialize)]
struct PendingTelemetry {
    /// Владелец отчёта: токен на диске принадлежит конкретному профилю.
    profile_id: String,
    /// RFC3339 момент попадания в очередь — для отбрасывания старья.
    created_at: String,
    #[serde(default)]
    attempts: u32,
    request: ClientTelemetryReport,
}

fn pending_path(data_dir: &Path) -> PathBuf {
    data_dir.join(PENDING_FILE)
}

fn read_pending(path: &Path) -> Vec<PendingTelemetry> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    match serde_json::from_slice(&bytes) {
        Ok(pending) => pending,
        Err(e) => {
            let backup = path.with_extension("json.corrupt");
            let _ = std::fs::rename(path, &backup);
            tracing::error!(
                "[telemetry] очередь повреждена ({e}), отложена в {}",
                backup.display()
            );
            Vec::new()
        }
    }
}

fn write_pending(path: &Path, pending: &[PendingTelemetry]) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(pending)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, path)
}

/// Дописывает отчёт в очередь (без токена на диске — только profile_id).
pub fn save_pending(
    data_dir: &Path,
    profile_id: &str,
    request: ClientTelemetryReport,
) -> std::io::Result<()> {
    let path = pending_path(data_dir);
    let mut pending = read_pending(&path);
    pending.push(PendingTelemetry {
        profile_id: profile_id.to_string(),
        created_at: now_rfc3339(),
        attempts: 0,
        request,
    });
    let extra = pending.len().saturating_sub(MAX_PENDING);
    pending.drain(..extra);
    write_pending(&path, &pending)
}

fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// Повторная отправка отчётов, ждущих входа. Записи чужих профилей остаются
/// на месте: токен берётся из файла сессии и принадлежит текущему профилю.
pub async fn drain_pending(
    http: &reqwest::Client,
    app: &tauri::AppHandle,
    data_dir: &Path,
) {
    let path = pending_path(data_dir);
    let mut pending = read_pending(&path);
    // Сначала чистим протухшее — очередь не должна распухать.
    let now = time::OffsetDateTime::now_utc();
    let parse = |s: &str| {
        time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
    };
    pending.retain(|item| {
        parse(&item.created_at)
            .map(|created| (now - created).whole_days() < MAX_PENDING_AGE_DAYS)
            .unwrap_or(true)
    });
    let _ = write_pending(&path, &pending);
    for item in pending
        .into_iter()
        .filter(|item| item.attempts < MAX_ATTEMPTS)
        .take(PENDING_BATCH)
    {
        let Some(token) = load_session_token(app, &item.profile_id) else {
            continue;
        };
        let mut item = item;
        item.attempts += 1;
        match crate::backend::send_client_telemetry(http, &token, &item.request).await {
            Ok(()) => {
                remove_pending(&path, &item);
            }
            Err(_) => {
                // Оставляем запись — повторим при следующем входе.
                update_pending(&path, &item);
            }
        }
    }
}

/// Убирает отправленную запись (по created_at+profile_id — уникальность
/// достаточна: один профиль не может отправить два отчёта в одну секунду
/// с одинаковым содержимым).
fn remove_pending(path: &Path, item: &PendingTelemetry) {
    let _guard = pending_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut pending = read_pending(path);
    pending.retain(|p| {
        !(p.profile_id == item.profile_id && p.created_at == item.created_at)
    });
    let _ = write_pending(path, &pending);
}

/// Обновляет счётчик попыток у записи.
fn update_pending(path: &Path, item: &PendingTelemetry) {
    let _guard = pending_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut pending = read_pending(path);
    for p in pending.iter_mut() {
        if p.profile_id == item.profile_id && p.created_at == item.created_at {
            p.attempts = item.attempts;
        }
    }
    let _ = write_pending(path, &pending);
}

fn pending_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// Читает файл телеметрии мода, если он обновлялся в пределах сессии
/// (сессия началась в `session_start`). Старые файлы игнорируем — иначе
/// в отчёт попали бы метрики прошлого запуска.
pub fn read_session_telemetry(
    game_dir: &Path,
    session_start: std::time::SystemTime,
) -> Option<ClientTelemetryReport> {
    let path = game_dir.join(CLIENT_TELEMETRY_FILE);
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    if modified < session_start {
        // Мод не успел обновить файл (краш до CLIENT_STOPPING) — отчёта
        // этой сессии нет, старый не приписываем.
        tracing::debug!("[telemetry] файл телеметрии старше сессии — пропускаю");
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(value) => {
            let mut report = ClientTelemetryReport::default();
            // Внутриигровые секции мода переносим в отчёт как есть.
            if let Some(obj) = value.as_object() {
                if let Some(fps) = obj.get("fps") {
                    report.fps = serde_json::from_value(fps.clone()).ok();
                }
                if let Some(video) = obj.get("videoSettings") {
                    report.video_settings = serde_json::from_value(video.clone()).ok();
                }
                if let Some(shaders) = obj.get("shaders") {
                    report.shaders = serde_json::from_value(shaders.clone()).ok();
                }
                if let Some(start) = obj.get("sessionStartMillis").and_then(|v| v.as_i64()) {
                    if let Some(end) = obj.get("sessionEndMillis").and_then(|v| v.as_i64()) {
                        let seconds = ((end - start) / 1000).max(0) as u64;
                        report.duration_seconds = Some(seconds);
                    }
                }
            }
            Some(report)
        }
        Err(e) => {
            tracing::warn!("[telemetry] не удалось разобрать {}: {e}", path.display());
            None
        }
    }
}

/// Собирает HardwareInfo через sysinfo и окружение запуска (без сети).
pub fn collect_hardware(
    app: &tauri::AppHandle,
    manifest: Option<&protocol::Manifest>,
    memory_mb: u32,
) -> protocol::HardwareInfo {
    let data_dir = crate::paths::data_dir(app);
    let java = crate::java::list_installations(&data_dir)
        .into_iter()
        .next()
        .map(|j| j.version);

    // CPU-бренд: sysinfo с refresh CPU (без счётчиков нагрузки).
    let system = sysinfo::System::new_with_specifics(
        sysinfo::RefreshKind::nothing()
            .with_cpu(sysinfo::CpuRefreshKind::nothing())
            .with_memory(sysinfo::MemoryRefreshKind::everything()),
    );
    let cpu_brand = system
        .cpus()
        .first()
        .map(|cpu| cpu.brand().trim().to_string())
        .filter(|s| !s.is_empty());
    let cpu_cores = system.cpus().len().max(1) as u32;

    let os = format!(
        "{} {}",
        sysinfo::System::name().unwrap_or_default(),
        sysinfo::System::os_version().unwrap_or_default()
    );

    // GPU-строка из latest.log: ванильный Minecraft пишет
    // «OpenGL Renderer: <название>» на старте.
    let game_dir = crate::paths::game_dir(&data_dir, manifest);
    let gpu_info = gpu_info_from_log(&game_dir.join("logs").join("latest.log"));

    let minecraft_version = manifest
        .map(|m| m.loader.minecraft.clone())
        .or_else(|| Some(crate::minecraft::DEFAULT_VERSION.to_string()));

    protocol::HardwareInfo {
        os: (!os.trim().is_empty()).then_some(os.trim().to_string()),
        arch: Some(std::env::consts::ARCH.to_string()),
        cpu_brand,
        cpu_cores: Some(cpu_cores),
        total_ram_mb: Some(total_ram_mb()),
        allocated_ram_mb: Some(memory_mb),
        gpu_info,
        java_version: java,
        minecraft_version,
    }
}

/// GPU из latest.log: последние строки «OpenGL Renderer: ...».
/// Строки в логе идут с таймстампом и потоком в префиксе
/// (`[00:01:34] [Render thread/INFO]: OpenGL Renderer: ...`), поэтому
/// ищем подстроку, а не начало строки.
fn gpu_info_from_log(path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut renderer = None;
    let mut vendor = None;
    let mut version = None;
    for line in content.lines().rev() {
        if let Some((_, rest)) = line.split_once("OpenGL Renderer: ") {
            renderer = Some(rest.trim().to_string());
        } else if let Some((_, rest)) = line.split_once("OpenGL Vendor: ") {
            vendor = Some(rest.trim().to_string());
        } else if let Some((_, rest)) = line.split_once("OpenGL Version: ") {
            version = Some(rest.trim().to_string());
        }
        if renderer.is_some() && vendor.is_some() && version.is_some() {
            break;
        }
    }
    let renderer = renderer?;
    Some(match (vendor, version) {
        (Some(v), Some(ver)) => format!("{renderer} ({v}, {ver})"),
        (Some(v), None) => format!("{renderer} ({v})"),
        _ => renderer,
    })
}

fn total_ram_mb() -> u64 {
    let system = sysinfo::System::new_with_specifics(
        sysinfo::RefreshKind::nothing().with_memory(sysinfo::MemoryRefreshKind::everything()),
    );
    system.total_memory() / (1024 * 1024)
}

/// Запускает drain в фоне — из мест, где нельзя блокировать вход.
pub fn drain_pending_spawn(app: &tauri::AppHandle) {
    use tauri::Manager;
    let app = app.clone();
    let http = app.state::<crate::commands::AppState>().http();
    let data_dir = crate::paths::data_dir(&app);
    tauri::async_runtime::spawn(async move {
        drain_pending(&http, &app, &data_dir).await;
    });
}

/// Загрузка токена профиля (та же логика, что у крашей/сессий).
fn load_session_token(app: &tauri::AppHandle, profile_id: &str) -> Option<String> {
    crate::commands::load_session_token(app, profile_id)
}

/// Формирует полный отчёт текущей сессии: мод-метрики + окружение/сборка.
pub fn build_report(
    game_dir: &Path,
    session_start: std::time::SystemTime,
    app: &tauri::AppHandle,
    manifest: Option<&protocol::Manifest>,
    data_dir: &Path,
    memory_mb: u32,
) -> Option<ClientTelemetryReport> {
    let mut report = read_session_telemetry(game_dir, session_start)?;
    report.recorded_at = Some(now_rfc3339());
    report.launcher_version = Some(env!("CARGO_PKG_VERSION").to_string());
    report.manifest_sha = crate::modpack::cached_manifest_sha(data_dir);
    report.hardware = Some(collect_hardware(app, manifest, memory_mb));
    if let Some(m) = manifest {
        report.selected_profile =
            crate::modpack::resolve_selected_profile_public(m, data_dir);
        report.player_choices = crate::modpack::player_choices_for(m, data_dir);
    }
    Some(report)
}

#[cfg(test)]
mod telemetry_tests {
    use super::*;

    /// Минимальный файл телеметрии мода (как пишет StardustClientTelemetry).
    fn mod_file() -> Vec<u8> {
        serde_json::json!({
            "sessionStartMillis": 1000,
            "sessionEndMillis": 61_000,
            "fps": { "samplesCount": 60, "avgFps": 120.0, "minFps": 90, "maxFps": 144 },
            "videoSettings": { "renderDistance": 16, "maxFps": 120 },
            "shaders": { "enabled": true, "activePack": "pack.zip", "installedPacks": ["pack.zip"] }
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn parses_mod_metrics_from_file() {
        let dir = std::env::temp_dir().join(format!("stardust-tel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CLIENT_TELEMETRY_FILE);
        std::fs::write(&path, mod_file()).unwrap();

        let report = read_session_telemetry(&dir, std::time::SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!(report.duration_seconds, Some(60));
        let fps = report.fps.unwrap();
        assert_eq!(fps.samples_count, 60);
        assert_eq!(fps.min_fps, Some(90));
        assert_eq!(fps.max_fps, Some(144));
        let video = report.video_settings.unwrap();
        assert_eq!(video.get("renderDistance"), Some(&serde_json::json!(16)));
        let shaders = report.shaders.unwrap();
        assert!(shaders.enabled);
        assert_eq!(shaders.active_pack.as_deref(), Some("pack.zip"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn skips_file_older_than_session() {
        let dir = std::env::temp_dir().join(format!("stardust-tel-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CLIENT_TELEMETRY_FILE);
        std::fs::write(&path, mod_file()).unwrap();
        // Файл старте сессии: `session_start` больше mtime файла → отсечение.
        // Свежий файл (mtime «сейчас») против старта в далёком прошлом должен
        // пройти; чтобы не тянуть крейс filetime ради установки mtime,
        // отсечение проверяем передачей «будущего» старта.
        assert!(read_session_telemetry(&dir, std::time::SystemTime::UNIX_EPOCH).is_some());
        let future_start = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        assert!(read_session_telemetry(&dir, future_start).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pending_roundtrip_keeps_profile_id_without_token() {
        let dir = std::env::temp_dir().join(format!("stardust-tel-q-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let report = ClientTelemetryReport {
            launcher_version: Some("1.2.3".into()),
            ..Default::default()
        };
        save_pending(&dir, "profile-1", report).unwrap();
        let pending = read_pending(&pending_path(&dir));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].profile_id, "profile-1");
        assert_eq!(pending[0].attempts, 0);
        assert!(pending[0].request.launcher_version.as_deref() == Some("1.2.3"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
