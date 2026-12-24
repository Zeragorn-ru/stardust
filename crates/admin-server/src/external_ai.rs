//! Античит: AI-проверка скачанных сторонних файлов (моды/ресурспаки).
//!
//! Образцы приходят от лаунчера вместе с отчётом о сторонних файлах и
//! складываются в `external_mod_files` (auth-server). Здесь — подготовка
//! текстового дайджеста (распаковка манифестов jar / pack.mcmeta + список
//! содержимого), вызов общего провайдера из `crash-ai` и фоновый воркер
//! по необработанным образцам.

use crash_ai::{analyze_external_file, external_file_notification, ExternalFileInput};
use store::server_telemetry::PendingExternalFile;

/// Сколько необработанных образцов берёт воркер за один проход.
const BATCH_LIMIT: i64 = 5;

/// Сколько байтов одного файла внутри архива читаем в дайджест.
const DIGEST_ENTRY_BYTES: usize = 4_000;

/// Максимум записей в списке содержимого архива.
const DIGEST_ENTRY_LIST: usize = 60;

/// Готовит текстовый дайджест образца для модели: манифесты мода
/// (fabric.mod.json и т.п.) либо pack.mcmeta ресурспака + список содержимого.
pub fn prepare_digest(kind: &str, filename: &str, bytes: &[u8]) -> String {
    let mut out = String::new();
    out.push_str(&format!("Имя файла: {filename}\nРазмер: {} байт\n", bytes.len()));

    match zip::read::ZipArchive::new(std::io::Cursor::new(bytes)) {
        Ok(mut archive) => {
            let mut names: Vec<String> = Vec::new();
            for entry in 0..archive.len() {
                if let Ok(file) = archive.by_index(entry) {
                    names.push(file.name().to_string());
                }
                if names.len() >= DIGEST_ENTRY_LIST * 4 {
                    break;
                }
            }
            // Манифесты — первыми (их содержимое важнее списка файлов).
            for manifest in manifest_names(kind) {
                if let Ok(mut file) = archive.by_name(manifest) {
                    out.push_str(&format!("\n===== {manifest} =====\n"));
                    copy_truncated(&mut file, &mut out, DIGEST_ENTRY_BYTES);
                }
            }
            names.truncate(DIGEST_ENTRY_LIST * 4);
            out.push_str(&format!(
                "\n===== Содержимое архива ({} записей) =====\n",
                names.len()
            ));
            for name in names.iter().take(DIGEST_ENTRY_LIST * 4) {
                out.push_str(name);
                out.push('\n');
            }
        }
        Err(e) => {
            // Не zip/битый архив — текстовый дайджест невозможен, отдаём
            // начало файла как есть: текстовые паки (mcmeta) так читаются.
            out.push_str(&format!(
                "\n(архив не распакован: {e}; начало файла)\n"
            ));
            let head: String = String::from_utf8_lossy(&bytes[..bytes.len().min(DIGEST_ENTRY_BYTES)])
                .chars()
                .take(DIGEST_ENTRY_BYTES)
                .collect();
            out.push_str(&head);
        }
    }
    out
}

/// Имена манифестов для дайджеста по типу образца.
fn manifest_names(kind: &str) -> &'static [&'static str] {
    if kind == "resourcepack" || kind == "shader" {
        &["pack.mcmeta"]
    } else {
        &[
            "fabric.mod.json",
            "quilt.mod.json",
            "META-INF/neoforge.mods.toml",
            "META-INF/mods.toml",
            "META-INF/MANIFEST.MF",
        ]
    }
}

/// Копирует до `limit` байтов из zip-записи в строку (потеря некорректных
/// байтов приемлема — это дайджест, а не эталонная копия).
fn copy_truncated(file: &mut zip::read::ZipFile, out: &mut String, limit: usize) {
    use std::io::Read;
    let mut buf = Vec::new();
    let _ = file.take(limit as u64).read_to_end(&mut buf);
    out.push_str(&String::from_utf8_lossy(&buf));
}

/// Один проход фонового воркера: берёт пачку образцов без вердикта (включая
/// 'failed' с истёкшей паузой и в пределах лимита попыток) и проверяет
/// каждый. Конфигурация выключена — просто ничего не делает.
pub async fn analyze_pending(state: &crate::Shared) -> Result<usize, String> {
    let config = crash_ai::load_config(&state.store).await?;
    let Some(config) = config else {
        return Ok(0);
    };

    let files = state
        .store
        .pending_external_files(BATCH_LIMIT)
        .await
        .map_err(|e| format!("выборка образцов: {e}"))?;
    if files.is_empty() {
        return Ok(0);
    }

    let mut analyzed = 0usize;
    for file in &files {
        match run_analysis(state, &config, file).await {
            Ok(verdict) => {
                apply_verdict_actions(state, file, &verdict).await;
                notify(state, file, &verdict).await;
                analyzed += 1;
            }
            Err(error) => tracing::warn!(
                "[external-ai] проверка {} не удалась: {error}",
                file.sha256
            ),
        }
    }
    Ok(analyzed)
}

