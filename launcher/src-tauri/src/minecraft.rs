//! Минимальный запуск Minecraft-клиента из лаунчера.
//!
//! Это первая рабочая итерация: vanilla-клиент скачивается в папку данных
//! лаунчера, затем запускается с нашим ником, UUID и accessToken. Следующим
//! шагом сюда добавятся Fabric/моды и authlib-injector/Yggdrasil.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use futures_util::stream::{self, StreamExt};
use serde::Deserialize;
use serde_json::Value;
use tauri::AppHandle;

use protocol::PlayerProfile;

use crate::java::JavaProvider;
use crate::progress::{DownloadScope, Progress, Stage};

const DEFAULT_VERSION: &str = "1.21.1";
const NEOFORGE_METADATA_URL: &str =
    "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml";
/// Fabric Loader ставится статичными файлами: profile JSON с meta.fabricmc.net
/// в формате Mojang version-JSON (inheritsFrom/libraries/mainClass KnotClient),
/// библиотеки — обычные maven-артефакты. Installer.jar не нужен.
const FABRIC_PROFILE_URL: &str = "https://meta.fabricmc.net/v2/versions/loader";
/// Ветка Fabric Loader по умолчанию, когда манифест не пинит версию.
const FABRIC_DEFAULT_LOADER: &str = "0.16.14";
const VERSION_MANIFEST_URL: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// On Windows `fs::canonicalize` returns extended-length paths (`\\?\...`)
/// which some Java/Minecraft tooling cannot handle. This helper strips that
/// prefix while keeping the path absolute and resolved.
#[cfg(windows)]
fn canonicalize_clean(path: &Path) -> Result<PathBuf, String> {
    crate::paths::canonical_clean(path)
}

#[cfg(not(windows))]
fn canonicalize_clean(path: &Path) -> Result<PathBuf, String> {
    crate::paths::canonical_clean(path)
}

pub struct LaunchOptions {
    pub data_dir: PathBuf,
    pub settings_memory_mb: u32,
    pub download_concurrency: usize,
    pub java_provider: crate::java::JavaProvider,
    pub java_custom_path: Option<String>,
    pub proxy_type: crate::commands::ProxyType,
    pub skip_build_check: bool,
    pub profile: PlayerProfile,
    pub access_token: String,
    /// Политика сторонних файлов из auth-server /api/external-policy:
    /// общий allowlist/block rules и per-player запрет. Единственный
    /// источник правды для очистки и блокировки на клиенте.
    pub external_policy: crate::backend::ExternalPolicy,
}
pub async fn launch(
    app: AppHandle,
    http: &reqwest::Client,
    options: LaunchOptions,
) -> Result<
    (
        Child,
        ExternalScan,
        PathBuf,
        Option<protocol::Manifest>,
    ),
    String,
> {
    let LaunchOptions {
        data_dir,
        settings_memory_mb,
        download_concurrency,
        java_provider,
        java_custom_path,
        proxy_type,
        skip_build_check,
        profile,
        access_token,
        external_policy,
    } = options;

    // Cancel checkpoint: весь конвейер подготовки (манифест → Java → версии →
    // библиотеки → ассеты → natives → модпак) проверяет этот флаг на каждой
    // границе шага. Флаг глобальный (см. cancel.rs), сбрасывается в начале
    // play_game — перекрёстного влияния между сборками нет.
    crate::cancel::check()?;

    if let Err(cheat_name) = crate::game_guard::scan_for_cheats() {
        return Err(format!(
            "Обнаружена запрещённая программа: {cheat_name}. Закройте её перед запуском игры."
        ));
    }

    let manifest = if skip_build_check {
        match crate::backend::fetch_manifest(http, &data_dir).await {
            Ok(manifest) => manifest,
            Err(error) => {
                tracing::warn!("[modpack] админский режим: манифест недоступен: {error}");
                None
            }
        }
    } else {
        crate::backend::fetch_manifest(http, &data_dir).await?
    };
    crate::cancel::check()?;
    let version_id = resolve_minecraft_version(
        manifest.as_ref(),
        std::env::var("LAUNCHER_MC_VERSION").ok().as_deref(),
    )?;
    let root = data_dir.join("minecraft");
    fs::create_dir_all(&root).map_err(|e| format!("Не удалось создать папку Minecraft: {e}"))?;
    let root = canonicalize_clean(&root)?;
    tracing::info!(
        "[game] подготовка запуска: data_dir={}, minecraft_root={}, version={}, java_provider={:?}",
        data_dir.display(),
        root.display(),
        version_id,
        java_provider
    );

    // Минимум один поток; верхнюю границу ограничиваем, чтобы не открыть
    // слишком много соединений к серверам Mojang.
    let concurrency = download_concurrency.clamp(1, 16);

    let progress = Progress::new(app.clone());
    let version = ensure_version(&progress, http, &root, &version_id).await?;
    crate::cancel::check()?;
    let required_java = version.required_java_major()?;
    let java = crate::java::resolve_java(
        java_provider,
        java_custom_path.as_deref(),
        &progress,
        http,
        &data_dir,
        required_java,
    )
    .await?;
    crate::cancel::check()?;
    let (java_version, java_major) = crate::java::java_version(&java)?;
    tracing::info!("[game] выбрана Java {java_major} для Minecraft {version_id}: {}", java.display());

    // CVE-2026-114938: уязвимый путь Base64-интринсика достижим только на
    // x86-64 с AVX-512 VBMI + BMI2. Если сборка не пропатчена, а CPU такой
    // путь исполняет — гасим аппаратный Base64 целиком. Это штатная
    // митигация из advisory: цена — чуть медленнее декодирование Base64.
    let java_cve_exposed = crate::java::is_vulnerable_java(&java_version, java_major)
        && crate::java::cpu_reaches_vulnerable_base64();
    if java_cve_exposed {
        tracing::warn!(
            "[game] Java {java_version} уязвима к CVE-2026-114938 и {} — включаем -XX:-UseBASE64Intrinsics",
            crate::java::cpu_exposure_summary()
        );
    } else if crate::java::is_vulnerable_java(&java_version, java_major) {
        tracing::info!(
            "[game] Java {java_version} уязвима к CVE-2026-114938, но {}",
            crate::java::cpu_exposure_summary()
        );
    }

    ensure_client(&progress, http, &root, &version).await?;
    crate::cancel::check()?;
    ensure_libraries(&progress, http, &root, &version, concurrency).await?;
    crate::cancel::check()?;
    ensure_assets(&progress, http, &root, &version, concurrency).await?;
    crate::cancel::check()?;
    // Ядро сборки из манифеста: NeoForge (installer) или Fabric (статичный
    // profile JSON). Манифеста нет (админский режим/оффлайн) — остаёмся на
    // NeoForge как историческом ядре по умолчанию.
    let loader_kind = manifest
        .as_ref()
        .map(|m| m.loader.kind)
        .unwrap_or(protocol::LoaderKind::NeoForge);
    let pinned_loader_version = manifest
        .as_ref()
        .filter(|m| !m.loader.version.is_empty())
        .map(|m| m.loader.version.clone());
    let loader_profile_id = match loader_kind {
        protocol::LoaderKind::Fabric => {
            ensure_fabric(
                &progress,
                http,
                &root,
                &version_id,
                pinned_loader_version.as_deref(),
            )
            .await?
        }
        _ => {
            // NeoForge (историческое ядро) и все прочие kinds идут через
            // NeoForge-инсталлятор: их манифесты пока не создаются.
            ensure_neoforge(
                &progress,
                http,
                &root,
                &java,
                &version_id,
                pinned_loader_version.as_deref(),
            )
            .await?
        }
    };
    crate::cancel::check()?;
    let loader = load_modloader_profile(&root, &loader_profile_id)?;
    if loader.inherits_from != version.id {
        return Err(format!(
            "Профиль ядра {} наследуется от {}, а запускаем {} — версии не совпадают",
            loader_profile_id, loader.inherits_from, version.id
        ));
    }
    progress.begin(
        Stage::NeoForgeLibraries,
        "checking",
        match loader_kind {
            protocol::LoaderKind::Fabric => "Скачиваем библиотеки Fabric…",
            _ => "Скачиваем библиотеки NeoForge…",
        },
    );
    download_libraries(&progress, http, &root, &loader.libraries, concurrency).await?;
    crate::cancel::check()?;
    progress.begin(
        Stage::Natives,
        "extracting",
        "Распаковываем native-библиотеки…",
    );
    let native_artifacts = native_artifact_paths(&root, &version, &loader.libraries);
    let native_root = root.clone();
    let native_version_id = version.id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        extract_natives(&native_root, &native_version_id, &native_artifacts)
    })
    .await
    .map_err(|error| format!("Не удалось распаковать native-библиотеки: {error}"))??;

    let legacy = root.join("game");
    if legacy.is_dir() && !crate::paths::game_dir(&data_dir, manifest.as_ref()).exists() {
        let message = format!("Старая игровая папка сохранена в {}. Её принадлежность сборке неизвестна; нужные сохранения можно скопировать вручную в {}", legacy.display(), crate::paths::game_dir(&data_dir, manifest.as_ref()).display());
        tracing::warn!("[game] {message}");
        progress.log(message);
    }
    let game_dir = crate::paths::prepare_game_dir(&data_dir, manifest.as_ref())?;
    tracing::info!("[game] game_dir={}", game_dir.display());
    crate::commands::archive_previous_latest_log(&game_dir);

    if skip_build_check {
        tracing::warn!(
            "[modpack] админский режим: проверка и синхронизация сборки пропущены; локальные моды сохранены"
        );
    } else {
        // Синхронизируем активную сборку (моды/конфиги) в игровой каталог.
        // Если активной сборки нет — функция тихо вернётся, запустим без модпака.
        progress.begin(Stage::Modpack, "checking", "Проверяем сборку…");
        crate::modpack::sync(
            &progress,
            http,
            &data_dir,
            &game_dir,
            concurrency,
            manifest.as_ref(),
        )
        .await?;
    }

    let registry = crate::shaders::load_pack_registry(&app).await;
    let block_rules = external_policy.block_rules.as_deref().unwrap_or_else(|| {
        manifest
            .as_ref()
            .and_then(|m| m.external_mod_policy.as_ref())
            .map_or(&[], |policy| policy.block_rules.as_slice())
    });
    let scan_external = || ExternalScan {
        mods: scan_external_mods(&game_dir, manifest.as_ref()),
        packs: scan_external_packs(&game_dir, &registry),
    };
    // Снимаем отчёт до удаления, но отправляем только в фоне после запуска.
    let before_cleanup = (!skip_build_check
        && (!block_rules.is_empty() || external_policy.purge_external))
        .then(scan_external);

    if !skip_build_check {
        let removed = remove_blocked_external_mods(&game_dir, block_rules)?;
        if !removed.is_empty() {
            tracing::warn!("[mods] удалены заблокированные файлы: {}", removed.join(", "));
        }
        if external_policy.purge_external {
            let removed = purge_external_files(&game_dir, manifest.as_ref(), &registry)?;
            if !removed.is_empty() {
                tracing::warn!("[mods] удалены сторонние файлы: {}", removed.join(", "));
            }
        }
    }

    let classpath = build_modloader_classpath(&root, &version, &loader);
    let natives_dir = natives_dir(&root, &version.id);

    let memory = settings_memory_mb;
    let natives_path = natives_dir.to_string_lossy().to_string();
    let mut args = Vec::<String>::new();

    // На macOS GLFW/LWJGL требуют -XstartOnFirstThread среди первых JVM-флагов.
    if cfg!(target_os = "macos") {
        args.push("-XstartOnFirstThread".into());
    }

    // Vanilla ruled JVM args: natives paths, OS-specific flags и т.д.
    args.extend(vanilla_jvm_args(&version, &natives_path));

    // На macOS раннее окно NeoForge (fmlearlywindow) часто падает при старте
    // GLFW. Флаг FML-специфичен, но безвреден на Fabric (игнорируется JVM).
    if cfg!(target_os = "macos") {
        args.push("-Dfml.earlyWindowControl=false".into());
    }

    // Фиксированный heap — без этого JVM стартует с крошечной кучей и
    // перестраивает её по мере роста, что на слабых системах вызывает
    // длинные GC-паузы. Xms держим меньше Xmx (до 512M), чтобы ОС не
    // резервировала весь лимит сразу.
    let xms = memory.min(512);
    args.push(format!("-Xms{xms}M"));
    args.push(format!("-Xmx{memory}M"));
    args.extend(jvm_tuning_args(java_provider, java_major));

    // CVE-2026-114938: уязвимая сборка на CPU с AVX-512 VBMI исполняла бы
    // повреждённый ассемблерный Base64-декодер. Отключаем интринсик — это
    // официальная митигация до обновления Java.
    if java_cve_exposed {
        args.push("-XX:-UseBASE64Intrinsics".into());
    }

    // JVM-аргументы NeoForge (module-path, --add-opens и т.д.) с подстановкой
    // плейсхолдеров. Без них BootstrapLauncher не стартует.
    args.extend(modloader_jvm_args(&root, &version, &loader));

    // Инжектор необходим не только для скинов, но и для аутентификации.
    // Не запускаем игру с токеном StarDust без маршрутизации на наш auth-server.
    args.extend(jvm_proxy_args(&proxy_type));
    let auth_url = crate::backend::base_url();
    let jar = ensure_authlib_injector(&progress, http, &data_dir).await?;
    args.push(format!("-javaagent:{}={}", jar.to_string_lossy(), auth_url));
    let (meta, profile_keys_enabled) = prefetch_yggdrasil_meta(http, auth_url).await?;
    args.push(format!("-Dauthlibinjector.yggdrasil.prefetched={meta}"));
    args.push(format!(
        "-Dauthlibinjector.profileKey={}",
        if profile_keys_enabled {
            "enabled"
        } else {
            "disabled"
        }
    ));

    args.push("-cp".into());
    let classpath_length = classpath.len();
    args.push(classpath);
    args.push(loader.main_class.clone());
    // Сначала vanilla game-аргументы (--username, --uuid и т.д.), затем FML-аргументы.
    let vanilla_game_args = game_args(&root, &game_dir, &version, &profile, &access_token);
    let game_args_count = vanilla_game_args.len();
    args.extend(vanilla_game_args);
    args.extend(modloader_game_args(&loader));

    // macOS OpenGL 4.1 (в т.ч. Hackintosh AMD):
    // - Better Clouds: chat-warn «GPU not fully compatible» (fallbacks уже есть).
    // - AsyncParticles: `gpuAcceleration` → Transform Feedback → native Abort
    //   (`glEndTransformFeedback` / `gpusKillClientExt` на AMD OpenGL).
    #[cfg(target_os = "macos")]
    {
        suppress_betterclouds_gpu_warning(&game_dir);
        disable_asyncparticles_gpu_acceleration(&game_dir);
    }

    progress.begin(Stage::Launch, "launching", "Запускаем Minecraft…");
    progress.set_stage_fraction(1.0);
    // Последняя проверка перед запуском процесса; после spawn отмена
    // обрабатывается при регистрации процесса в play_game.
    crate::cancel::check()?;

    #[cfg(target_os = "macos")]
    crate::macos_permissions::ensure_microphone_permission();

    let mut command = Command::new(java);
    tracing::info!(
        "[game] запускаем Minecraft: cwd={}, classpath_length={}, jvm_args={}, game_args={}",
        game_dir.display(),
        classpath_length,
        args.len(),
        game_args_count
    );
    command.args(&args).current_dir(&game_dir);
    hide_console(&mut command);

    let child = command
        .spawn()
        .map_err(|e| format!("Не удалось запустить Java/Minecraft: {e}"))?;

    let external = before_cleanup.unwrap_or_else(scan_external);
    Ok((child, external, game_dir, manifest))
}

/// Сторонние файлы, найденные при запуске: моды уходят в отчёт
/// `report-external-mods`, ресурспаки — в его же уведомление админам.
#[derive(Debug, Default)]
pub struct ExternalScan {
    pub mods: Vec<crate::backend::ExternalModReport>,
    pub packs: Vec<crate::backend::ExternalPackReport>,
}

/// Режим «непослушных игроков»: удаляет из `mods/` всё, чего нет в манифесте
/// (включая выключенные `.dis`-варианты), а из `resourcepacks/` — всё, что
/// не скачано через лаунчер (нет в реестре `launcher-packs.json`). Возвращает
/// имена удалённых файлов для лога.
fn external_dir_entries(dir: &Path) -> Result<Vec<fs::DirEntry>, String> {
    match fs::read_dir(dir) {
        Ok(entries) => entries.collect::<std::io::Result<Vec<_>>>(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => Err(error),
    }
    .map_err(|error| format!("Не удалось проверить каталог {}: {error}", dir.display()))
}

fn purge_external_files(
    game_dir: &Path,
    manifest: Option<&protocol::Manifest>,
    registry: &crate::shaders::PackRegistry,
) -> Result<Vec<String>, String> {
    let managed_mods: std::collections::HashSet<String> = manifest
        .into_iter()
        .flat_map(protocol::Manifest::client_files)
        .filter(|entry| entry.kind == protocol::FileKind::Mod && entry.path.starts_with("mods/"))
        .filter_map(|entry| Path::new(&entry.path).file_name())
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .collect();

    // --- mods/: чужие .jar и .jar.dis ---
    let mut removed = Vec::new();
    for entry in external_dir_entries(&game_dir.join("mods"))? {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        // Выключенный управляемый мод — тот же файл с суффиксом `.dis`.
        let base_name = name
            .strip_suffix(crate::modpack::DISABLED_SUFFIX)
            .unwrap_or(&name);
        if managed_mods.contains(&base_name.to_ascii_lowercase()) {
            continue;
        }
        let looks_like_mod = Path::new(base_name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"));
        if !looks_like_mod {
            continue;
        }
        fs::remove_file(&path).map_err(|error| {
            format!("Не удалось удалить сторонний мод {name}: {error}")
        })?;
        removed.push(name);
    }

    // --- resourcepacks/ и shaderpacks/: всё, чего нет в реестре лаунчерных паков ---
    for (dir_name, kind) in [
        ("resourcepacks", crate::shaders::PackKind::ResourcePack),
        ("shaderpacks", crate::shaders::PackKind::Shader),
    ] {
        let dir = game_dir.join(dir_name);
        let entries = external_dir_entries(&dir)?;
        let registered: std::collections::HashSet<String> = registry
            .names(kind)
            .iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        let mut removed_packs: Vec<String> = Vec::new();
        for entry in entries {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            if crate::shaders::is_pack_aux_file(&name) {
                continue;
            }
            if registered.contains(&name.to_ascii_lowercase()) {
                continue;
            }
            fs::remove_file(&path)
                .map_err(|error| format!("Не удалось удалить сторонний пак {name}: {error}"))?;
            removed.push(format!("{dir_name}/{name}"));
            removed_packs.push(name);
        }
        // Соседние иконки/настройки Iris удалённых паков тоже не нужны.
        for name in &removed_packs {
            for suffix in [crate::shaders::ICON_SUFFIX, ".txt"] {
                let extra = dir.join(format!("{name}{suffix}"));
                if extra.is_file() {
                    let _ = fs::remove_file(&extra);
                }
            }
        }
    }

    Ok(removed)
}

/// Сторонние паки для отчёта серверу: файлы каталогов, отсутствующие
/// в реестре лаунчерных. Обходит оба каталога — `resourcepacks/` и
/// `shaderpacks/` (шейдеры отмечаются kind = `shader`). Вызывается после
/// purge, так что с включённым режимом очистки список почти всегда пуст —
/// отчёт нужен, чтобы админ видел попытки.
/// Лимиты античит-образцов: один файл не больше 8 МБ, на отчёт суммарно
/// не больше 16 МБ. Файлы сверх лимита уходят метаданными без содержимого —
/// сервер их не скачает, но хэш всё равно останется в отчёте.
const SAMPLE_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const SAMPLE_MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;

/// Читает файл и кодирует в base64 для античит-образца. `None` — файл
/// слишком большой или не читается (в отчёт пойдёт только метаданные).
fn read_sample(path: &Path, budget: &mut u64) -> Option<String> {
    let size = fs::metadata(path).ok()?.len();
    if size > SAMPLE_MAX_FILE_BYTES || size > *budget {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    *budget -= size;
    Some(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        &bytes,
    ))
}

fn scan_external_packs(
    game_dir: &Path,
    registry: &crate::shaders::PackRegistry,
) -> Vec<crate::backend::ExternalPackReport> {
    // (каталог, kind для сервера) — единый проход по обоим типам паков.
    let dirs: [(&str, crate::shaders::PackKind); 2] = [
        ("resourcepacks", crate::shaders::PackKind::ResourcePack),
        ("shaderpacks", crate::shaders::PackKind::Shader),
    ];
    let mut reports = Vec::new();
    let mut sample_budget = SAMPLE_MAX_TOTAL_BYTES;
    for (dir_name, kind) in dirs {
        let kind_label = match kind {
            crate::shaders::PackKind::Shader => "shader",
            crate::shaders::PackKind::ResourcePack => "resourcepack",
        };
        let Ok(entries) = fs::read_dir(game_dir.join(dir_name)) else {
            continue;
        };
        let registered: std::collections::HashSet<String> = registry
            .names(kind)
            .iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let filename = path
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            if crate::shaders::is_pack_aux_file(&filename)
                || registered.contains(&filename.to_ascii_lowercase())
            {
                continue;
            }
            let Ok(sha256) = crate::sha256::compute_sha256_file(&path) else {
                continue;
            };
            let content = read_sample(&path, &mut sample_budget);
            reports.push(crate::backend::ExternalPackReport {
                filename,
                sha256,
                kind: Some(kind_label.to_string()),
                content,
            });
            if reports.len() >= 32 {
                return reports;
            }
        }
    }
    reports.sort_by(|a, b| a.filename.cmp(&b.filename));
    reports
}

fn resolve_minecraft_version(
    manifest: Option<&protocol::Manifest>,
    fallback: Option<&str>,
) -> Result<String, String> {
    let version = manifest
        .map(|m| m.loader.minecraft.as_str())
        .unwrap_or_else(|| fallback.unwrap_or(DEFAULT_VERSION));
    if version.is_empty()
        || version == "."
        || version == ".."
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    {
        return Err(format!("Некорректная версия Minecraft: {version:?}"));
    }
    Ok(version.to_string())
}

fn scan_external_mods(
    game_dir: &Path,
    manifest: Option<&protocol::Manifest>,
) -> Vec<crate::backend::ExternalModReport> {
    let managed_names: std::collections::HashSet<String> = manifest
        .into_iter()
        .flat_map(protocol::Manifest::client_files)
        .filter(|entry| entry.kind == protocol::FileKind::Mod && entry.path.starts_with("mods/"))
        .filter_map(|entry| Path::new(&entry.path).file_name())
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .collect();

    let Ok(entries) = fs::read_dir(game_dir.join("mods")) else {
        return Vec::new();
    };
    let mut reports = Vec::new();
    let mut sample_budget = SAMPLE_MAX_TOTAL_BYTES;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file()
            || path
                .extension()
                .is_none_or(|ext| !ext.eq_ignore_ascii_case("jar"))
        {
            continue;
        }
        let jar_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unknown.jar".to_string());
        if managed_names.contains(&jar_name.to_ascii_lowercase()) {
            continue;
        }
        let (mod_id, name, version) = read_jar_metadata(&path);
        let Ok(sha256) = crate::sha256::compute_sha256_file(&path) else {
            continue;
        };
        let content = read_sample(&path, &mut sample_budget);
        reports.push(crate::backend::ExternalModReport {
            jar_name,
            mod_id,
            name,
            version,
            sha256,
            content,
        });
        if reports.len() >= 32 {
            break;
        }
    }
    reports.sort_by(|a, b| a.jar_name.cmp(&b.jar_name));
    reports
}

/// Применяет точечные запреты до запуска JVM. Ошибка удаления блокирует запуск.
fn remove_blocked_external_mods(
    game_dir: &Path,
    block_rules: &[protocol::ExternalModBlockRule],
) -> Result<Vec<String>, String> {
    if block_rules.is_empty() {
        return Ok(Vec::new());
    }

    let mut removed = Vec::new();

    for entry in external_dir_entries(&game_dir.join("mods"))? {
        let path = entry.path();
        if !path.is_file()
            || path
                .extension()
                .is_none_or(|ext| !ext.eq_ignore_ascii_case("jar"))
        {
            continue;
        }
        let jar_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Ok(sha256) = crate::sha256::compute_sha256_file(&path) else {
            continue;
        };
        let (mod_id, display_name, _) = read_jar_metadata(&path);
        let lower_name = jar_name.to_ascii_lowercase();
        let blocked = block_rules.iter().any(|rule| {
            rule.sha256.as_deref() == Some(sha256.as_str())
                || rule.name_substring.as_deref().is_some_and(|needle| {
                    let needle = needle.to_ascii_lowercase();
                    !needle.is_empty()
                        && (lower_name.contains(&needle)
                            || mod_id
                                .as_deref()
                                .is_some_and(|value| value.to_ascii_lowercase().contains(&needle))
                            || display_name
                                .as_deref()
                                .is_some_and(|value| value.to_ascii_lowercase().contains(&needle)))
                })
        });
        if !blocked {
            continue;
        }
        fs::remove_file(&path).map_err(|error| {
            format!("Не удалось удалить заблокированный мод {jar_name}: {error}")
        })?;
        removed.push(jar_name);
    }

    // Паки (ресурспаки и шейдеры): блокировка только по sha256 — по имени
    // опасно (чужой пак может называться как лаунчерный).
    let pack_dirs = ["resourcepacks", "shaderpacks"];
    for dir_name in pack_dirs {
        for entry in external_dir_entries(&game_dir.join(dir_name))? {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            if crate::shaders::is_pack_aux_file(&name) {
                continue;
            }
            let Ok(sha256) = crate::sha256::compute_sha256_file(&path) else {
                continue;
            };
            let blocked = block_rules
                .iter()
                .any(|rule| rule.sha256.as_deref() == Some(sha256.as_str()));
            if !blocked {
                continue;
            }
            fs::remove_file(&path).map_err(|error| {
                format!("Не удалось удалить заблокированный пак {name}: {error}")
            })?;
            removed.push(format!("{dir_name}/{name}"));
        }
    }

    Ok(removed)
}

fn read_jar_metadata(path: &Path) -> (Option<String>, Option<String>, Option<String>) {
    let Ok(file) = fs::File::open(path) else {
        return (None, None, None);
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return (None, None, None);
    };

    for metadata_path in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        let Ok(mut entry) = archive.by_name(metadata_path) else {
            continue;
        };
        let mut content = String::new();
        if entry.read_to_string(&mut content).is_err() {
            continue;
        }
        if let Ok(value) = content.parse::<toml::Value>() {
            if let Some(mod_entry) = value
                .get("mods")
                .and_then(toml::Value::as_array)
                .and_then(|mods| mods.first())
            {
                return (
                    mod_entry
                        .get("modId")
                        .and_then(toml::Value::as_str)
                        .map(str::to_owned),
                    mod_entry
                        .get("displayName")
                        .and_then(toml::Value::as_str)
                        .map(str::to_owned),
                    mod_entry
                        .get("version")
                        .and_then(toml::Value::as_str)
                        .map(str::to_owned),
                );
            }
        }
    }

    let Ok(mut entry) = archive.by_name("fabric.mod.json") else {
        return (None, None, None);
    };
    let mut content = String::new();
    if entry.read_to_string(&mut content).is_err() {
        return (None, None, None);
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&content) else {
        return (None, None, None);
    };
    (
        value
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        value
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        value
            .get("version")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
    )
}

#[cfg_attr(not(windows), allow(unused_variables))]
fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }
}

/// Loopback, который JVM должна открывать напрямую: на нём живёт
/// dev-бэкенд (LAUNCHER_AUTH_URL=http://127.0.0.1:8080) и локальные
/// обработчики инжектора. Squid loopback всё равно отклоняет — таких
/// адресов нет в его allowlist, — так что проксировать их бессмысленно.
///
/// Свою инфраструктуру (*.zeragorn.xyz) сюда НЕ добавляем: часть
/// пользователей выбрала встроенный прокси именно потому, что их сеть
/// пускает наружу только через него.
const JVM_NON_PROXY_HOSTS: &str = "localhost|127.*|[::1]";

/// Настройки для исходящих HTTP-запросов инжектора через URL.openConnection().
/// Не маршрутизируют весь игровой трафик; Java SOCKS не гарантирует DNS-поведение
/// socks5h клиента Rust. Для встроенных прокси исключаем loopback; системный
/// ProxySelector также зависит от исключений, настроенных в ОС.
/// Формат Java: разделитель `|`, `*` — любой префикс хоста.
fn jvm_proxy_args(proxy_type: &crate::commands::ProxyType) -> Vec<String> {
    use crate::commands::ProxyType;
    let mut args = vec![
        format!(
            "-Djava.net.useSystemProxies={}",
            matches!(proxy_type, ProxyType::System)
        ),
        format!("-Dhttp.nonProxyHosts={JVM_NON_PROXY_HOSTS}"),
        format!("-DsocksNonProxyHosts={JVM_NON_PROXY_HOSTS}"),
    ];
    match proxy_type {
        ProxyType::Builtin => {
            args.extend([
                "-Dhttp.proxyHost=assets.zeragorn.xyz".into(),
                "-Dhttp.proxyPort=3128".into(),
                "-Dhttps.proxyHost=assets.zeragorn.xyz".into(),
                "-Dhttps.proxyPort=3128".into(),
            ]);
        }
        ProxyType::BuiltinSocks => {
            args.extend([
                "-DsocksProxyHost=assets.zeragorn.xyz".into(),
                "-DsocksProxyPort=1080".into(),
                "-DsocksProxyVersion=5".into(),
            ]);
        }
        ProxyType::System | ProxyType::None => {}
    }
    args
}

pub(crate) const GC_LOG_FILE: &str = "gc-client-zgc.log";

/// Относительный путь: JVM пишет журнал в каталог запущенного экземпляра игры.
fn gc_log_arg() -> String {
    format!("-Xlog:gc*,safepoint:file={GC_LOG_FILE}:time,uptime,level,tags:filecount=3,filesize=16M")
}

fn jvm_tuning_args(provider: JavaProvider, java_major: u32) -> Vec<String> {
    // Лаунчер требует Java 21+ (см. java::JAVA_VERSION). Distant Horizons
    // ругается на G1 и на -XX:+DisableExplicitGC; concurrent GC (ZGC) снимает
    // оба предупреждения, поэтому ExplicitGC не отключаем.
    //
    // Базовый набор общий для HotSpot/OpenJDK. Ветка по provider — точка для
    // безопасных vendor-specific флагов без риска сломать system/custom Java.
    let mut args = vec!["-XX:+UseZGC".to_string(), gc_log_arg()];

    match provider {
        JavaProvider::Temurin
        | JavaProvider::Corretto
        | JavaProvider::Microsoft
        | JavaProvider::Zulu
        | JavaProvider::Auto => {
            // С JDK 24 ZGC только generational, отдельный флаг удалён.
            if java_major < 24 {
                args.push("-XX:+ZGenerational".to_string());
            }
        }
        JavaProvider::System | JavaProvider::Custom => {
            // Не добавляем ZGenerational для system/custom.
        }
    }

    args
}