/// Ручная (повторная) проверка одного образца — для роута админки.
pub async fn analyze_file(state: &crate::Shared, sha256: &str) -> Result<crash_ai::ExternalVerdict, String> {
    let config = crash_ai::load_config(&state.store)
        .await?
        .ok_or_else(|| "AI-анализ не настроен или выключен".to_string())?;
    let Some((kind, filename, bytes, ai_attempts)) = state
        .store
        .external_mod_file_bytes(sha256)
        .await
        .map_err(|e| format!("образец {sha256}: {e}"))?
    else {
        return Err("образец не найден".to_string());
    };
    let pending = PendingExternalFile {
        sha256: sha256.to_string(),
        kind,
        filename,
        bytes,
        ai_attempts,
    };
    let verdict = run_analysis(state, &config, &pending).await?;
    apply_verdict_actions(state, &pending, &verdict).await;
    notify(state, &pending, &verdict).await;
    Ok(verdict)
}

/// Общий шаг: дайджест → поиск на хостингах → провайдер → запись вердикта/ошибки в БД.
async fn run_analysis(
    state: &crate::Shared,
    config: &crash_ai::Config,
    file: &PendingExternalFile,
) -> Result<crash_ai::ExternalVerdict, String> {
    let digest = prepare_digest(&file.kind, &file.filename, &file.bytes);
    // Поиск на Modrinth/CurseForge: модель сверяет дайджест с описаниями
    // известных модов. Ошибка поиска — не повод срывать анализ.
    let research = crate::external_research::research_file(state, &file.kind, &file.filename).await;
    let input = ExternalFileInput {
        sha256: &file.sha256,
        kind: &file.kind,
        filename: &file.filename,
        digest: &digest,
        research: &research,
    };
    match analyze_external_file(&state.http, config, &input).await {
        Ok(verdict) => {
            let json = serde_json::to_value(&verdict).unwrap_or_default();
            state
                .store
                .set_external_mod_file_ai(&file.sha256, "done", &json)
                .await
                .map_err(|e| format!("запись вердикта {}: {e}", file.sha256))?;
            Ok(verdict)
        }
        Err(error) => {
            // Счётчик попыток: воркер ретраит 'failed' до лимита
            // (store::EXTERNAL_AI_MAX_ATTEMPTS), поэтому провал временного
            // сбоя (квота/сеть провайдера) больше не запирает образец навсегда.
            let mut failure = crash_ai::Failure::new(error.clone());
            failure.attempts = u32::try_from(file.ai_attempts)
                .unwrap_or(u32::MAX)
                .saturating_add(1);
            let json = serde_json::to_value(&failure).unwrap_or_default();
            if let Err(e) = state
                .store
                .set_external_mod_file_ai(&file.sha256, "failed", &json)
                .await
            {
                tracing::warn!("[external-ai] запись ошибки {}: {e}", file.sha256);
            }
            Err(error)
        }
    }
}

/// Автоматические действия по вердикту: запрещённый файл уходит в block
/// rules — лаунчер удаляет его у всех игроков до запуска игры.
async fn apply_verdict_actions(state: &crate::Shared, file: &PendingExternalFile, verdict: &crash_ai::ExternalVerdict) {
    if verdict.status != "forbidden" {
        return;
    }
    match state.store.add_auto_block_rule(&file.sha256, &verdict.reason).await {
        Ok(true) => tracing::warn!(
            "[external-ai] файл {} ({}) запрещён и заблокирован автоматически",
            file.filename, file.sha256
        ),
        Ok(false) => {}
        Err(e) => tracing::warn!("[external-ai] авто-блок {}: {e}", file.sha256),
    }
}

/// Уведомление админам в Telegram о вердикте. Разрешённые файлы не шумят —
/// их вердикт виден в админке, а повторные запуски не дёргают админов.
async fn notify(state: &crate::Shared, file: &PendingExternalFile, verdict: &crash_ai::ExternalVerdict) {
    if verdict.status == "allowed" {
        return;
    }
    // Кто первым прислал файл — берём из метаданных образца.
    let meta = state
        .store
        .list_external_mod_files()
        .await
        .ok()
        .and_then(|files| {
            files
                .into_iter()
                .find(|f| f.sha256 == file.sha256)
                .and_then(|f| f.reported_by)
        });
    let text = external_file_notification(meta.as_deref(), &file.filename, verdict);
    if let Err(e) = state.store.notify_admins(&text).await {
        tracing::warn!("[external-ai] уведомление админов: {e}");
    }
}