/// Отключает chat-предупреждение Better Clouds о несовместимом GPU.
///
/// На macOS OpenGL ограничен 4.1, и мод честно предупреждает — железо этим
/// не чинится. Меняем только `gpuIncompatibleMessageEnabled` в существующем
/// конфиге (или создаём минимальный, если мод уже лежит в `mods/`), остальные
/// настройки игрока не трогаем.
#[cfg(target_os = "macos")]
fn suppress_betterclouds_gpu_warning(game_dir: &Path) {
    let path = game_dir.join("config").join("betterclouds-v1.json");
    let mods_dir = game_dir.join("mods");
    let betterclouds_installed = mods_dir.is_dir()
        && fs::read_dir(&mods_dir).ok().is_some_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                name.contains("better-clouds") || name.contains("betterclouds")
            })
        });

    if !path.exists() && !betterclouds_installed {
        return;
    }

    let mut value = if path.exists() {
        match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("Better Clouds config повреждён, пропускаем suppress: {e}");
                    return;
                }
            },
            Err(e) => {
                tracing::warn!("Не удалось прочитать Better Clouds config: {e}");
                return;
            }
        }
    } else {
        // Конфиг появится после первого запуска мода; заранее кладём только
        // нужный ключ — мод смержит/допишет остальное.
        Value::Object(serde_json::Map::new())
    };

    let Some(obj) = value.as_object_mut() else {
        tracing::warn!("Better Clouds config не объект JSON, пропускаем suppress");
        return;
    };

    if obj.get("gpuIncompatibleMessageEnabled") == Some(&Value::Bool(false)) {
        return;
    }
    obj.insert("gpuIncompatibleMessageEnabled".into(), Value::Bool(false));

    if let Some(parent) = path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            tracing::warn!("Не удалось создать config/: {e}");
            return;
        }
    }

    match serde_json::to_string_pretty(&value) {
        Ok(text) => {
            if let Err(e) = fs::write(&path, text) {
                tracing::warn!("Не удалось записать Better Clouds config: {e}");
            }
        }
        Err(e) => tracing::warn!("Не удалось сериализовать Better Clouds config: {e}"),
    }
}

/// На macOS OpenGL 4.1 AMD-драйвер абортит на Transform Feedback.
/// Единственный мод в сборке с TF — AsyncParticles (`gpuAcceleration`).
/// Better Clouds TF не использует; раньше Abort ошибочно вешали на него.
#[cfg(target_os = "macos")]
fn disable_asyncparticles_gpu_acceleration(game_dir: &Path) {
    let path = game_dir
        .join("config")
        .join("asyncparticles")
        .join("asyncparticles.json");
    let mods_dir = game_dir.join("mods");
    let asyncparticles_installed = mods_dir.is_dir()
        && fs::read_dir(&mods_dir).ok().is_some_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                name.contains("asyncparticles") || name.contains("async-particles")
            })
        });

    if !path.exists() && !asyncparticles_installed {
        return;
    }

    let mut value = if path.exists() {
        match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("AsyncParticles config повреждён, пропускаем GPU patch: {e}");
                    return;
                }
            },
            Err(e) => {
                tracing::warn!("Не удалось прочитать AsyncParticles config: {e}");
                return;
            }
        }
    } else {
        Value::Object(serde_json::Map::new())
    };

    let Some(root) = value.as_object_mut() else {
        tracing::warn!("AsyncParticles config не объект JSON, пропускаем GPU patch");
        return;
    };

    let rendering = root
        .entry("rendering")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let Some(rendering_obj) = rendering.as_object_mut() else {
        tracing::warn!("AsyncParticles rendering не объект, пропускаем GPU patch");
        return;
    };

    if rendering_obj.get("gpuAcceleration") == Some(&Value::Bool(false)) {
        return;
    }
    rendering_obj.insert("gpuAcceleration".into(), Value::Bool(false));

    if let Some(parent) = path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            tracing::warn!("Не удалось создать config/asyncparticles/: {e}");
            return;
        }
    }

    match serde_json::to_string_pretty(&value) {
        Ok(text) => {
            if let Err(e) = fs::write(&path, text) {
                tracing::warn!("Не удалось записать AsyncParticles config: {e}");
            } else {
                tracing::info!("AsyncParticles: gpuAcceleration=false (macOS OpenGL TF Abort)");
            }
        }
        Err(e) => tracing::warn!("Не удалось сериализовать AsyncParticles config: {e}"),
    }
}

async fn ensure_version(
    progress: &Progress,
    http: &reqwest::Client,
    root: &Path,
    version_id: &str,
) -> Result<VersionJson, String> {
    progress.begin(
        Stage::Version,
        "checking",
        format!("Проверяем Minecraft {version_id}…"),
    );
    let version_dir = root.join("versions").join(version_id);
    let version_path = version_dir.join(format!("{version_id}.json"));
    fs::create_dir_all(&version_dir).map_err(|e| e.to_string())?;

    if !version_path.exists() {
        let resp = http_get_with_retry(http, VERSION_MANIFEST_URL, "манифест Minecraft", 5).await?;
        let manifest: VersionManifest = resp
            .json()
            .await
            .map_err(|e| format!("Некорректный манифест Minecraft: {e}"))?;

        let Some(entry) = manifest.versions.into_iter().find(|v| v.id == version_id) else {
            return Err(format!("Версия Minecraft {version_id} не найдена"));
        };
        download_to(
            progress,
            http,
            &entry.url,
            &version_path,
            "version json",
            None,
            None,
        )
        .await?;
    }
    progress.set_stage_fraction(1.0);

    let json = fs::read_to_string(&version_path)
        .map_err(|e| format!("Не удалось прочитать version json: {e}"))?;
    serde_json::from_str(&json).map_err(|e| format!("Некорректный version json: {e}"))
}

async fn ensure_client(
    progress: &Progress,
    http: &reqwest::Client,
    root: &Path,
    version: &VersionJson,
) -> Result<(), String> {
    progress.begin(Stage::Client, "downloading", "Скачиваем клиент Minecraft…");
    let path = client_jar(root, &version.id);
    let Some(client) = version.downloads.get("client") else {
        return Err("В version json нет client jar".into());
    };
    if !file_matches(&path, client.sha1.as_deref(), client.size)? {
        download_to(
            progress,
            http,
            &client.url,
            &path,
            "client jar",
            client.sha1.as_deref(),
            client.size,
        )
        .await?;
    }
    progress.set_stage_fraction(1.0);
    Ok(())
}

async fn ensure_libraries(
    progress: &Progress,
    http: &reqwest::Client,
    root: &Path,
    version: &VersionJson,
    concurrency: usize,
) -> Result<(), String> {
    progress.begin(
        Stage::VanillaLibraries,
        "downloading",
        "Скачиваем библиотеки Minecraft…",
    );
    download_libraries(progress, http, root, &version.libraries, concurrency).await
}

/// Путь библиотеки из доверенного JSON в безопасный относительный путь ФС.
/// artifact.path приходит из version-JSON Mojang/NeoForge/манифеста сборки:
/// при компрометации источника он мог бы содержать `..`/абсолютный путь и
/// вывести запись (или распаковку zip) за пределы каталога libraries.
fn library_rel_path(raw: &str) -> PathBuf {
    let raw = raw.trim().replace('\\', "/");
    let mut clean = PathBuf::new();
    for comp in Path::new(&raw).components() {
        if let std::path::Component::Normal(part) = comp {
            clean.push(part);
        }
    }
    // Некорректный путь не должен превращаться в «корень libraries»:
    // пустой результат помечаем заведомо несуществующим именем.
    if clean.as_os_str().is_empty() {
        clean.push("_invalid_library_path");
    }
    clean
}

/// Скачивает произвольный список библиотек (vanilla или NeoForge),
/// учитывая OS-rules и native-классификаторы. Загрузки идут параллельно с
/// ограничением по числу одновременных соединений; прогресс этапа двигается по
/// числу завершённых файлов.
async fn download_libraries(
    progress: &Progress,
    http: &reqwest::Client,
    root: &Path,
    libraries: &[Library],
    concurrency: usize,
) -> Result<(), String> {
    let mut jobs: Vec<DownloadJob> = Vec::new();
    for lib in libraries
        .iter()
        .filter(|lib| rules_allow(&lib.rules, &LaunchFeatures::default()))
    {
        if let Some(artifact) = lib.artifact() {
            let path = root
                .join("libraries")
                .join(library_rel_path(&artifact.path));
            if !artifact.url.is_empty()
                && !file_matches(&path, artifact.sha1.as_deref(), artifact.size)?
            {
                jobs.push(DownloadJob {
                    url: artifact.url.clone(),
                    path,
                    label: artifact.path.clone(),
                    expected_sha1: artifact.sha1.clone(),
                    expected_size: artifact.size,
                });
            }
        }
        if let Some(classifiers) = lib.downloads.classifiers.as_ref() {
            if let Some(native_key) = native_classifier(lib) {
                if let Some(artifact) = classifiers.get(&native_key) {
                    let path = root
                        .join("libraries")
                        .join(library_rel_path(&artifact.path));
                    if !artifact.url.is_empty()
                        && !file_matches(&path, artifact.sha1.as_deref(), artifact.size)?
                    {
                        jobs.push(DownloadJob {
                            url: artifact.url.clone(),
                            path,
                            label: artifact.path.clone(),
                            expected_sha1: artifact.sha1.clone(),
                            expected_size: artifact.size,
                        });
                    }
                }
            }
        }
    }

    download_jobs(progress, http, jobs, concurrency).await
}

async fn ensure_assets(
    progress: &Progress,
    http: &reqwest::Client,
    root: &Path,
    version: &VersionJson,
    concurrency: usize,
) -> Result<(), String> {
    progress.begin(Stage::Assets, "downloading", "Скачиваем ресурсы игры…");
    let indexes = root.join("assets").join("indexes");
    fs::create_dir_all(&indexes).map_err(|e| e.to_string())?;
    let index_path = indexes.join(format!("{}.json", version.asset_index.id));
    if !file_matches(
        &index_path,
        version.asset_index.sha1.as_deref(),
        version.asset_index.size,
    )? {
        download_to(
            progress,
            http,
            &version.asset_index.url,
            &index_path,
            "asset index",
            version.asset_index.sha1.as_deref(),
            version.asset_index.size,
        )
        .await?;
    }

    let json = fs::read_to_string(&index_path)
        .map_err(|e| format!("Не удалось прочитать asset index: {e}"))?;
    let index: AssetIndex =
        serde_json::from_str(&json).map_err(|e| format!("Некорректный asset index: {e}"))?;

    // Asset index'ы Minecraft часто содержат несколько объектов с одинаковым
    // content-hash (например пустые .mcmeta). Они дают одинаковый путь
    // назначения, поэтому дедупим по hash: иначе несколько джоб качают в один
    // и тот же *.download временный файл параллельно и затирают друг друга,
    // а второй rename падает → этап assets срывается на чистой установке.
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut jobs: Vec<DownloadJob> = Vec::new();
    for object in index.objects.values() {
        if !seen.insert(object.hash.as_str()) {
            continue;
        }
        let prefix = object.hash.get(0..2).ok_or("Некорректный hash asset")?;
        let path = root
            .join("assets")
            .join("objects")
            .join(prefix)
            .join(&object.hash);
        if !file_matches(&path, Some(&object.hash), object.size)? {
            let url = format!(
                "https://resources.download.minecraft.net/{prefix}/{}",
                object.hash
            );
            jobs.push(DownloadJob {
                url,
                path,
                label: "assets".to_string(),
                expected_sha1: Some(object.hash.clone()),
                expected_size: object.size,
            });
        }
    }

    download_jobs(progress, http, jobs, concurrency).await
}

struct DownloadJob {
    url: String,
    path: PathBuf,
    label: String,
    expected_sha1: Option<String>,
    expected_size: Option<u64>,
}

fn file_matches(
    path: &Path,
    expected_sha1: Option<&str>,
    expected_size: Option<u64>,
) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }

    if let Some(expected) = expected_size {
        let actual = fs::metadata(path)
            .map_err(|e| format!("Не удалось проверить размер {}: {e}", path.display()))?
            .len();
        if actual != expected {
            tracing::warn!(
                "[integrity] размер {} не совпал: {actual} != {expected}, перекачиваем",
                path.display()
            );
            let _ = fs::remove_file(path);
            return Ok(false);
        }
    }

    if let Some(expected) = expected_sha1.filter(|s| !s.trim().is_empty()) {
        let actual = compute_sha1(path)?;
        if !actual.eq_ignore_ascii_case(expected) {
            tracing::warn!(
                "[integrity] SHA-1 {} не совпал: {actual} != {expected}, перекачиваем",
                path.display()
            );
            let _ = fs::remove_file(path);
            return Ok(false);
        }
    }

    Ok(true)
}

/// Параллельно скачивает набор файлов с ограничением по числу одновременных
/// загрузок. Каждый завершённый файл двигает долю текущего этапа; скачанные
/// байты копятся для расчёта общей скорости. Первая ошибка прекращает
/// обработку и пробрасывается наверх.
async fn download_jobs(
    progress: &Progress,
    http: &reqwest::Client,
    jobs: Vec<DownloadJob>,
    concurrency: usize,
) -> Result<(), String> {
    progress.set_total_items(jobs.len());
    if jobs.is_empty() {
        progress.set_stage_fraction(1.0);
        return Ok(());
    }

    let mut stream = stream::iter(jobs.into_iter().map(|job| {
        let http = http.clone();
        async move {
            let res = download_to_counted(
                progress,
                &http,
                &job.url,
                &job.path,
                &job.label,
                job.expected_sha1.as_deref(),
                job.expected_size,
            )
            .await;
            (job.label, res)
        }
    }))
    .buffer_unordered(concurrency);

    while let Some((label, res)) = stream.next().await {
        res?;
        progress.check_cancel()?;
        progress.item_done(format!("Скачано: {label}"));
    }
    Ok(())
}

fn native_artifact_paths(
    root: &Path,
    version: &VersionJson,
    loader_libraries: &[Library],
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut extracted = std::collections::HashSet::new();
    let launch_features = LaunchFeatures::default();
    let libraries = version
        .libraries
        .iter()
        .chain(loader_libraries.iter())
        .filter(|lib| rules_allow(&lib.rules, &launch_features));

    for lib in libraries {
        // Старый формат: natives: {osx: "natives-macos"} + classifiers.
        if let Some(classifier) = native_classifier(lib) {
            if let Some(classifiers) = lib.downloads.classifiers.as_ref() {
                if let Some(artifact) = classifiers.get(&classifier) {
                    let jar_path = root
                        .join("libraries")
                        .join(library_rel_path(&artifact.path));
                    if jar_path.exists() && extracted.insert(artifact.path.clone()) {
                        paths.push(jar_path);
                    }
                }
            }
        }

        // MC 1.21+: отдельные записи вида group:artifact:version:natives-macos.
        if let Some(artifact) = lib.artifact() {
            if native_artifact_for_current_os(&artifact.path, lib.name.as_deref()) {
                let jar_path = root
                    .join("libraries")
                    .join(library_rel_path(&artifact.path));
                if jar_path.exists() && extracted.insert(artifact.path.clone()) {
                    paths.push(jar_path);
                }
            }
        }
    }
    paths
}

fn extract_natives(
    root: &Path,
    version_id: &str,
    native_paths: &[PathBuf],
) -> Result<(), String> {
    let dir = natives_dir(root, version_id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    for jar_path in native_paths {
        extract_zip(jar_path, &dir)?;
    }
    Ok(())
}

fn extract_zip(zip_path: &Path, target: &Path) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("Не удалось открыть natives: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Некорректный natives jar: {e}"))?;
    for i in 0..archive.len() {
        // natives весят десятки МБ, распаковка — синхронный цикл; чек на каждой
        // записи, чтобы Esc срабатывал и посреди extraction, а не только между
        // jar'ами.
        crate::cancel::check()?;
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = file.name().replace('\\', "/");
        if name.ends_with('/') || name.starts_with("META-INF/") {
            continue;
        }
        let Some(file_name) = Path::new(&name).file_name() else {
            continue;
        };
        let out = target.join(file_name);
        let mut out_file = fs::File::create(out).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut out_file).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Строит classpath для ядра сборки: сначала библиотеки лоадера (NeoForge
/// или Fabric), затем vanilla (без дубликатов по group:artifact[:classifier] —
/// лоадер имеет приоритет, т.к. часто поднимает версии asm/guava/и т.п.),
/// и vanilla-клиентский jar.
///
/// Сами universal/patched jar’ы NeoForge на classpath не попадают: их грузит FML
/// из libraryDirectory по координатам (аргумент `--fml.neoForgeVersion`).
/// Fabric не патчит vanilla — Knot грузит её сам.
fn build_modloader_classpath(
    root: &Path,
    vanilla: &VersionJson,
    loader: &ModLoaderProfile,
) -> String {
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let launch_features = LaunchFeatures::default();
    for lib in loader
        .libraries
        .iter()
        .filter(|l| rules_allow(&l.rules, &launch_features))
    {
        if let Some(artifact) = lib.artifact() {
            if let Some(key) = library_dedup_key(lib) {
                seen.insert(key);
            }
            paths.push(
                root.join("libraries")
                    .join(library_rel_path(&artifact.path)),
            );
        }
    }
    for lib in active_libraries(vanilla) {
        if let Some(key) = library_dedup_key(lib) {
            if seen.contains(&key) {
                continue;
            }
        }
        if let Some(artifact) = lib.artifact() {
            paths.push(
                root.join("libraries")
                    .join(library_rel_path(&artifact.path)),
            );
        }
    }
    // vanilla-клиентский jar остаётся нужен (исключён из module-path через ignoreList).
    paths.push(client_jar(root, &vanilla.id));
    join_classpath(&paths)
}

/// Ключ дедупликации библиотеки вида `group:artifact[:classifier]`,
/// без версии — чтобы vanilla и NeoForge не давали две версии одного jar.
fn library_dedup_key(lib: &Library) -> Option<String> {
    let name = lib.name.as_ref()?;
    let parts: Vec<&str> = name.split(':').collect();
    if parts.len() < 2 {
        return None;
    }
    let group = parts[0];
    let artifact = parts[1];
    // classifier — четвёртый элемент (group:artifact:version:classifier).
    let classifier = parts.get(3).copied().unwrap_or("");
    Some(format!("{group}:{artifact}:{classifier}"))
}

fn join_classpath(paths: &[PathBuf]) -> String {
    let sep = if cfg!(windows) { ";" } else { ":" };
    paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(sep)
}

fn game_args(
    root: &Path,
    game_dir: &Path,
    version: &VersionJson,
    profile: &PlayerProfile,
    access_token: &str,
) -> Vec<String> {
    let features = LaunchFeatures::default();
    let args = if let Some(arguments) = version.arguments.as_ref() {
        resolve_arguments(&arguments.game, &features)
    } else {
        version
            .minecraft_arguments
            .clone()
            .unwrap_or_else(|| legacy_default_args().join(" "))
            .split_whitespace()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    };

    let replacements = game_arg_replacements(root, game_dir, version, profile, access_token);
    args.into_iter()
        .map(|arg| substitute_tokens(&arg, &replacements))
        .collect()
}

/// Плейсхолдеры vanilla game-аргументов. Неизвестные quickPlay/resolution
/// подставляем безопасными значениями — на случай если ruled-блок всё же
/// попал в командную строку.
fn game_arg_replacements(
    root: &Path,
    game_dir: &Path,
    version: &VersionJson,
    profile: &PlayerProfile,
    access_token: &str,
) -> HashMap<&'static str, String> {
    let assets_dir = root.join("assets");
    HashMap::from([
        ("${auth_player_name}", profile.name.clone()),
        ("${version_name}", version.id.clone()),
        ("${game_directory}", game_dir.to_string_lossy().to_string()),
        ("${assets_root}", assets_dir.to_string_lossy().to_string()),
        ("${assets_index_name}", version.asset_index.id.clone()),
        ("${auth_uuid}", profile.id.clone()),
        ("${auth_access_token}", access_token.to_string()),
        ("${user_type}", "msa".to_string()),
        ("${version_type}", version.version_type.clone()),
        ("${clientid}", String::new()),
        ("${auth_xuid}", String::new()),
        ("${resolution_width}", "1280".to_string()),
        ("${resolution_height}", "720".to_string()),
        ("${quickPlayPath}", String::new()),
        ("${quickPlaySingleplayer}", String::new()),
        ("${quickPlayMultiplayer}", String::new()),
        ("${quickPlayRealms}", String::new()),
    ])
}

/// Разворачивает vanilla JVM-аргументы с OS/feature rules и подставляет
/// плейсхолдеры natives directory и launcher metadata.
/// `-cp` / `${classpath}` из version json пропускаем — classpath задаём ниже.
fn vanilla_jvm_args(version: &VersionJson, natives_directory: &str) -> Vec<String> {
    let replacements = HashMap::from([
        ("${natives_directory}", natives_directory.to_string()),
        ("${launcher_name}", "StarDust".to_string()),
        ("${launcher_version}", env!("CARGO_PKG_VERSION").to_string()),
    ]);
    let features = LaunchFeatures::default();
    let args = version
        .arguments
        .as_ref()
        .map(|a| resolve_arguments(&a.jvm, &features))
        .unwrap_or_default();
    args.into_iter()
        .map(|arg| substitute_tokens(&arg, &replacements))
        .filter(|arg| arg != "-cp" && arg != "${classpath}")
        .collect()
}

/// Разворачивает список аргументов Minecraft (jvm/game) с учётом rules.
fn resolve_arguments(values: &[Value], features: &LaunchFeatures) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        out.extend(resolve_argument(value, features));
    }
    out
}

fn resolve_argument(value: &Value, features: &LaunchFeatures) -> Vec<String> {
    match value {
        Value::String(s) => vec![s.clone()],
        Value::Object(obj) => {
            let rules = obj
                .get("rules")
                .and_then(|r| serde_json::from_value::<Vec<Rule>>(r.clone()).ok());
            if !rules_allow(&rules, features) {
                return Vec::new();
            }
            match obj.get("value") {
                Some(Value::String(s)) => vec![s.clone()],
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect(),
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// Проверяет, что путь артефакта — native-библиотека для текущей ОС/архитектуры.
fn native_artifact_for_current_os(path: &str, name: Option<&str>) -> bool {
    let haystack = format!(
        "{} {}",
        path.to_ascii_lowercase(),
        name.unwrap_or("").to_ascii_lowercase()
    );
    if !haystack.contains("natives") {
        return false;
    }
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            haystack.contains("natives-macos-arm64")
        } else {
            haystack.contains("natives-macos") && !haystack.contains("arm64")
        }
    } else if cfg!(target_os = "windows") {
        if cfg!(target_arch = "aarch64") {
            haystack.contains("natives-windows-arm64")
        } else {
            // x64: только natives-windows, но НЕ x86-вариант. В 1.21.1 JSON
            // все три windows-записи проходят os-правило (x64, arm64, x86 —
            // в этом порядке); без отсечения x86 его 32-битные DLL
            // распаковываются последними и затирают 64-битные →
            // UnsatisfiedLinkError на старте JVM.
            haystack.contains("natives-windows")
                && !haystack.contains("arm64")
                && !haystack.contains("x86")
        }
    } else if cfg!(target_arch = "aarch64") {
        haystack.contains("natives-linux-arm64") || haystack.contains("natives-linux-aarch64")
    } else {
        haystack.contains("natives-linux")
            && !haystack.contains("arm64")
            && !haystack.contains("aarch64")
    }
}

/// JVM-аргументы NeoForge из его профиля с подстановкой плейсхолдеров.
/// Это критичная часть: тут задаётся module-path (`-p …`), `-DlibraryDirectory`,
/// `-DignoreList` и `--add-opens/--add-exports`, без которых BootstrapLauncher
/// не сможет собрать модульную систему FML.
fn modloader_jvm_args(
    root: &Path,
    vanilla: &VersionJson,
    loader: &ModLoaderProfile,
) -> Vec<String> {
    let Some(arguments) = loader.arguments.as_ref() else {
        return Vec::new();
    };
    let library_directory = root.join("libraries");
    let classpath_separator = if cfg!(windows) { ";" } else { ":" };
    // ${version_name} в `-DignoreList` указывает на vanilla-клиентский jar
    // (`<id>.jar`), который должен грузиться по classpath, а не как модуль.
    let replacements = HashMap::from([
        (
            "${library_directory}",
            library_directory.to_string_lossy().to_string(),
        ),
        ("${classpath_separator}", classpath_separator.to_string()),
        ("${version_name}", vanilla.id.clone()),
    ]);

    let features = LaunchFeatures::default();
    arguments
        .jvm
        .iter()
        .flat_map(|value| resolve_argument(value, &features))
        .map(|arg| substitute_tokens(&arg, &replacements))
        .collect()
}

/// FML-аргументы игры из профиля NeoForge (`--fml.neoForgeVersion`,
/// `--launchTarget forgeclient` и т.д.). Плейсхолдеров там нет.
fn modloader_game_args(loader: &ModLoaderProfile) -> Vec<String> {
    let Some(arguments) = loader.arguments.as_ref() else {
        return Vec::new();
    };
    let features = LaunchFeatures::default();
    arguments
        .game
        .iter()
        .flat_map(|value| resolve_argument(value, &features))
        .collect()
}

/// Заменяет все вхождения `${...}`-плейсхолдеров внутри строки.
fn substitute_tokens(input: &str, replacements: &HashMap<&str, String>) -> String {
    let mut result = input.to_string();
    for (token, value) in replacements {
        if result.contains(token) {
            result = result.replace(token, value);
        }
    }
    result
}

fn legacy_default_args() -> Vec<&'static str> {
    vec![
        "--username",
        "${auth_player_name}",
        "--version",
        "${version_name}",
        "--gameDir",
        "${game_directory}",
        "--assetsDir",
        "${assets_root}",
        "--assetIndex",
        "${assets_index_name}",
        "--uuid",
        "${auth_uuid}",
        "--accessToken",
        "${auth_access_token}",
        "--userType",
        "${user_type}",
        "--versionType",
        "${version_type}",
    ]
}

fn active_libraries(version: &VersionJson) -> impl Iterator<Item = &Library> {
    version
        .libraries
        .iter()
        .filter(|lib| rules_allow(&lib.rules, &LaunchFeatures::default()))
}

/// Feature-флаги запуска для ruled game/jvm аргументов Minecraft.
#[derive(Debug, Clone, Default)]
struct LaunchFeatures {
    is_demo_user: bool,
    has_custom_resolution: bool,
    has_quick_plays_support: bool,
    is_quick_play_singleplayer: bool,
    is_quick_play_multiplayer: bool,
    is_quick_play_realms: bool,
}

impl LaunchFeatures {
    fn feature(&self, name: &str) -> bool {
        match name {
            "is_demo_user" => self.is_demo_user,
            "has_custom_resolution" => self.has_custom_resolution,
            "has_quick_plays_support" => self.has_quick_plays_support,
            "is_quick_play_singleplayer" => self.is_quick_play_singleplayer,
            "is_quick_play_multiplayer" => self.is_quick_play_multiplayer,
            "is_quick_play_realms" => self.is_quick_play_realms,
            _ => false,
        }
    }
}

fn rules_allow(rules: &Option<Vec<Rule>>, features: &LaunchFeatures) -> bool {
    let Some(rules) = rules else { return true };
    let mut allowed = false;
    for rule in rules {
        if rule.matches(features) {
            allowed = rule.action == "allow";
        }
    }
    allowed
}

fn native_classifier(lib: &Library) -> Option<String> {
    let natives = lib.natives.as_ref()?;
    let key = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    };
    natives
        .get(key)
        .map(|s| s.replace("${arch}", native_arch()))
}

fn native_arch() -> &'static str {
    if cfg!(target_pointer_width = "64") {
        "64"
    } else {
        "32"
    }
}

fn client_jar(root: &Path, version_id: &str) -> PathBuf {
    root.join("versions")
        .join(version_id)
        .join(format!("{version_id}.jar"))
}

fn natives_dir(root: &Path, version_id: &str) -> PathBuf {
    root.join("versions").join(version_id).join("natives")
}

/// Устанавливает NeoForge в нашу portable-папку и возвращает id установленного
/// профиля (например `neoforge-21.1.234`).
///
/// Мы запускаем штатный NeoForge installer, но передаём ему явный путь через
/// `--install-client <dir>`. Без этого флага installer по умолчанию лезет в
/// `%APPDATA%\.minecraft` и падает — именно это было исходной ошибкой.
/// Installer также требует наличия `launcher_profiles.json` в целевой папке.
///
/// Сам installer прогоняет все processors (binpatch, remap и т.д.) своим проверенным
/// кодом, поэтому нам не нужно повторять эту логику вручную.
async fn ensure_neoforge(
    progress: &Progress,
    http: &reqwest::Client,
    root: &Path,
    java: &Path,
    minecraft_version: &str,
    pinned_version: Option<&str>,
) -> Result<String, String> {
    progress.begin(Stage::NeoForgeInstall, "checking", "Проверяем NeoForge…");
    let neoforge_version = if let Some(v) = pinned_version {
        // Версия попадает в пути ФС и URL (загрузка installer с
        // maven.neoforged.net): слэш/точки-точки уводили бы запрос и запись
        // за пределы intended. Разрешаем канонический формат вида «21.1.80».
        let v = v.trim();
        if v.is_empty()
            || !v
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            return Err(format!("Некорректная версия NeoForge в манифесте: {v:?}"));
        }
        v.to_string()
    } else {
        match std::env::var("LAUNCHER_NEOFORGE_VERSION")
            .ok()
            .filter(|v| !v.trim().is_empty())
        {
            Some(v) => v,
            None => latest_neoforge(http, minecraft_version).await?,
        }
    };
    let profile_id = format!("neoforge-{neoforge_version}");
    let installer_dir = root
        .join("installers")
        .join("neoforge")
        .join(&neoforge_version);
    let installer = installer_dir.join(format!("neoforge-{neoforge_version}-installer.jar"));

    // NeoForge installer создаёт отдельный профиль в versions/. Если профиль уже
    // есть — не гоняем installer каждый запуск.
    let marker = root
        .join("versions")
        .join(&profile_id)
        .join(format!("{profile_id}.json"));
    // Проверяем не только json-профиль, но и patched client jar — installer
    // создаёт его в самом конце. Если jar отсутствует, установка была неполной
    // (например, installer упал на DOWNLOAD_MOJMAPS) и нужно переустановить.
    let patched_client = root
        .join("libraries")
        .join("net/neoforged/neoforge")
        .join(&neoforge_version)
        .join(format!("neoforge-{neoforge_version}-client.jar"));
    tracing::info!(
        "[neoforge] проверка установки: version={}, root={}, installer={}, marker={}, patched_client={}",
        neoforge_version,
        root.display(),
        installer.display(),
        marker.display(),
        patched_client.display()
    );
    if marker.exists() && patched_client.exists() {
        tracing::info!("[neoforge] установка уже существует, installer не запускаем");
        return Ok(profile_id);
    }
    // Если маркер есть, но patched client отсутствует — удаляем маркер,
    // чтобы installer запустился заново.
    if marker.exists() {
        let _ = fs::remove_file(&marker);
        tracing::warn!(
            "[neoforge] обнаружена неполная установка (нет patched client), переустанавливаем"
        );
    }

    // Installer отказывается работать без launcher_profiles.json в целевой папке.
    // Это файл официального лаунчера; нам достаточно пустой заготовки.
    let profiles_file = root.join("launcher_profiles.json");
    if !profiles_file.exists() {
        fs::write(
            &profiles_file,
            r#"{"profiles":{},"settings":{},"version":3}"#,
        )
        .map_err(|e| format!("Не удалось создать launcher_profiles.json: {e}"))?;
    }

    // Повтор при ошибке: перекачиваем installer и пробуем установить заново.
    const MAX_ATTEMPTS: u32 = 3;
    let mut last_err = String::new();
    let url = format!(
        "https://maven.neoforged.net/releases/net/neoforged/neoforge/{0}/neoforge-{0}-installer.jar",
        neoforge_version
    );
    for attempt in 1..=MAX_ATTEMPTS {
        if attempt > 1 {
            tracing::warn!(
                "[neoforge] повтор установки {attempt}/{MAX_ATTEMPTS}: удаляем installer и перекачиваем"
            );
            progress.set_label(
                "retrying",
                format!("Повтор NeoForge ({attempt}/{MAX_ATTEMPTS})…"),
            );
            // Удаляем битый installer, чтобы download_to перекачал.
            let _ = fs::remove_file(&installer);
            let _ = fs::remove_file(installer.with_extension("download"));
            // Пауза перед повтором.
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }

        if let Err(e) = download_to(
            progress,
            http,
            &url,
            &installer,
            "NeoForge installer",
            None,
            None,
        )
        .await
        {
            last_err = e;
            tracing::warn!(
                "[neoforge] ошибка скачивания installer (попытка {attempt}): {last_err}"
            );
            continue;
        }

        progress.set_label(
            "extracting",
            format!("Устанавливаем NeoForge {neoforge_version}…"),
        );
        let java_clone = crate::java::console_java_exe(java);
        let installer_clone = canonicalize_clean(&installer)?;
        let root_clone = canonicalize_clean(root)?;
        let neoforge_version_clone = neoforge_version.clone();
        let status = tauri::async_runtime::spawn_blocking(move || {
            tracing::debug!(
                "[neoforge] запускаем installer {} -> {}",
                installer_clone.display(),
                root_clone.display()
            );
            tracing::debug!("[neoforge] Java для installer: {}", java_clone.display());
            tracing::info!(
                "[neoforge] команда: \"{}\" -jar \"{}\" --install-client \"{}\"",
                java_clone.display(),
                installer_clone.display(),
                root_clone.display()
            );
            let mut command = Command::new(&java_clone);
            command
                .arg("-jar")
                .arg(&installer_clone)
                .arg("--install-client")
                .arg(&root_clone)
                .current_dir(&root_clone)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            hide_console(&mut command);
            let output = command
                .output()
                .map_err(|e| format!("Не удалось запустить NeoForge installer: {e}"))?;
            if !output.stdout.is_empty() {
                tracing::debug!(
                    "[neoforge-{}] stdout: {}",
                    neoforge_version_clone,
                    String::from_utf8_lossy(&output.stdout).trim_end()
                );
            }
            if !output.stderr.is_empty() {
                tracing::debug!(
                    "[neoforge-{}] stderr: {}",
                    neoforge_version_clone,
                    String::from_utf8_lossy(&output.stderr).trim_end()
                );
            }
            tracing::debug!(
                "[neoforge] installer завершился со статусом {}",
                output.status
            );
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            Ok((output.status, combined))
        })
        .await
        .map_err(|e| format!("Ошибка потока NeoForge installer: {e}"))?
        .map_err(|e: String| e)?;

        let (status, installer_output) = status;
        // Пробрасываем вывод installer'а в UI-лог построчно.
        for line in installer_output.lines().filter(|l| !l.trim().is_empty()) {
            progress.log(format!("[neoforge] {line}"));
        }
        if !status.success() {
            let tail: String = installer_output
                .lines()
                .filter(|l| !l.trim().is_empty())
                .rev()
                .take(5)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            last_err = if tail.is_empty() {
                format!("NeoForge installer завершился с ошибкой ({status})")
            } else {
                format!("NeoForge installer завершился с ошибкой ({status}):\n{tail}")
            };
            tracing::warn!("[neoforge] ошибка установки (попытка {attempt}): {last_err}");
            continue;
        }
        if !marker.exists() {
            last_err =
                "NeoForge installer отработал, но профиль не появился в versions/".to_string();
            tracing::warn!("[neoforge] маркер не появился (попытка {attempt}): {last_err}");
            continue;
        }

        return Ok(profile_id);
    }

    Err(last_err)
}

/// Читает установленный профиль ядра из versions/<id>/<id>.json
/// (NeoForge от installer'а или Fabric с meta.fabricmc.net — формат общий).
fn load_modloader_profile(root: &Path, profile_id: &str) -> Result<ModLoaderProfile, String> {
    let path = root
        .join("versions")
        .join(profile_id)
        .join(format!("{profile_id}.json"));
    let json =
        fs::read_to_string(&path).map_err(|e| format!("Не удалось прочитать профиль ядра: {e}"))?;
    serde_json::from_str(&json).map_err(|e| format!("Некорректный профиль ядра: {e}"))
}

/// Устанавливает Fabric Loader: качает profile JSON с meta.fabricmc.net в
/// формат Mojang version-JSON и кладёт его в versions/<profile_id>/. В отличие
/// от NeoForge, installer.jar и Java не нужны — «установка» это один файл,
/// библиотеки докачивает общий ensure_libraries/download_libraries по списку
/// из этого же JSON. Идемпотентно: файл на месте — пропускаем.
async fn ensure_fabric(
    progress: &Progress,
    http: &reqwest::Client,
    root: &Path,
    minecraft_version: &str,
    pinned_version: Option<&str>,
) -> Result<String, String> {
    progress.begin(Stage::NeoForgeInstall, "checking", "Проверяем Fabric…");

    // Версия из манифеста попадает в URL meta.fabricmc.net и имя профиля:
    // как и у NeoForge, разрешаем только канонические символы.
    let validate = |v: &str| -> Result<String, String> {
        let v = v.trim();
        if v.is_empty()
            || !v
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            return Err(format!("Некорректная версия Fabric в манифесте: {v:?}"));
        }
        Ok(v.to_string())
    };
    let mc = validate(minecraft_version)?;
    let loader_version = match pinned_version {
        Some(v) => validate(v)?,
        None => std::env::var("LAUNCHER_FABRIC_VERSION")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| FABRIC_DEFAULT_LOADER.to_string()),
    };

    let profile_id = format!("fabric-loader-{loader_version}-{mc}");
    let profile_dir = root.join("versions").join(&profile_id);
    let profile_path = profile_dir.join(format!("{profile_id}.json"));

    if profile_path.exists() {
        tracing::info!(
            "[fabric] профиль уже установлен: {}",
            profile_path.display()
        );
        return Ok(profile_id);
    }
    fs::create_dir_all(&profile_dir)
        .map_err(|e| format!("Не удалось создать каталог профиля Fabric: {e}"))?;

    let url = format!("{FABRIC_PROFILE_URL}/{mc}/{loader_version}/profile/json");
    progress.set_label(
        "downloading",
        format!("Скачиваем Fabric Loader {loader_version}…"),
    );
    let resp = http_get_with_retry(http, &url, "профиль Fabric", 3).await?;
    let body = resp
        .text()
        .await
        .map_err(|e| format!("Не удалось прочитать профиль Fabric: {e}"))?;

    // Профиль обязан наследоваться от ванильной версии, которую мы готовим:
    // иначе launch увидит несостыковку inherits_from.
    let parsed: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| format!("Некорректный профиль Fabric с meta.fabricmc.net: {e}"))?;
    let inherits = parsed
        .get("inheritsFrom")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if inherits != mc {
        return Err(format!(
            "Профиль Fabric наследуется от {inherits:?}, а сборка требует {mc:?}"
        ));
    }

    // Атомарная запись: сначала .tmp, затем rename — битый файл после
    // обрыва питания не оставит «установленным» наполовину.
    let tmp = profile_path.with_extension("json.tmp");
    fs::write(&tmp, &body).map_err(|e| format!("Не удалось записать профиль Fabric: {e}"))?;
    fs::rename(&tmp, &profile_path)
        .map_err(|e| format!("Не удалось переместить профиль Fabric: {e}"))?;
    tracing::info!(
        "[fabric] установлен профиль {}: {profile_id}",
        profile_path.display()
    );

    Ok(profile_id)
}

fn neoforge_branch(minecraft: &str) -> Result<String, String> {
    let parts: Vec<_> = minecraft.split('.').collect();
    if !(parts.len() == 2 || parts.len() == 3)
        || parts[0] != "1"
        || parts[1].parse::<u32>().is_err()
        || parts.get(2).is_some_and(|p| p.parse::<u32>().is_err())
    {
        return Err(format!(
            "Для Minecraft {minecraft} укажите версию NeoForge в манифесте"
        ));
    }
    Ok(format!("{}.{}.", parts[1], parts.get(2).unwrap_or(&"0")))
}

async fn latest_neoforge(http: &reqwest::Client, minecraft: &str) -> Result<String, String> {
    let branch = neoforge_branch(minecraft)?;
    let resp = http_get_with_retry(http, NEOFORGE_METADATA_URL, "метаданные NeoForge", 5).await?;
    let xml = resp.text().await.map_err(network_error)?;

    xml.split("<version>")
        .filter_map(|part| {
            part.split_once("</version>")
                .map(|(v, _)| v.trim().to_string())
        })
        .filter(|v| v.starts_with(&branch))
        .last()
        .ok_or_else(|| format!("Не удалось найти NeoForge для Minecraft {minecraft}"))
}

/// Маркер версии локального StarDust authlib-injector.
const AUTHLIB_INJECTOR_MARKER: &str = "stardust-profile-key-v2";

#[derive(Debug, Deserialize)]
struct AuthlibInjectorMetadata {
    version: String,
    #[serde(default)]
    sha256: Option<String>,
}

fn parse_authlib_injector_marker(value: &str) -> Option<(String, Option<String>)> {
    let mut lines = value.lines();
    if lines.next()?.trim() != AUTHLIB_INJECTOR_MARKER {
        return None;
    }
    let version = lines
        .find_map(|line| line.strip_prefix("version=").map(str::trim))?
        .to_string();
    let sha256 = lines
        .find_map(|line| line.strip_prefix("sha256=").map(str::trim))
        .filter(|hash| !hash.is_empty())
        .map(str::to_ascii_lowercase);
    Some((version, sha256))
}

#[derive(Debug, PartialEq, Eq)]
enum AuthlibMetadataStatus {
    Current,
    Legacy,
    Transient,
    Fatal,
}

fn classify_authlib_metadata_status(status: reqwest::StatusCode) -> AuthlibMetadataStatus {
    if status.is_success() {
        AuthlibMetadataStatus::Current
    } else if matches!(status.as_u16(), 404 | 410) {
        AuthlibMetadataStatus::Legacy
    } else if status.is_server_error() {
        AuthlibMetadataStatus::Transient
    } else {
        AuthlibMetadataStatus::Fatal
    }
}

/// Кэш пригоден только с совместимым маркером и совпадающим SHA256 файла JAR.
fn validated_authlib_cache(jar: &Path, marker: &Path) -> Option<(String, String)> {
    let value = fs::read_to_string(marker).ok()?;
    let (version, checksum) = parse_authlib_injector_marker(&value)?;
    let checksum = checksum?;
    if version.is_empty()
        || checksum.len() != 64
        || !checksum.bytes().all(|b| b.is_ascii_hexdigit())
        || crate::sha256::compute_sha256_file(jar).ok()? != checksum
    {
        return None;
    }
    Some((version, checksum))
}

fn authlib_cache_after_metadata_failure(
    jar: &Path,
    marker: &Path,
    error: String,
) -> Result<PathBuf, String> {
    if validated_authlib_cache(jar, marker).is_some() {
        tracing::warn!("{error}; используем проверенный кэш authlib-injector");
        Ok(jar.to_path_buf())
    } else {
        Err(format!(
            "{error}; совместимый проверенный кэш authlib-injector отсутствует"
        ))
    }
}

/// Скачивает и кэширует именно StarDust-сборку authlib-injector.
///
/// Метаданные проверяются при каждом запуске, поэтому новый versioned release
/// автоматически устанавливается без выпуска отдельного лаунчера.
async fn ensure_authlib_injector(
    progress: &Progress,
    http: &reqwest::Client,
    data_dir: &Path,
) -> Result<PathBuf, String> {
    let jar = data_dir.join("authlib-injector.jar");
    let marker = data_dir.join("authlib-injector.marker");
    let metadata_url = format!(
        "{}/authlib-injector/latest.json",
        crate::backend::admin_base_url()
    );
    let response = match http.get(&metadata_url).send().await {
        Ok(response) => response,
        Err(error) => {
            return authlib_cache_after_metadata_failure(
                &jar,
                &marker,
                format!(
                    "Не удалось получить metadata authlib-injector ({metadata_url}): {error:?}"
                ),
            );
        }
    };
    let metadata = match classify_authlib_metadata_status(response.status()) {
        AuthlibMetadataStatus::Current => {
            let bytes = match response.bytes().await {
                Ok(bytes) => bytes,
                Err(error) => {
                    return authlib_cache_after_metadata_failure(
                        &jar,
                        &marker,
                        format!("Не удалось прочитать metadata authlib-injector ({metadata_url}): {error:?}"),
                    );
                }
            };
            serde_json::from_slice::<AuthlibInjectorMetadata>(&bytes).map_err(|e| {
                format!("Не удалось разобрать metadata authlib-injector ({metadata_url}): {e}")
            })?
        }
        // Только отсутствие endpoint означает старую версию admin-server.
        AuthlibMetadataStatus::Legacy => AuthlibInjectorMetadata {
            version: "legacy".into(),
            sha256: None,
        },
        AuthlibMetadataStatus::Transient => {
            return authlib_cache_after_metadata_failure(
                &jar,
                &marker,
                format!(
                    "Metadata authlib-injector ({metadata_url}): HTTP {}",
                    response.status()
                ),
            );
        }
        AuthlibMetadataStatus::Fatal => {
            return Err(format!(
                "Metadata authlib-injector ({metadata_url}): HTTP {}",
                response.status()
            ));
        }
    };
    let version = metadata.version.trim();
    if version.is_empty() {
        return Err("metadata authlib-injector не содержит version".into());
    }
    let expected_sha256 = metadata
        .sha256
        .as_deref()
        .map(str::trim)
        .filter(|hash| !hash.is_empty())
        .map(str::to_ascii_lowercase);
    // Jar исполняется как -javaagent — это произвольный код. Без sha256 в
    // метаданных его нельзя верифицировать: используем проверенный кеш,
    // а не скачиваем потенциально подменённый файл. Исключение — legacy-
    // сервер без sha256 вовсе (тогда jar скачивался и раньше).
    if expected_sha256.is_none() && !matches!(metadata.version.as_str(), "legacy") {
        if validated_authlib_cache(&jar, &marker).is_some() {
            tracing::warn!(
                "[game] metadata authlib-injector без sha256: используем проверенный кеш"
            );
            return Ok(jar);
        }
        return Err(
            "Метаданные authlib-injector не содержат sha256: отказ скачивать неверифицируемый jar. Обновите admin-server."
                .into(),
        );
    }

    if validated_authlib_cache(&jar, &marker).is_some_and(
        |(installed_version, installed_sha256)| {
            installed_version == version
                && expected_sha256
                    .as_ref()
                    .is_none_or(|expected| expected == &installed_sha256)
        },
    ) {
        return Ok(jar);
    }

    progress.set_label("checking", "Загружаем StarDust authlib-injector…");
    let admin_base = crate::backend::admin_base_url();
    let mut admin_url = reqwest::Url::parse(&format!("{admin_base}/authlib-injector.jar"))
        .map_err(|e| format!("Некорректный URL authlib-injector: {e}"))?;
    if let Some(hash) = expected_sha256.as_deref() {
        admin_url.query_pairs_mut().append_pair("sha256", hash);
    }
    let temporary = data_dir.join("authlib-injector.jar.download");
    let _ = std::fs::remove_file(&temporary);
    download_to(
        progress,
        http,
        admin_url.as_str(),
        &temporary,
        "StarDust authlib-injector",
        None,
        None,
    )
    .await
    .map_err(|e| format!("Не удалось получить StarDust authlib-injector: {e}"))?;
    let actual = crate::sha256::compute_sha256_file(&temporary)?;
    if let Some(expected) = expected_sha256.as_deref() {
        if actual != expected {
            let _ = std::fs::remove_file(&temporary);
            return Err(format!(
                "sha256 authlib-injector не совпадает (ожидали {expected}, получили {actual})"
            ));
        }
    }
    if let Err(rename_error) = std::fs::rename(&temporary, &jar) {
        // Windows не разрешает rename поверх существующего файла.
        if jar.exists() {
            std::fs::remove_file(&jar)
                .and_then(|_| std::fs::rename(&temporary, &jar))
                .map_err(|e| format!("Не удалось заменить authlib-injector: {e}"))?;
        } else {
            return Err(format!(
                "Не удалось заменить authlib-injector: {rename_error}"
            ));
        }
    }
    let sha_marker = actual;
    std::fs::write(
        &marker,
        format!("{AUTHLIB_INJECTOR_MARKER}\nversion={version}\nsha256={sha_marker}\n"),
    )
    .map_err(|e| format!("Не удалось сохранить маркер authlib-injector: {e}"))?;
    Ok(jar)
}

#[derive(Deserialize)]
struct YggdrasilMeta {
    #[serde(default)]
    meta: YggdrasilMetaFeatures,
}

#[derive(Default, Deserialize)]
struct YggdrasilMetaFeatures {
    #[serde(rename = "feature.enable_profile_key", default)]
    enable_profile_key: bool,
}

/// Префетч метаданных Yggdrasil-API (base64), чтобы authlib-injector не ходил
/// за ними сам при старте игры. Одновременно возвращаем флаг profile-key,
/// чтобы собственный injector включал сертификаты только по явному сигналу
/// auth-server.
async fn prefetch_yggdrasil_meta(
    http: &reqwest::Client,
    auth_url: &str,
) -> Result<(String, bool), String> {
    let url = format!("{auth_url}/");
    let bytes = http
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Не удалось получить метаданные auth-server ({url}): {e:?}"))?
        .error_for_status()
        .map_err(|e| format!("Ошибка HTTP метаданных auth-server ({url}): {e:?}"))?
        .bytes()
        .await
        .map_err(|e| format!("Не удалось прочитать метаданные auth-server ({url}): {e:?}"))?;
    parse_yggdrasil_meta(&bytes)
        .map_err(|e| format!("Некорректные метаданные auth-server ({url}): {e}"))
}

fn parse_yggdrasil_meta(bytes: &[u8]) -> Result<(String, bool), serde_json::Error> {
    use base64::Engine;
    let meta = serde_json::from_slice::<YggdrasilMeta>(bytes)?;
    Ok((
        base64::engine::general_purpose::STANDARD.encode(bytes),
        meta.meta.enable_profile_key,
    ))
}

/// Скачивает один файл, занимающий весь текущий этап: прогресс этапа двигается
/// по байтам, в UI идут скорость/ETA. Используется для крупных одиночных
/// загрузок (Java, клиент, installer, version json).
pub(crate) async fn download_to(
    progress: &Progress,
    http: &reqwest::Client,
    url: &str,
    path: &Path,
    label: &str,
    expected_sha1: Option<&str>,
    expected_size: Option<u64>,
) -> Result<(), String> {
    download_inner(
        progress,
        http,
        url,
        path,
        label,
        DownloadScope::Stage,
        expected_sha1,
        expected_size,
    )
    .await
}

/// Скачивает один файл многофайлового этапа: долей этапа управляет счётчик
/// файлов снаружи, здесь лишь копятся байты для общей скорости.
pub(crate) async fn download_to_counted(
    progress: &Progress,
    http: &reqwest::Client,
    url: &str,
    path: &Path,
    label: &str,
    expected_sha1: Option<&str>,
    expected_size: Option<u64>,
) -> Result<(), String> {
    download_inner(
        progress,
        http,
        url,
        path,
        label,
        DownloadScope::Item,
        expected_sha1,
        expected_size,
    )
    .await
}

fn resumed_download_total(range: &str, offset: u64, length: Option<u64>) -> Option<u64> {
    let (bounds, total) = range.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = bounds.split_once('-')?;
    let (start, end, total): (u64, u64, u64) =
        (start.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
    (offset > 0 && start == offset && start <= end && end.checked_add(1) == Some(total)
        && length.is_none_or(|size| size == total - start)).then_some(total)
}

#[allow(clippy::too_many_arguments)]
async fn download_inner(
    progress: &Progress,
    http: &reqwest::Client,
    url: &str,
    path: &Path,
    label: &str,
    scope: DownloadScope,
    expected_sha1: Option<&str>,
    expected_size: Option<u64>,
) -> Result<(), String> {
    use sha1::{Digest, Sha1};
    use std::io::{Read as _, Write};

    const MAX_ATTEMPTS: u32 = 5;
    /// Таймаут на один чанк: 30 секунд. Если за это время чанк не пришёл —
    /// считаем соединение повреждённым и пробуем заново (с resume).
    const CHUNK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    // Не используем общий `<file>.download`: два параллельных запуска могли
    // дописывать один временный JAR и затем проверять уже чужое содержимое.
    let tmp = path.with_extension(format!(
        "download-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default()
    ));
    let mut last_err = String::new();
    let mut resume: Option<(reqwest::header::HeaderValue, u64, reqwest::Url)> = None;

    for attempt in 1..=MAX_ATTEMPTS {
        // ── Экспоненциальная задержка: 2 → 4 → 8 → 8 → 8 сек ──
        if attempt > 1 {
            let delay_secs = std::cmp::min(2u64.pow(attempt - 1), 8);
            tracing::debug!(
                "[download] повтор {attempt}/{MAX_ATTEMPTS} (ожидание {delay_secs}с): {url}"
            );
            tokio::time::sleep(std::time::Duration::from_secs(delay_secs)).await;
        }

        use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
        let offset = if resume.is_some() {
            fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0)
        } else {
            0
        };
        let mut req = http.get(url).header(ACCEPT_ENCODING, "identity");
        if let Some((tag, total, _)) = resume.as_ref().filter(|(_, total, _)| offset > 0 && offset < *total) {
            debug_assert!(offset < *total);
            req = req.header(RANGE, format!("bytes={offset}-")).header(IF_RANGE, tag);
        }
        let mut resp = match req.send().await.and_then(reqwest::Response::error_for_status) {
            Ok(resp) => resp,
            Err(e) => {
                if e.status() == Some(reqwest::StatusCode::RANGE_NOT_SATISFIABLE) {
                    resume = None;
                }
                last_err = format!("Не удалось скачать {label}: {e}");
                tracing::warn!("[download] ошибка (попытка {attempt}): {last_err}");
                continue;
            }
        };
        let identity = resp.headers().get(CONTENT_ENCODING)
            .is_none_or(|value| value.as_bytes().eq_ignore_ascii_case(b"identity"));
        let tag = resp.headers().get(ETAG).filter(|value| {
            let bytes = value.as_bytes();
            bytes.len() >= 2 && bytes.first() == Some(&b'"') && bytes.last() == Some(&b'"')
        });
        let (actual_offset, total) = if resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            let total = resp.headers().get(CONTENT_RANGE).and_then(|value| value.to_str().ok())
                .and_then(|range| resumed_download_total(range, offset, resp.content_length()));
            if !identity || !resume.as_ref().is_some_and(|(old_tag, old_total, old_url)| {
                tag == Some(old_tag) && total == Some(*old_total) && resp.url() == old_url
            }) {
                resume = None;
                last_err = format!("Сервер вернул несовместимый диапазон для {label}");
                continue;
            }
            (offset, total)
        } else if resp.status() == reqwest::StatusCode::OK {
            let total = resp.content_length();
            resume = tag.zip(total).filter(|_| identity)
                .map(|(tag, total)| (tag.clone(), total, resp.url().clone()));
            (0, total)
        } else {
            resume = None;
            last_err = format!("Неожиданный HTTP-статус для {label}: {}", resp.status());
            continue;
        };
        let mut file = if actual_offset > 0 {
            fs::OpenOptions::new().append(true).open(&tmp)
        } else {
            fs::File::create(&tmp)
        }.map_err(|e| format!("Не удалось открыть {}: {e}", tmp.display()))?;

        let mut downloaded = actual_offset;
        let mut hasher = Sha1::new();
        // Если resume — нужно учесть уже скачанные байты в хеше.
        if actual_offset > 0 {
            hasher = tauri::async_runtime::spawn_blocking({
                let tmp = tmp.clone();
                move || -> Result<Sha1, String> {
                    let mut f = fs::File::open(&tmp)
                        .map_err(|e| format!("Не удалось прочитать файл для хеша: {e}"))?;

                    let mut temp_hasher = Sha1::new();
                    let mut remaining = actual_offset;
                    let mut buf = vec![0u8; 64 * 1024]; // 64 KB chunk

                    while remaining > 0 {
                        let to_read = std::cmp::min(remaining, buf.len() as u64) as usize;
                        let slice = &mut buf[..to_read];
                        f.read_exact(slice).map_err(|e| {
                            format!("Не удалось прочитать файл для хеша (resume): {e}")
                        })?;
                        temp_hasher.update(slice);
                        remaining -= to_read as u64;
                    }
                    Ok(temp_hasher)
                }
            })
            .await
            .map_err(|e| format!("Ошибка потока: {e}"))??;
        }

        let started = Instant::now();
        if let DownloadScope::Stage = scope {
            progress.set_label("downloading", format!("Скачиваем {label}"));
            progress.download_tick(downloaded, total, started);
        }

        let mut chunk_err: Option<String> = None;
        loop {
            // Таймаут на чтение одного чанка — ловим «повисшее» соединение.
            match tokio::time::timeout(CHUNK_TIMEOUT, resp.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    hasher.update(&chunk);
                    if let Err(e) = file.write_all(&chunk) {
                        return Err(e.to_string());
                    }
                    downloaded += chunk.len() as u64;
                    match scope {
                        DownloadScope::Stage => progress.download_tick(downloaded, total, started),
                        DownloadScope::Item => progress.add_bytes(chunk.len() as u64),
                    }
                    // Отмена не должна затрагивать загрузку Java из настроек.
                    progress.check_cancel()?;
                }
                Ok(Ok(None)) => break,
                Ok(Err(e)) => {
                    chunk_err = Some(format!("Обрыв при скачивании {label}: {e}"));
                    break;
                }
                Err(_elapsed) => {
                    chunk_err = Some(format!("Таймаут {label}: нет данных {CHUNK_TIMEOUT:?}"));
                    break;
                }
            }
        }

        if let Some(e) = chunk_err {
            last_err = e;
            tracing::warn!("[download] обрыв (попытка {attempt}): {last_err}");
            drop(file);
            if !resume.as_ref().is_some_and(|(_, total, _)| downloaded > 0 && downloaded < *total) {
                resume = None;
                let _ = fs::remove_file(&tmp);
            }
            continue;
        }

        file.flush().map_err(|e| e.to_string())?;
        drop(file);

        if let Some(expected) = expected_size.or(total).filter(|&size| downloaded != size) {
            last_err = format!("Размер {label}: скачано {downloaded} байт, ожидалось {expected}");
            tracing::warn!("[download] неверный размер (попытка {attempt}): {last_err}");
            resume = None;
            let _ = fs::remove_file(&tmp);
            continue;
        }

        // ── Верификация SHA-1 (по хешу, собранному по ходу скачивания) ──
        if let Some(expected) = expected_sha1 {
            let actual = format!("{:x}", hasher.finalize());
            if !actual.eq_ignore_ascii_case(expected) {
                last_err = format!("SHA-1 {label}: получен {actual}, ожидался {expected}");
                tracing::warn!("[download] неверный хеш (попытка {attempt}): {last_err}");
                resume = None;
                let _ = fs::remove_file(&tmp);
                continue;
            }
        }

        fs::rename(&tmp, path).map_err(|e| {
            format!(
                "Не удалось переместить {} в {}: {e}",
                tmp.display(),
                path.display()
            )
        })?;
        tracing::debug!("[download] OK ({downloaded} байт): {url}");
        return Ok(());
    }

    // Очистка temp-файла при финальном провале.
    let _ = fs::remove_file(&tmp);
    Err(last_err)
}

fn network_error(e: reqwest::Error) -> String {
    if e.is_connect() {
        format!("Не удалось подключиться: {e}")
    } else if e.is_timeout() {
        format!("Таймаут соединения: {e}")
    } else {
        format!("Сетевая ошибка: {e}")
    }
}

/// Выполняет HTTP-запрос с повторами. Используется для лёгких запросов
/// (манифест, метаданные), где нужен retry, но не нужен resume.
async fn http_get_with_retry(
    http: &reqwest::Client,
    url: &str,
    label: &str,
    max_attempts: u32,
) -> Result<reqwest::Response, String> {
    let mut last_err = String::new();
    for attempt in 1..=max_attempts {
        if attempt > 1 {
            let delay_secs = std::cmp::min(2u64.pow(attempt - 1), 8);
            tracing::debug!("[http] повтор {attempt}/{max_attempts} ({label})");
            tokio::time::sleep(std::time::Duration::from_secs(delay_secs)).await;
        }
        match http.get(url).send().await {
            Ok(resp) => match resp.error_for_status() {
                Ok(r) => return Ok(r),
                Err(e) => {
                    last_err = format!("HTTP ошибка {label}: {e}");
                    tracing::warn!("[http] {last_err} (попытка {attempt})");
                }
            },
            Err(e) => {
                last_err = format!("Сетевая ошибка {label}: {e}");
                tracing::warn!("[http] {last_err} (попытка {attempt})");
            }
        }
    }
    Err(last_err)
}

fn compute_sha1(path: &Path) -> Result<String, String> {
    use sha1::{Digest, Sha1};
    use std::io::Read;

    let mut file = fs::File::open(path)
        .map_err(|e| format!("Не удалось прочитать файл для хеша {}: {e}", path.display()))?;
    let mut hasher = Sha1::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("Не удалось прочитать файл для хеша {}: {e}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[derive(Debug, Deserialize)]
struct VersionManifest {
    versions: Vec<VersionManifestEntry>,
}

#[derive(Debug, Deserialize)]
struct VersionManifestEntry {
    id: String,
    url: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionJson {
    id: String,
    #[serde(rename = "type")]
    version_type: String,
    // Запуск идёт через ядро сборки (NeoForge BootstrapLauncher или Fabric
    // KnotClient), поэтому vanilla main class напрямую не используется, но
    // поле описывает формат JSON и пригодится для vanilla-запуска.
    #[allow(dead_code)]
    main_class: String,
    asset_index: AssetIndexInfo,
    downloads: HashMap<String, DownloadInfo>,
    libraries: Vec<Library>,
    #[serde(default)]
    java_version: Option<JavaVersionInfo>,
    #[serde(default)]
    minecraft_arguments: Option<String>,
    #[serde(default)]
    arguments: Option<VersionArguments>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JavaVersionInfo {
    major_version: u32,
}

impl VersionJson {
    fn required_java_major(&self) -> Result<u32, String> {
        match self.java_version.as_ref().map(|v| v.major_version) {
            Some(0) => Err("Некорректная требуемая версия Java в метаданных Minecraft".into()),
            Some(major) => Ok(major.max(crate::java::JAVA_VERSION)),
            None => Ok(crate::java::JAVA_VERSION),
        }
    }
}

/// Профиль ядра сборки (NeoForge installer или Fabric с meta.fabricmc.net),
/// наследуемый от vanilla-версии. Формат общий (Mojang version-JSON):
/// main class (BootstrapLauncher/KnotClient), аргументы и список библиотек.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModLoaderProfile {
    #[allow(dead_code)]
    id: String,
    inherits_from: String,
    main_class: String,
    #[serde(default)]
    libraries: Vec<Library>,
    #[serde(default)]
    arguments: Option<VersionArguments>,
}

#[derive(Debug, Deserialize)]
struct VersionArguments {
    #[serde(default)]
    game: Vec<Value>,
    #[serde(default)]
    jvm: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct DownloadInfo {
    url: String,
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct AssetIndexInfo {
    id: String,
    url: String,
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct AssetIndex {
    objects: HashMap<String, AssetObject>,
}

#[derive(Debug, Deserialize)]
struct AssetObject {
    hash: String,
    #[serde(default)]
    size: Option<u64>,
}

/// Библиотека в Mojang-формате (`downloads.artifact`) ИЛИ Fabric-формате
/// (meta.fabricmc.net: `name` + `url` корня maven-репозитория + `sha1`/`size`
/// рядом, БЕЗ downloads). `artifact()` приводит оба вида к общему
/// LibraryArtifact — остальные 6 точек потребления работают как с Mojang.
#[derive(Debug, Deserialize)]
struct Library {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    downloads: LibraryDownloads,
    #[serde(default)]
    rules: Option<Vec<Rule>>,
    #[serde(default)]
    natives: Option<HashMap<String, String>>,
    /// Fabric: корень репозитория (https://maven.fabricmc.net/).
    #[serde(default)]
    url: Option<String>,
    /// Fabric: sha1 библиотеки (у двух библиотек Fabric его нет — качаем без).
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

impl Library {
    /// Нормализованный артефакт: Mojang-вид напрямую, Fabric-вид
    /// реконструируется из name (maven-путь) + url (корень репозитория).
    fn artifact(&self) -> Option<LibraryArtifact> {
        if let Some(artifact) = self.downloads.artifact.as_ref() {
            return Some(LibraryArtifact {
                path: artifact.path.clone(),
                url: artifact.url.clone(),
                sha1: artifact.sha1.clone().or_else(|| self.sha1.clone()),
                size: artifact.size.or(self.size),
            });
        }
        // Fabric-вид: без downloads, но с name.
        let name = self.name.as_deref()?;
        let rel = maven_rel_path(name)?;
        let repo = self
            .url
            .as_deref()
            .map(|u| u.trim_end_matches('/'))
            .unwrap_or("https://maven.fabricmc.net");
        Some(LibraryArtifact {
            url: format!("{repo}/{rel}"),
            path: rel,
            sha1: self.sha1.clone(),
            size: self.size,
        })
    }
}

/// maven-путь из координат group:artifact:version[:classifier]:
/// group с точками → каталоги, артефакт остаётся файлом.
fn maven_rel_path(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let (group, artifact, version) = (parts[0], parts[1], parts[2]);
    let classifier = parts.get(3).copied().unwrap_or("");
    let file = if classifier.is_empty() {
        format!("{artifact}-{version}.jar")
    } else {
        format!("{artifact}-{version}-{classifier}.jar")
    };
    // Полный maven-путь: group-каталоги / artifact / version / файл.
    Some(format!(
        "{}/{}/{}/{}",
        group.replace('.', "/"),
        artifact,
        version,
        file
    ))
}

#[derive(Debug, Default, Deserialize)]
struct LibraryDownloads {
    #[serde(default)]
    artifact: Option<LibraryArtifact>,
    #[serde(default)]
    classifiers: Option<HashMap<String, LibraryArtifact>>,
}

#[derive(Debug, Clone, Deserialize)]
struct LibraryArtifact {
    path: String,
    url: String,
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct Rule {
    action: String,
    #[serde(default)]
    os: Option<RuleOs>,
    #[serde(default)]
    features: Option<HashMap<String, bool>>,
}

impl Rule {
    fn matches(&self, launch: &LaunchFeatures) -> bool {
        if let Some(os) = self.os.as_ref() {
            if let Some(name) = os.name.as_ref() {
                if name != current_os_name() {
                    return false;
                }
            }
            if let Some(arch) = os.arch.as_ref() {
                if !arch_matches(arch) {
                    return false;
                }
            }
        }
        if let Some(features) = self.features.as_ref() {
            for (name, expected) in features {
                if launch.feature(name) != *expected {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Debug, Clone, Deserialize)]
struct RuleOs {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arch: Option<String>,
}

fn arch_matches(rule_arch: &str) -> bool {
    match rule_arch {
        "x86" => cfg!(any(target_arch = "x86", target_arch = "x86_64")),
        "x86_64" => cfg!(target_arch = "x86_64"),
        "aarch64" => cfg!(target_arch = "aarch64"),
        other => current_arch_name() == other,
    }
}

fn current_arch_name() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "x86") {
        "x86"
    } else {
        "unknown"
    }
}

fn current_os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn resume_requires_exact_tail_of_same_length() {
        assert_eq!(super::resumed_download_total("bytes 10-29/30", 10, Some(20)), Some(30));
        for (range, offset, length) in [
            ("bytes 9-29/30", 10, Some(21)),
            ("bytes 10-19/30", 10, Some(10)),
            ("bytes 10-29/30", 10, Some(19)),
            ("bytes 0-29/30", 0, Some(30)),
            ("bytes 10-29/*", 10, Some(20)),
            ("bytes 10-18446744073709551615/30", 10, None),
        ] {
            assert_eq!(super::resumed_download_total(range, offset, length), None);
        }
    }

    use super::*;

    fn purge_temp_dir() -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "stardust-purge-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn manifest_with_mod(path: &str) -> protocol::Manifest {
        serde_json::from_value(serde_json::json!({
            "version": "1",
            "loader": { "minecraft": "1.21.1", "kind": "fabric", "version": "0.16.14" },
            "files": [{
                "path": path,
                "url": "https://example.invalid/mod.jar",
                "sha1": "0000000000000000000000000000000000000000",
                "size": 1,
                "side": "client",
                "kind": "mod"
            }]
        }))
        .unwrap()
    }

    #[test]
    fn purge_removes_foreign_files_and_keeps_managed() {
        let dir = purge_temp_dir();
        for sub in ["mods", "resourcepacks", "shaderpacks"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        fs::write(dir.join("mods/managed.jar"), b"m").unwrap();
        fs::write(dir.join("mods/foreign.jar"), b"f").unwrap();
        fs::write(dir.join("mods/foreign.jar.dis"), b"f").unwrap();
        fs::write(dir.join("resourcepacks/registered.zip"), b"r").unwrap();
        fs::write(dir.join("resourcepacks/foreign.zip"), b"f").unwrap();
        fs::write(dir.join("shaderpacks/foreign.zip"), b"f").unwrap();

        let manifest = manifest_with_mod("mods/managed.jar");
        let registry = crate::shaders::PackRegistry {
            resourcepacks: vec!["registered.zip".to_string()],
            ..Default::default()
        };
        let removed = purge_external_files(&dir, Some(&manifest), &registry).unwrap();

        assert!(dir.join("mods/managed.jar").exists());
        assert!(dir.join("resourcepacks/registered.zip").exists());
        assert!(!dir.join("mods/foreign.jar").exists());
        assert!(!dir.join("mods/foreign.jar.dis").exists());
        assert!(!dir.join("resourcepacks/foreign.zip").exists());
        assert!(!dir.join("shaderpacks/foreign.zip").exists());
        assert_eq!(removed.len(), 4);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocked_external_mod_is_removed_before_launch() {
        let dir = purge_temp_dir();
        fs::create_dir_all(dir.join("mods")).unwrap();
        fs::write(dir.join("mods/blocked.jar"), b"cheat").unwrap();
        fs::write(dir.join("mods/ok.jar"), b"ok").unwrap();
        let sha = crate::sha256::compute_sha256_file(&dir.join("mods/blocked.jar")).unwrap();
        let rules = [protocol::ExternalModBlockRule {
                id: 1,
                sha256: Some(sha),
                name_substring: None,
                created_at: String::new(),
        }];

        let removed = remove_blocked_external_mods(&dir, &rules).unwrap();

        assert_eq!(removed, vec!["blocked.jar".to_string()]);
        assert!(!dir.join("mods/blocked.jar").exists());
        assert!(dir.join("mods/ok.jar").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inaccessible_mod_directory_is_not_treated_as_empty() {
        let dir = purge_temp_dir();
        fs::write(dir.join("mods"), b"not a directory").unwrap();
        assert!(external_dir_entries(&dir.join("mods")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mojang_java_requirement_defaults_to_21_and_supports_25() {
        let mut version = version_json_with_game_args("");
        assert_eq!(version.required_java_major().unwrap(), 21);
        let modern: VersionJson = serde_json::from_str(r#"{"id":"26.2","type":"release","mainClass":"x","assetIndex":{"id":"32","url":"https://example.test"},"downloads":{},"libraries":[],"javaVersion":{"component":"java-runtime-epsilon","majorVersion":25}}"#).unwrap();
        assert_eq!(modern.required_java_major().unwrap(), 25);
        version.java_version = serde_json::from_str(r#"{"majorVersion":17}"#).unwrap();
        assert_eq!(version.required_java_major().unwrap(), 21);
        version.java_version = serde_json::from_str(r#"{"majorVersion":0}"#).unwrap();
        assert!(version.required_java_major().is_err());
    }

    #[test]
    fn manifest_version_has_priority_and_is_validated() {
        let mut manifest: protocol::Manifest = serde_json::from_str(r#"{"name":"test","version":"1","loader":{"minecraft":"1.20.1","kind":"fabric","version":"0.16.14"},"files":[]}"#).unwrap();
        assert_eq!(resolve_minecraft_version(Some(&manifest), Some("1.21.1")).unwrap(), "1.20.1");
        assert_eq!(resolve_minecraft_version(None, Some("1.21.4")).unwrap(), "1.21.4");
        assert_eq!(resolve_minecraft_version(None, None).unwrap(), DEFAULT_VERSION);
        manifest.loader.minecraft = "../escape".into();
        assert!(resolve_minecraft_version(Some(&manifest), None).is_err());
        manifest.loader.minecraft.clear();
        assert!(resolve_minecraft_version(Some(&manifest), None).is_err());
    }

    #[test]
    fn neoforge_branch_tracks_minecraft_version() {
        assert_eq!(neoforge_branch("1.21.1").unwrap(), "21.1.");
        assert_eq!(neoforge_branch("1.21.4").unwrap(), "21.4.");
        assert_eq!(neoforge_branch("1.21").unwrap(), "21.0.");
        assert!(neoforge_branch("snapshot").is_err());
    }

    #[test]
    fn library_artifact_fabric_with_sha1() {
        // Реальная запись из meta.fabricmc.net: url — корень репозитория.
        let lib: Library = serde_json::from_str(
            r#"{
                "name": "org.ow2.asm:asm:9.8",
                "url": "https://maven.fabricmc.net/",
                "sha1": "dc19ecb3f7889b7860697215cae99c0f9b6f6b4b",
                "size": 126113
            }"#,
        )
        .unwrap();
        let artifact = lib.artifact().unwrap();
        assert_eq!(artifact.path, "org/ow2/asm/asm/9.8/asm-9.8.jar");
        assert_eq!(
            artifact.url,
            "https://maven.fabricmc.net/org/ow2/asm/asm/9.8/asm-9.8.jar"
        );
        assert_eq!(
            artifact.sha1.as_deref(),
            Some("dc19ecb3f7889b7860697215cae99c0f9b6f6b4b")
        );
        assert_eq!(artifact.size, Some(126113));
    }

    #[test]
    fn library_artifact_fabric_without_checksum() {
        // fabric-loader и intermediary приходят без sha1/size — качаем без проверки.
        let lib: Library = serde_json::from_str(
            r#"{
                "name": "net.fabricmc:fabric-loader:0.16.14",
                "url": "https://maven.fabricmc.net/"
            }"#,
        )
        .unwrap();
        let artifact = lib.artifact().unwrap();
        assert_eq!(
            artifact.path,
            "net/fabricmc/fabric-loader/0.16.14/fabric-loader-0.16.14.jar"
        );
        assert_eq!(artifact.sha1, None);
        assert_eq!(artifact.size, None);
    }

    #[test]
    fn library_artifact_fabric_sponge_mixin_with_classifier() {
        // Координаты с плюсом и без classifier: sponge-mixin имеет версию
        // вида 0.15.5+mixin.0.8.7 — в пути это валидный сегмент.
        let lib: Library = serde_json::from_str(
            r#"{
                "name": "net.fabricmc:sponge-mixin:0.15.5+mixin.0.8.7",
                "url": "https://maven.fabricmc.net/",
                "sha1": "22f9eb729e216a091673a574a5906dc1b9027fb3"
            }"#,
        )
        .unwrap();
        let artifact = lib.artifact().unwrap();
        assert_eq!(
            artifact.path,
            "net/fabricmc/sponge-mixin/0.15.5+mixin.0.8.7/sponge-mixin-0.15.5+mixin.0.8.7.jar"
        );
    }

    #[test]
    fn library_artifact_mojang_passthrough() {
        // Mojang-вид: downloads.artifact имеет приоритет, url репозитория
        // из Fabric-полей не вмешивается.
        let lib: Library = serde_json::from_str(
            r#"{
                "name": "com.google.guava:guava:32.1.2-jre",
                "downloads": {
                    "artifact": {
                        "path": "com/google/guava/guava/32.1.2-jre/guava-32.1.2-jre.jar",
                        "url": "https://libraries.minecraft.net/com/google/guava/guava/32.1.2-jre/guava-32.1.2-jre.jar",
                        "sha1": "5eed2b8c8ff6e4a0d1a5a0b5a0a5a0a5a0a5a0a5",
                        "size": 3000000
                    }
                }
            }"#,
        )
        .unwrap();
        let artifact = lib.artifact().unwrap();
        assert!(artifact.url.starts_with("https://libraries.minecraft.net/"));
        assert_eq!(
            artifact.sha1.as_deref(),
            Some("5eed2b8c8ff6e4a0d1a5a0b5a0a5a0a5a0a5a0a5")
        );
    }

    #[test]
    fn library_artifact_rejects_broken_name() {
        // Меньше трёх координат — не maven-имя, артефакта нет.
        let lib: Library =
            serde_json::from_str(r#"{ "name": "only-two", "url": "https://maven.fabricmc.net/" }"#)
                .unwrap();
        assert!(lib.artifact().is_none());
    }

    #[test]
    fn authlib_injector_marker_tracks_version_and_checksum() {
        let parsed = parse_authlib_injector_marker(
            "stardust-profile-key-v2\nversion=0.1.0\nsha256=ABC123\n",
        )
        .unwrap();
        assert_eq!(parsed.0, "0.1.0");
        assert_eq!(parsed.1.as_deref(), Some("abc123"));
    }

    #[test]
    fn old_authlib_injector_marker_is_not_reused() {
        assert!(parse_authlib_injector_marker("stardust-profile-key-v1\n").is_none());
    }

    #[test]
    fn jvm_proxy_args_cover_all_modes_and_preserve_injector_loopback() {
        use crate::commands::ProxyType;
        for (mode, system, non_proxy, hosts) in [
            (ProxyType::System, true, JVM_NON_PROXY_HOSTS, vec![]),
            (ProxyType::None, false, JVM_NON_PROXY_HOSTS, vec![]),
            (
                ProxyType::Builtin,
                false,
                JVM_NON_PROXY_HOSTS,
                vec![
                    "-Dhttp.proxyHost=assets.zeragorn.xyz",
                    "-Dhttp.proxyPort=3128",
                    "-Dhttps.proxyHost=assets.zeragorn.xyz",
                    "-Dhttps.proxyPort=3128",
                ],
            ),
            (
                ProxyType::BuiltinSocks,
                false,
                JVM_NON_PROXY_HOSTS,
                vec![
                    "-DsocksProxyHost=assets.zeragorn.xyz",
                    "-DsocksProxyPort=1080",
                    "-DsocksProxyVersion=5",
                ],
            ),
        ] {
            let mut expected = vec![
                format!("-Djava.net.useSystemProxies={system}"),
                format!("-Dhttp.nonProxyHosts={non_proxy}"),
                format!("-DsocksNonProxyHosts={non_proxy}"),
            ];
            expected.extend(hosts.into_iter().map(str::to_string));
            assert_eq!(jvm_proxy_args(&mode), expected, "{mode:?}");
        }
    }

    #[test]
    fn authlib_metadata_classifies_only_missing_endpoints_as_legacy() {
        for (code, expected) in [
            (200, AuthlibMetadataStatus::Current),
            (404, AuthlibMetadataStatus::Legacy),
            (410, AuthlibMetadataStatus::Legacy),
            (500, AuthlibMetadataStatus::Transient),
            (503, AuthlibMetadataStatus::Transient),
            (401, AuthlibMetadataStatus::Fatal),
            (403, AuthlibMetadataStatus::Fatal),
            (429, AuthlibMetadataStatus::Fatal),
            (302, AuthlibMetadataStatus::Fatal),
        ] {
            assert_eq!(
                classify_authlib_metadata_status(reqwest::StatusCode::from_u16(code).unwrap()),
                expected,
                "HTTP {code}"
            );
        }
    }

    #[test]
    fn authlib_cache_requires_compatible_marker_and_matching_disk_checksum() {
        let dir = std::env::temp_dir().join(format!(
            "stardust_authlib_cache_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("authlib-injector.jar");
        let marker = dir.join("authlib-injector.marker");
        fs::write(&jar, b"cached injector").unwrap();
        let checksum = crate::sha256::compute_sha256_file(&jar).unwrap();
        let valid_marker = format!("{AUTHLIB_INJECTOR_MARKER}\nversion=0.1.0\nsha256={checksum}\n");
        for invalid in [
            format!("stardust-profile-key-v1\nversion=0.1.0\nsha256={checksum}\n"),
            format!("{AUTHLIB_INJECTOR_MARKER}\nversion=0.1.0\n"),
            format!("{AUTHLIB_INJECTOR_MARKER}\nversion=\nsha256={checksum}\n"),
            format!("{AUTHLIB_INJECTOR_MARKER}\nversion=0.1.0\nsha256=ABC123\n"),
        ] {
            fs::write(&marker, invalid).unwrap();
            assert!(validated_authlib_cache(&jar, &marker).is_none());
        }
        fs::write(&marker, &valid_marker).unwrap();
        assert_eq!(
            validated_authlib_cache(&jar, &marker),
            Some(("0.1.0".into(), checksum))
        );
        assert_eq!(
            authlib_cache_after_metadata_failure(&jar, &marker, "HTTP 503".into()).unwrap(),
            jar
        );
        fs::write(&jar, b"corrupted injector").unwrap();
        assert!(validated_authlib_cache(&jar, &marker).is_none());
        let error =
            authlib_cache_after_metadata_failure(&jar, &marker, "connection timed out".into())
                .unwrap_err();
        assert!(error.contains("connection timed out"));
        assert!(error.contains("кэш authlib-injector отсутствует"));
        fs::remove_file(&jar).unwrap();
        assert!(validated_authlib_cache(&jar, &marker).is_none());
        fs::remove_file(&marker).unwrap();
        assert!(
            authlib_cache_after_metadata_failure(&jar, &marker, "HTTP 503".into())
                .unwrap_err()
                .contains("HTTP 503")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn yggdrasil_meta_preserves_payload_and_reports_parse_errors() {
        use base64::Engine;
        let bytes = br#"{"meta":{"feature.enable_profile_key":true}}"#;
        let (encoded, enabled) = parse_yggdrasil_meta(bytes).unwrap();
        assert!(enabled);
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap(),
            bytes
        );
        assert!(!parse_yggdrasil_meta(b"{}").unwrap().1);
        assert!(parse_yggdrasil_meta(b"not json")
            .unwrap_err()
            .to_string()
            .contains("line 1"));
    }

    #[test]
    fn yggdrasil_prefetch_preserves_http_and_json_error_context() {
        use std::io::{Read, Write};
        use std::time::Duration;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        for (status, body, expected) in [
            ("503 Service Unavailable", "unavailable", "503"),
            ("200 OK", "not json", "line 1"),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut buf = [0; 4096];
                stream.read(&mut buf).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let error = runtime
                .block_on(prefetch_yggdrasil_meta(&http, &url))
                .unwrap_err();
            server.join().unwrap();
            assert!(error.contains(&url), "{error}");
            assert!(error.contains(expected), "{error}");
        }
        let error = runtime
            .block_on(prefetch_yggdrasil_meta(&http, "invalid url"))
            .unwrap_err();
        assert!(error.contains("invalid url"));
        assert!(
            error.contains("source:"),
            "request error must retain source: {error}"
        );
    }

    #[test]
    fn substitute_tokens_basic() {
        let mut replacements: HashMap<&str, String> = HashMap::new();
        replacements.insert("${auth_player_name}", "Steve".to_string());
        replacements.insert("${version_name}", "1.21.1".to_string());
        let result = substitute_tokens(
            "--username ${auth_player_name} --version ${version_name}",
            &replacements,
        );
        assert_eq!(result, "--username Steve --version 1.21.1");
    }

    #[test]
    fn substitute_tokens_no_match() {
        let replacements: HashMap<&str, String> = HashMap::new();
        let result = substitute_tokens("--no-tokens-here", &replacements);
        assert_eq!(result, "--no-tokens-here");
    }

    #[test]
    fn rules_allow_none_rules() {
        let features = LaunchFeatures::default();
        assert!(rules_allow(&None, &features));
    }

    #[test]
    fn rules_allow_empty_rules() {
        let features = LaunchFeatures::default();
        assert!(!rules_allow(&Some(vec![]), &features));
    }

    #[test]
    fn rules_allow_demo_only_when_feature_set() {
        let rules: Vec<Rule> =
            serde_json::from_str(r#"[{"action":"allow","features":{"is_demo_user":true}}]"#)
                .unwrap();
        let features = LaunchFeatures::default();
        assert!(!rules_allow(&Some(rules.clone()), &features));
        let demo = LaunchFeatures {
            is_demo_user: true,
            ..LaunchFeatures::default()
        };
        assert!(rules_allow(&Some(rules), &demo));
    }

    #[test]
    fn compute_sha1_known_input() {
        let dir = std::env::temp_dir().join("stardust_test_sha1");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("hello.txt");
        std::fs::write(&path, b"hello world").unwrap();
        let hash = compute_sha1(&path).unwrap();
        // SHA-1 of "hello world" is well-known.
        assert_eq!(hash, "2aae6c35c94fcfb415dbe95f408b9ce91ee846ed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_argument_osx_rule() {
        let value: Value = serde_json::from_str(
            r#"{"rules":[{"action":"allow","os":{"name":"osx"}}],"value":["-XstartOnFirstThread"]}"#,
        )
        .unwrap();
        let features = LaunchFeatures::default();
        let args = resolve_argument(&value, &features);
        if cfg!(target_os = "macos") {
            assert_eq!(args, vec!["-XstartOnFirstThread"]);
        } else {
            assert!(args.is_empty());
        }
    }

    #[test]
    fn resolve_argument_string_value() {
        let value = Value::String("-Dfoo=bar".into());
        let features = LaunchFeatures::default();
        assert_eq!(resolve_argument(&value, &features), vec!["-Dfoo=bar"]);
    }

    #[test]
    fn vanilla_jvm_args_substitutes_natives_directory() {
        let version: VersionJson = serde_json::from_str(
            r#"{
                "id":"1.21.1","type":"release","mainClass":"x",
                "assetIndex":{"id":"1.21","url":"http://x"},
                "downloads":{"client":{"url":"http://x"}},
                "libraries":[],
                "arguments":{"jvm":["-Djava.library.path=${natives_directory}"]}
            }"#,
        )
        .unwrap();
        let args = vanilla_jvm_args(&version, "/tmp/natives");
        assert!(args.contains(&"-Djava.library.path=/tmp/natives".to_string()));
    }

    #[test]
    fn native_artifact_for_current_os_detects_macos_jar() {
        let path = "org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-macos.jar";
        if cfg!(target_os = "macos") && !cfg!(target_arch = "aarch64") {
            assert!(native_artifact_for_current_os(path, None));
        }
        let arm_path = "org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-macos-arm64.jar";
        if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
            assert!(native_artifact_for_current_os(arm_path, None));
        }
        if cfg!(target_os = "macos") && !cfg!(target_arch = "aarch64") {
            assert!(!native_artifact_for_current_os(arm_path, None));
        }
    }

    /// Регрессия 1.21.1: на Windows x64 x86-джарник natives-windows-x86 проходит
    /// os-правило и распаковывается ПОСЛЕ x64 → 32-битные DLL затирают 64-битные
    /// (UnsatisfiedLinkError «not a valid Win32 application»).
    #[test]
    fn native_artifact_for_current_os_rejects_windows_x86_on_x64() {
        let x86 = "org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-windows-x86.jar";
        let x64 = "org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-windows.jar";
        let arm64 = "org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-windows-arm64.jar";
        if cfg!(target_os = "windows") && !cfg!(target_arch = "aarch64") {
            assert!(!native_artifact_for_current_os(x86, None));
            assert!(native_artifact_for_current_os(x64, None));
            assert!(!native_artifact_for_current_os(arm64, None));
        }
    }

    /// macOS arm64: x64-джарник не должен матчиться (иначе перезаписывает arm64).
    #[test]
    fn native_artifact_for_current_os_rejects_macos_x64_on_arm64() {
        let x64 = "org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-macos.jar";
        let arm64 = "org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-macos-arm64.jar";
        if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
            assert!(!native_artifact_for_current_os(x64, None));
            assert!(native_artifact_for_current_os(arm64, None));
        }
    }

    /// Хвост `arguments.game` из официального 1.21.1 version json (без внешних скобок).
    const GAME_ARGS_1211_TAIL: &str = r#"
        {"rules":[{"action":"allow","features":{"is_demo_user":true}}],"value":"--demo"},
        {"rules":[{"action":"allow","features":{"has_custom_resolution":true}}],
         "value":["--width","${resolution_width}","--height","${resolution_height}"]},
        {"rules":[{"action":"allow","features":{"has_quick_plays_support":true}}],
         "value":["--quickPlayPath","${quickPlayPath}"]}
    "#;

    fn version_json_with_game_args(game_tail: &str) -> VersionJson {
        let tail = if game_tail.trim().is_empty() {
            String::new()
        } else {
            format!(",{game_tail}")
        };
        serde_json::from_str(&format!(
            r#"{{
                "id":"1.21.1","type":"release","mainClass":"net.minecraft.client.main.Main",
                "assetIndex":{{"id":"1.21","url":"http://x"}},
                "downloads":{{"client":{{"url":"http://x"}}}},
                "libraries":[],
                "arguments":{{"game":[
                    "--username","${{auth_player_name}}",
                    "--version","${{version_name}}"
                    {tail}
                ]}}
            }}"#
        ))
        .unwrap()
    }

    #[test]
    fn resolve_game_args_1211_excludes_feature_gated_on_normal_launch() {
        let version = version_json_with_game_args(GAME_ARGS_1211_TAIL);
        let features = LaunchFeatures::default();
        let args = resolve_arguments(&version.arguments.as_ref().unwrap().game, &features);
        assert!(!args.contains(&"--demo".to_string()));
        assert!(!args.contains(&"--width".to_string()));
        assert!(!args.contains(&"${resolution_width}".to_string()));
        assert!(!args.contains(&"--quickPlayPath".to_string()));
    }

    #[test]
    fn resolve_game_args_1211_includes_demo_when_feature_set() {
        let version = version_json_with_game_args(GAME_ARGS_1211_TAIL);
        let features = LaunchFeatures {
            is_demo_user: true,
            ..LaunchFeatures::default()
        };
        let args = resolve_arguments(&version.arguments.as_ref().unwrap().game, &features);
        assert!(args.contains(&"--demo".to_string()));
    }

    #[test]
    fn game_args_substitutes_tokens_from_1211_fragment() {
        let version = version_json_with_game_args(
            r#"{"value":["--gameDir","${game_directory}","--assetsDir","${assets_root}"]}"#,
        );
        let root = std::env::temp_dir().join("stardust test game args");
        let game_dir = root.join("game");
        let _ = std::fs::create_dir_all(&game_dir);
        let profile = PlayerProfile {
            id: "00000000000000000000000000000000".to_string(),
            name: "Steve".to_string(),
            active_badge: None,
            active_gradient: None,
            ban: None,
            news_seen_at: None,
        };
        let args = game_args(&root, &game_dir, &version, &profile, "token123");
        assert!(args.contains(&"Steve".to_string()));
        assert!(args.contains(&"1.21.1".to_string()));
        assert!(args.contains(&game_dir.to_string_lossy().to_string()));
        assert!(args.contains(&root.join("assets").to_string_lossy().to_string()));
        assert!(!args.iter().any(|a| a.contains("${")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn game_args_substitutes_resolution_defaults_when_forced_in() {
        let version = version_json_with_game_args(
            r#"{"rules":[{"action":"allow","features":{"has_custom_resolution":true}}],
               "value":["--width","${resolution_width}","--height","${resolution_height}"]}"#,
        );
        let mut features = LaunchFeatures::default();
        features.has_custom_resolution = true;
        let resolved = resolve_arguments(&version.arguments.as_ref().unwrap().game, &features);
        let root = std::env::temp_dir().join("stardust_test_resolution_args");
        let game_dir = root.join("game");
        let _ = std::fs::create_dir_all(&game_dir);
        let profile = PlayerProfile {
            id: "00000000000000000000000000000000".to_string(),
            name: "Steve".to_string(),
            active_badge: None,
            active_gradient: None,
            ban: None,
            news_seen_at: None,
        };
        let replacements = game_arg_replacements(&root, &game_dir, &version, &profile, "token");
        let args: Vec<String> = resolved
            .into_iter()
            .map(|arg| substitute_tokens(&arg, &replacements))
            .collect();
        assert!(args.contains(&"1280".to_string()));
        assert!(args.contains(&"720".to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn jvm_tuning_args_uses_zgc_without_disable_explicit_gc() {
        for provider in [
            JavaProvider::Temurin,
            JavaProvider::Corretto,
            JavaProvider::Microsoft,
            JavaProvider::Zulu,
            JavaProvider::Auto,
            JavaProvider::System,
            JavaProvider::Custom,
        ] {
            let args = jvm_tuning_args(provider, 21);
            assert_eq!(
                args.iter().filter(|arg| arg.starts_with("-Xlog:gc*")).map(String::as_str).collect::<Vec<_>>(),
                ["-Xlog:gc*,safepoint:file=gc-client-zgc.log:time,uptime,level,tags:filecount=3,filesize=16M"]
            );
            assert!(
                args.iter().any(|a| a == "-XX:+UseZGC"),
                "expected UseZGC for {provider:?}, got {args:?}"
            );
            assert!(
                !args.iter().any(|a| a.contains("DisableExplicitGC")),
                "must not disable explicit GC for DH: {args:?}"
            );
            assert!(
                !args.iter().any(|a| a == "-XX:+UseG1GC"),
                "must not force G1: {args:?}"
            );
        }

        let managed = jvm_tuning_args(JavaProvider::Temurin, 21);
        assert!(managed.iter().any(|a| a == "-XX:+ZGenerational"));
        let newer = jvm_tuning_args(JavaProvider::Auto, 25);
        assert!(!newer.iter().any(|a| a == "-XX:+ZGenerational"));

        let system = jvm_tuning_args(JavaProvider::System, 21);
        assert!(!system.iter().any(|a| a == "-XX:+ZGenerational"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn suppress_betterclouds_gpu_warning_sets_flag_on_existing_config() {
        let root =
            std::env::temp_dir().join(format!("stardust_bc_suppress_{}", std::process::id()));
        let config_dir = root.join("config");
        let _ = std::fs::create_dir_all(&config_dir);
        let path = config_dir.join("betterclouds-v1.json");
        std::fs::write(
            &path,
            r#"{"enabled":true,"gpuIncompatibleMessageEnabled":true}"#,
        )
        .unwrap();

        suppress_betterclouds_gpu_warning(&root);

        let text = std::fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value.get("gpuIncompatibleMessageEnabled"),
            Some(&Value::Bool(false))
        );
        assert_eq!(value.get("enabled"), Some(&Value::Bool(true)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn disable_asyncparticles_gpu_acceleration_sets_flag() {
        let root = std::env::temp_dir().join(format!("stardust_ap_gpu_{}", std::process::id()));
        let config_dir = root.join("config").join("asyncparticles");
        let _ = std::fs::create_dir_all(&config_dir);
        let path = config_dir.join("asyncparticles.json");
        std::fs::write(
            &path,
            r#"{"version":1,"rendering":{"gpuAcceleration":true,"particleRenderingMode":"SYNCHRONOUSLY"}}"#,
        )
        .unwrap();

        disable_asyncparticles_gpu_acceleration(&root);

        let text = std::fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value.pointer("/rendering/gpuAcceleration"),
            Some(&Value::Bool(false))
        );
        assert_eq!(
            value.pointer("/rendering/particleRenderingMode"),
            Some(&Value::String("SYNCHRONOUSLY".into()))
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
