// Тонкая обёртка над Tauri-командами бэкенда.
//
// В окне приложения вызовы идут в Rust через `invoke`. Если приложение
// открыто вне Tauri (просто `vite dev` в браузере), `invoke` недоступен —
// тогда используем локальные фолбэки (память + localStorage), чтобы
// интерфейс оставался кликабельным при разработке вёрстки.

import type {
  AccountInfo,
  AppInfo,
  ChallengeOutcome,
  DataDirectoryInfo,
  DataDirectoryProgress,
  FixedJavaResult,
  JavaInstallation,
  JavaStatus,
  JavaVendorInfo,
  LoginOutcome,
  LogFolderKind,
  LogPaths,
  LogTail,
  MaintenanceStatus,
  MemoryLimits,
  ModProfileInfo,
  NewsHighlight,
  NewsPost,
  OptionalMod,
  PlayerProfile,
  PlayerStats,
  Progress,
  DownloadedPack,
  Settings,
  PackSearchHit,
  PackVersion,
  Skin,
  SkinModel,
  TelegramLinkResponse,
  UpdateInfo,
  UpdateProgress,
} from "./types";

type InvokeFn = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

// Достаём `invoke` лениво и кешируем.
//
// Одного успешного `import` мало: пакет `@tauri-apps/api` ставится и в
// браузерную сборку, импортируется там без ошибок, а падает только сам
// вызов (`window.__TAURI_INTERNALS__` нет вне окна приложения). Поэтому
// наличие IPC проверяем явно — иначе все фолбэки для `vite dev` мертвы.
function tauriIpcAvailable(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

let _cachedInvoke: InvokeFn | null | undefined;
async function getInvoke(): Promise<InvokeFn | null> {
  if (_cachedInvoke !== undefined) return _cachedInvoke;
  if (!tauriIpcAvailable()) {
    _cachedInvoke = null;
    return null;
  }
  try {
    const mod = await import("@tauri-apps/api/core");
    _cachedInvoke = mod.invoke as InvokeFn;
    return _cachedInvoke;
  } catch {
    _cachedInvoke = null;
    return null;
  }
}

export interface GameGlyph {
  path: string;
  advance: number;
}

export async function minecraftGlyphs(chars: string): Promise<Record<string, GameGlyph> | null> {
  const invoke = await getInvoke();
  return invoke ? invoke<Record<string, GameGlyph> | null>("minecraft_glyphs", { chars }) : null;
}

const FALLBACK_MEMORY_MIN_MB = 3 * 1024;

const FALLBACK_SETTINGS: Settings = {
  memoryMb: FALLBACK_MEMORY_MIN_MB,
  downloadConcurrency: 6,
  show3dModel: true,
  proxyType: "none",
  javaProvider: "temurin",
  javaCustomPath: null,
  skipBuildCheck: false,
  autoUpdate: true,
  syncXaeroMaps: true,
  betaUpdates: false,
  debugEnabled: false,
};

// Ключи для dev-фолбэка в браузере.
const LS_SKIN = "dev.skin.dataUrl";
const LS_SKIN_MODEL = "dev.skin.model";

async function getCurrentWindow() {
  try {
    const mod = await import("@tauri-apps/api/window");
    return mod.getCurrentWindow();
  } catch {
    return null;
  }
}

export async function minimizeWindow(): Promise<void> {
  const win = await getCurrentWindow();
  await win?.minimize();
}

export async function closeWindow(): Promise<void> {
  const win = await getCurrentWindow();
  await win?.close();
}

export async function startWindowDrag(): Promise<void> {
  const win = await getCurrentWindow();
  await win?.startDragging();
}

export async function onLauncherProgress(
  handler: (progress: Progress) => void,
): Promise<() => void> {
  try {
    const mod = await import("@tauri-apps/api/event");
    return mod.listen<Progress>("launcher://progress", (event) => {
      handler(event.payload);
    });
  } catch {
    return () => undefined;
  }
}

/** Вердикт AI-разбора краша: приходит, когда сервер закончил анализ. */
export interface CrashAiVerdict {
  reportId: number;
  /** "done" — разбор готов, "failed" — провайдер ошибся (summary = причина). */
  status: "done" | "failed" | string;
  summary: string | null;
  cause: string | null;
  suggestion: string | null;
  severity: "low" | "medium" | "high" | "critical" | string | null;
}

/** Запись истории крашей игрока (с сервера, без полных логов). */
export interface CrashHistoryEntry {
  id: number;
  recordedAt: string;
  summary: string;
  /** "done" / "failed" / null — разбор ещё не готов. */
  aiStatus: "done" | "failed" | string | null;
  aiAnalysis: {
    summary?: string;
    cause?: string;
    suggestion?: string;
    severity?: string;
    model?: string;
    analyzedAt?: string;
    error?: string;
  } | null;
}

/** История крашей игрока: свежие сверху, до 50 записей. */
export async function crashHistory(): Promise<CrashHistoryEntry[]> {
  const invoke = await getInvoke();
  // В браузере (vite dev) истории нет вовсе, и пустой массив читался бы как
  // «крашей не было» — отклоняем, чтобы UI показал недоступность, а не ложь.
  if (!invoke) throw new Error("История крашей доступна только в приложении");
  return invoke<CrashHistoryEntry[]>("crash_history");
}

export async function onCrashAiVerdict(
  handler: (verdict: CrashAiVerdict) => void,
): Promise<() => void> {
  try {
    const mod = await import("@tauri-apps/api/event");
    return mod.listen<CrashAiVerdict>("crash-ai://verdict", (event) => {
      handler(event.payload);
    });
  } catch {
    return () => undefined;
  }
}

/** Прогресс загрузки Java из настроек (не влияет на кнопку «Играть»). */
export async function onJavaProgress(
  handler: (progress: Progress) => void,
): Promise<() => void> {
  try {
    const mod = await import("@tauri-apps/api/event");
    return mod.listen<Progress>("launcher://java-progress", (event) => {
      handler(event.payload);
    });
  } catch {
    return () => undefined;
  }
}

/** Кэш Java изменился сам (фоновая проверка CVE): перечитать установки. */
export async function onJavaRuntimeChanged(handler: () => void): Promise<() => void> {
  try {
    const mod = await import("@tauri-apps/api/event");
    return mod.listen("launcher://java-runtime-changed", () => {
      handler();
    });
  } catch {
    return () => undefined;
  }
}

/** Подписаться на ход переноса папки данных. */export async function onDataDirectoryProgress(
  handler: (progress: DataDirectoryProgress) => void,
): Promise<() => void> {
  try {
    const mod = await import("@tauri-apps/api/event");
    return mod.listen<DataDirectoryProgress>("launcher://data-directory-progress", (event) => {
      handler(event.payload);
    });
  } catch {
    return () => undefined;
  }
}

export async function onStatsUpdated(
  handler: (stats: PlayerStats) => void,
): Promise<() => void> {
  try {
    const mod = await import("@tauri-apps/api/event");
    return mod.listen<PlayerStats>("stats-updated", (event) => {
      handler(event.payload);
    });
  } catch {
    return () => undefined;
  }
}

/** Вход по логину/паролю на auth-сервере.
 *
 * Возвращает либо сессию (профиль), либо требование второго фактора —
 * тогда UI собирает код из Telegram и зовёт `login2fa` с тем же `challenge`. */
export async function login(
  username: string,
  password: string,
): Promise<LoginOutcome> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(500);
    if (!username || !password) throw new Error("Введите логин и пароль");
    return { status: "ok", profile: { id: "0".repeat(32), name: username } };
  }
  return invoke<LoginOutcome>("login", { username, password });
}

/** Подтверждение второго фактора: код из Telegram по `challenge` из `login`. */
export async function login2fa(
  challenge: string,
  code: string,
): Promise<PlayerProfile> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(400);
    if (!code.trim()) throw new Error("Введите код из Telegram");
    return { id: "0".repeat(32), name: "dev" };
  }
  return invoke<PlayerProfile>("login_2fa", { challenge, code });
}

/** Опрос подтверждения входа кнопкой «Это я» в Telegram (обычная 2FA). */
export async function login2faStatus(
  challenge: string,
): Promise<ChallengeOutcome> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(2000);
    return { status: "approved", profile: { id: "0".repeat(32), name: "dev" } };
  }
  return invoke<ChallengeOutcome>("login_2fa_status", { challenge });
}

/** Вход без пароля по нику: подтверждается кнопкой в Telegram. */
export async function passwordlessLogin(
  username: string,
): Promise<LoginOutcome> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(500);
    if (!username.trim()) throw new Error("Введите логин");
    return {
      status: "twoFactorRequired",
      challenge: "dev-challenge",
      hint: "Подтвердите вход в Telegram",
      buttonApproval: true,
    };
  }
  return invoke<LoginOutcome>("passwordless_login", { username });
}

/** Опрос подтверждения входа без пароля. */
export async function passwordlessStatus(
  challenge: string,
): Promise<ChallengeOutcome> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(2000);
    return { status: "approved", profile: { id: "0".repeat(32), name: "dev" } };
  }
  return invoke<ChallengeOutcome>("passwordless_status", { challenge });
}

/** Запуск сброса пароля по нику: бот присылает код подтверждения. */
export async function passwordResetStart(
  username: string,
): Promise<LoginOutcome> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(500);
    if (!username.trim()) throw new Error("Введите логин");
    return {
      status: "twoFactorRequired",
      challenge: "dev-challenge",
      hint: "Введите код подтверждения из Telegram",
      buttonApproval: false,
    };
  }
  return invoke<LoginOutcome>("password_reset_start", { username });
}

/** Опрос подтверждения сброса пароля. `approved` приходит без профиля. */
export async function passwordResetStatus(
  challenge: string,
): Promise<ChallengeOutcome> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(2000);
    return { status: "approved" };
  }
  return invoke<ChallengeOutcome>("password_reset_status", { challenge });
}

/** Установка нового пароля после подтверждения сброса в Telegram. */
export async function passwordResetConfirm(
  challenge: string,
  code: string,
  newPassword: string,
): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(400);
    if (newPassword.length < 6) throw new Error("Пароль: минимум 6 символов");
    return;
  }
  await invoke<void>("password_reset_confirm", { challenge, code, newPassword });
}

/** Регистрация нового аккаунта. */
export async function register(
  username: string,
  password: string,
): Promise<PlayerProfile> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(600);
    if (username.trim().length < 3)
      throw new Error("Имя игрока: минимум 3 символа");
    if (password.length < 6) throw new Error("Пароль: минимум 6 символов");
    return { id: "0".repeat(32), name: username.trim() };
  }
  return invoke<PlayerProfile>("register", { username, password });
}

/** Завершить сессию. */
export async function logout(): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) return;
  await invoke<void>("logout");
}

/** Профиль из сохранённой сессии (автологин), либо null. */
export async function currentProfile(): Promise<PlayerProfile | null> {
  const invoke = await getInvoke();
  if (!invoke) return null;
  return invoke<PlayerProfile | null>("current_profile");
}

/** Расширенные сведения об аккаунте (привязка TG, роль). */
export async function accountInfo(): Promise<AccountInfo> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(200);
    return {
      profile: { id: "0".repeat(32), name: "dev" },
      telegramLinked: false,
      isAdmin: false,
      ban: null,
    };
  }
  return invoke<AccountInfo>("account_info");
}

/** Запросить код привязки Telegram (для включения 2FA). */
export async function telegramLinkStart(): Promise<TelegramLinkResponse> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(300);
    return { code: "DEV12345", botUsername: "stardust_bot" };
  }
  return invoke<TelegramLinkResponse>("telegram_link_start");
}

/** Отвязать Telegram (отключить 2FA); нужен текущий пароль аккаунта. */
export async function telegramUnlink(password: string): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(300);
    return;
  }
  await invoke<void>("telegram_unlink", { password });
}

/** Открыть внешнюю ссылку в браузере/Telegram через системный обработчик. */
export async function openExternal(url: string): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) {
    window.open(url, "_blank", "noreferrer");
    return;
  }
  await invoke<void>("open_external", { url });
}

/** Открыть папку в файловом менеджере. */
export async function openPath(path: string): Promise<void> {
  const invoke = await getInvoke();
  if (invoke) await invoke<void>("open_path", { path });
}

/** Открыть папку установки Java, включая системные пути вне папки данных. */
export async function openJavaPath(path: string): Promise<void> {
  const invoke = await getInvoke();
  if (invoke) await invoke<void>("open_java_path", { path });
}

/** Пути к логам лаунчера и Minecraft. */
export async function getLogPaths(): Promise<LogPaths> {
  const invoke = await getInvoke();
  if (!invoke) {
    return {
      launcherLogDir: "./logs",
      launcherLogLatest: "./logs/launcher.log",
      launcherLogFiles: [{ label: "Текущий запуск", path: "./logs/launcher.log" }],
      minecraftLogsDir: "./data/minecraft/game/logs",
      minecraftLatestLog: "./data/minecraft/game/logs/latest.log",
      minecraftDebugLog: "./data/minecraft/game/logs/debug.log",
      crashReportsDir: "./data/minecraft/game/crash-reports",
      dataDir: "./data",
      crashReportsExists: false,
    };
  }
  return invoke<LogPaths>("get_log_paths");
}

/** Прочитать последние строки лог-файла. */
export async function readLogTail(
  path: string,
  lines = 200,
): Promise<LogTail> {
  const invoke = await getInvoke();
  if (!invoke) {
    return {
      path,
      lines: ["[dev] Логи доступны только в приложении Tauri."],
      truncated: false,
      exists: false,
    };
  }
  return invoke<LogTail>("read_log_tail", { path, lines });
}

/** Открыть папку логов в файловом менеджере. */
export async function openLogFolder(kind: LogFolderKind): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) return;
  await invoke<void>("open_log_folder", { kind });
}

/** Сменить ник. Возвращает обновлённый профиль. */
export async function changeUsername(
  newUsername: string,
): Promise<PlayerProfile> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(400);
    if (newUsername.trim().length < 3)
      throw new Error("Имя игрока: минимум 3 символа");
    return { id: "0".repeat(32), name: newUsername.trim() };
  }
  return invoke<PlayerProfile>("change_username", { newUsername });
}

/** Сменить пароль (требует текущий). */
export async function changePassword(
  currentPassword: string,
  newPassword: string,
): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(400);
    if (newPassword.length < 6) throw new Error("Пароль: минимум 6 символов");
    return;
  }
  await invoke<void>("change_password", { currentPassword, newPassword });
}

/** Удалить собственный аккаунт (требует пароль). После успеха сессия сброшена. */
export async function deleteAccount(password: string): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(400);
    return;
  }
  await invoke<void>("delete_account", { password });
}

/** Прочитать настройки. */
export async function getSettings(): Promise<Settings> {
  const invoke = await getInvoke();
  if (!invoke) return { ...FALLBACK_SETTINGS };
  return invoke<Settings>("get_settings");
}

/** Сохранить настройки. */
export async function saveSettings(settings: Settings): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) return;
  await invoke<void>("save_settings", { settings });
}

/** Включить/выключить автообновление лаунчера. */
export async function setAutoUpdate(enabled: boolean): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) return;
  await invoke<void>("set_auto_update", { enabled });
}

/** Включить/выключить бета-канал обновлений лаунчера. */
export async function setBetaUpdates(enabled: boolean): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) return;
  await invoke<void>("set_beta_updates", { enabled });
}

/** Допустимый диапазон памяти JVM для текущего компьютера. */
export async function getMemoryLimits(): Promise<MemoryLimits> {
  const invoke = await getInvoke();
  if (!invoke) return { minMb: FALLBACK_MEMORY_MIN_MB, maxMb: 8192, totalMb: 16384 };
  return invoke<MemoryLimits>("get_memory_limits");
}

/** Сбросить настройки лаунчера до значений по умолчанию. */
export async function resetSettings(): Promise<Settings> {
  const invoke = await getInvoke();
  if (!invoke) return { ...FALLBACK_SETTINGS };
  return invoke<Settings>("reset_settings");
}

/** Список установок Java 21+ (быстрый поиск). */
export async function listJavaInstallations(): Promise<JavaInstallation[]> {
  const invoke = await getInvoke();
  if (!invoke) return [];
  return invoke<JavaInstallation[]>("list_java_installations");
}

/** Глубокий поиск Java 21+ по типичным корням системы. */
export async function listJavaInstallationsDeep(): Promise<JavaInstallation[]> {
  const invoke = await getInvoke();
  if (!invoke) return [];
  return invoke<JavaInstallation[]>("list_java_installations_deep");
}

/** Поставщики Java, доступные для скачивания нужного сборке мажора. */
export async function listJavaDownloadVendors(): Promise<JavaVendorInfo[]> {
  const invoke = await getInvoke();
  if (!invoke) return [];
  return invoke<JavaVendorInfo[]>("list_java_download_vendors");
}

/**
 * Java, которой реально запускается игра: нужный мажор, активная установка и
 * её уязвимость. Предупреждение и «Исправить» смотрят только на неё.
 */
export async function getJavaStatus(): Promise<JavaStatus> {
  const invoke = await getInvoke();
  if (!invoke) {
    return { requiredMajor: 21, active: null, vulnerable: false, repairable: false };
  }
  return invoke<JavaStatus>("get_java_status");
}

/** Скачать Java нужного сборке мажора от выбранного поставщика. */
export async function downloadJava(vendor: string): Promise<string> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Tauri недоступен");
  return invoke<string>("download_java", { vendor });
}

/** Скачать Temurin нужного сборке мажора в папку данных лаунчера. */
export async function downloadTemurinJava(): Promise<string> {
  return downloadJava("temurin");
}

/**
 * Поставить исправленную сборку Java по кнопке «Исправить» у предупреждения
 * о CVE-2026-114938. `vendor` — вендор активной Java, чтобы не пересаживать
 * игрока на чужую сборку без нужды. Чинится только мажор активной сборки.
 */
export async function installFixedJava(
  vendor?: string | null,
): Promise<FixedJavaResult> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Tauri недоступен");
  return invoke<FixedJavaResult>("install_fixed_java", { vendor: vendor ?? null });
}

/** Сведения о среде запуска (режим, папка данных, версия). */
export async function getAppInfo(): Promise<AppInfo> {
  const invoke = await getInvoke();
  if (!invoke) {
    return {
      mode: "portable",
      exeDir: "(dev)",
      portableMarker: true,
      dataDir: "(dev) ./data",
      version: "0.1.0",
    };
  }
  return invoke<AppInfo>("app_info");
}

/** Текущее и рекомендуемое расположение данных. */
export async function getDataDirectoryInfo(): Promise<DataDirectoryInfo> {
  const invoke = await getInvoke();
  if (!invoke) {
    return { path: "(dev) ./data", defaultPath: "(dev) ./data", selectionRequired: true };
  }
  return invoke<DataDirectoryInfo>("get_data_directory_info");
}

/** Открыть нативный выбор папки. */
export async function chooseDataDirectory(): Promise<string | null> {
  const invoke = await getInvoke();
  if (!invoke) return null;
  return invoke<string | null>("choose_data_directory");
}

/** Перенести все данные в новую пустую папку. */
export async function relocateDataDirectory(path: string): Promise<DataDirectoryInfo> {
  const invoke = await getInvoke();
  if (!invoke) return { path, defaultPath: "(dev) ./data", selectionRequired: false };
  return invoke<DataDirectoryInfo>("relocate_data_directory", { path });
}

/** Вернуть данные в стандартную папку приложения. */
export async function resetDataDirectory(): Promise<DataDirectoryInfo> {
  const invoke = await getInvoke();
  if (!invoke) return { path: "(dev) ./data", defaultPath: "(dev) ./data", selectionRequired: false };
  return invoke<DataDirectoryInfo>("reset_data_directory");
}

/** Прочитать текущий скин. */
export async function getSkin(): Promise<Skin> {
  const invoke = await getInvoke();
  if (!invoke) {
    return {
      dataUrl: localStorage.getItem(LS_SKIN),
      model: (localStorage.getItem(LS_SKIN_MODEL) as SkinModel) || "classic",
      capeUrl: null,
      source: null,
    };
  }
  return invoke<Skin>("get_skin");
}

/** Прочитать кеш скина с диска (мгновенно, без сети). */
export async function loadSkinCache(): Promise<Skin | null> {
  const invoke = await getInvoke();
  if (!invoke) return null;
  return invoke<Skin | null>("load_skin_cache");
}

/** Сохранить скин (data-URL PNG + модель). */
export async function setSkin(
  dataUrl: string,
  model: SkinModel,
): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) {
    localStorage.setItem(LS_SKIN, dataUrl);
    localStorage.setItem(LS_SKIN_MODEL, model);
    return;
  }
  await invoke<void>("set_skin", { dataUrl, model });
}

/** Скин другого игрока по UUID (data-URL PNG или null). */
export async function getPlayerSkin(uuid: string): Promise<string | null> {
  const invoke = await getInvoke();
  if (!invoke) return null;
  return invoke<string | null>("get_player_skin", { uuid });
}

/** Импортировать скин и плащ с лицензионного аккаунта (ник или UUID).
 *
 * При `keepSynced` сервер запомнит UUID источника и будет периодически
 * обновлять скин — привязка переживает смену ника на лицензии. */
export async function importSkinFromLicense(
  source: string,
  keepSynced: boolean,
): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(600);
    if (!source.trim()) throw new Error("Укажите ник или UUID лицензии");
    throw new Error("Импорт доступен только в приложении");
  }
  await invoke<void>("import_skin_from_license", { source, keepSynced });
}

/** Запустить игру: синхронизация активной сборки (модпака) + старт. */
export async function playGame(launchId: string): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(800);
    return;
  }
  await invoke<void>("play_game", { launchId });
}

/** Жив ли сейчас процесс игры. */
export async function gameRunning(): Promise<boolean> {
  const invoke = await getInvoke();
  if (!invoke) {
    return false;
  }
  return invoke<boolean>("game_running");
}

/** Опциональные моды активной сборки с состоянием вкл/выкл. */
export async function listOptionalMods(): Promise<OptionalMod[]> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(300);
    return [];
  }
  return invoke<OptionalMod[]>("list_optional_mods");
}

export interface BuildSummary {
  totalMods: number;
  optional: number;
  enabledOptional: number;
}

export async function getBuildSummary(): Promise<BuildSummary | null> {
  const invoke = await getInvoke();
  return invoke ? invoke<BuildSummary>("build_summary") : null;
}

/** Включить/выключить опциональный мод по его modId. */
export async function setModEnabled(
  modId: string,
  enabled: boolean,
): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(150);
    return;
  }
  await invoke<void>("set_mod_enabled", { modId, enabled });
}

/** Профили модов активной сборки: какой выбран и сколько модов в каждом. */
export async function listModProfiles(): Promise<ModProfileInfo[]> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(300);
    return [];
  }
  return invoke<ModProfileInfo[]>("list_mod_profiles");
}

/** Выбрать профиль модов (профили взаимоисключающие); возвращает число
 *  файлов, реально сменивших состояние. */
export async function selectModProfile(profileKey: string): Promise<number> {
  const invoke = await getInvoke();
  if (!invoke) {
    await delay(150);
    return 0;
  }
  return invoke<number>("select_mod_profile", { profileKey });
}

/** Поиск шейдерпаков на Modrinth; пустой запрос — топ по загрузкам. */
export async function searchShaders(query?: string): Promise<PackSearchHit[]> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Поиск шейдеров доступен только в приложении");
  return invoke<PackSearchHit[]>("search_shaders", { query: query ?? null });
}

/** Версии шейдерпака Modrinth по его projectId. */
export async function listShaderVersions(projectId: string): Promise<PackVersion[]> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Шейдеры доступны только в приложении");
  return invoke<PackVersion[]>("list_shader_versions", { projectId });
}

/** Скачать шейдерпак в папку shaderpacks; иконка проекта сохраняется
 *  рядом как `<filename>.icon.png`. Возвращает путь к файлу. */
export async function downloadShader(
  url: string,
  filename: string,
  iconUrl?: string | null,
): Promise<string> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Скачивание шейдеров доступно только в приложении");
  return invoke<string>("download_shader", { url, filename, iconUrl: iconUrl ?? null });
}

/** Список скачанных шейдерпаков (файлы в папке shaderpacks). */
export async function listDownloadedShaders(): Promise<DownloadedPack[]> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Шейдеры доступны только в приложении");
  return invoke<DownloadedPack[]>("list_downloaded_shaders");
}

/** Удалить скачанный шейдерпак по имени файла (и его иконку). */
export async function deleteShader(filename: string): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Шейдеры доступны только в приложении");
  return invoke<void>("delete_shader", { filename });
}

/** Поиск ресурспаков на Modrinth; пустой запрос — топ по загрузкам. */
export async function searchResourcepacks(query?: string): Promise<PackSearchHit[]> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Поиск ресурспаков доступен только в приложении");
  return invoke<PackSearchHit[]>("search_resourcepacks", { query: query ?? null });
}

/** Версии ресурспака Modrinth по его projectId. */
export async function listResourcepackVersions(projectId: string): Promise<PackVersion[]> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Ресурспаки доступны только в приложении");
  return invoke<PackVersion[]>("list_resourcepack_versions", { projectId });
}

/** Скачать ресурспак в папку resourcepacks; иконка проекта сохраняется
 *  рядом как `<filename>.icon.png`. Возвращает путь к файлу. */
export async function downloadResourcepack(
  url: string,
  filename: string,
  iconUrl?: string | null,
): Promise<string> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Скачивание ресурспаков доступно только в приложении");
  return invoke<string>("download_resourcepack", { url, filename, iconUrl: iconUrl ?? null });
}

/** Список скачанных ресурспаков (файлы в папке resourcepacks). */
export async function listDownloadedResourcepacks(): Promise<DownloadedPack[]> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Ресурспаки доступны только в приложении");
  return invoke<DownloadedPack[]>("list_downloaded_resourcepacks");
}

/** Удалить скачанный ресурспак по имени файла (и его иконку). */
export async function deleteResourcepack(filename: string): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Ресурспаки доступны только в приложении");
  return invoke<void>("delete_resourcepack", { filename });
}

/**
 * Stable builds use Tauri's signed updater. The private test channel uses the
 * same implementation; `legacy` is retained only for emergency rollback and
 * local compatibility testing. Канал (stable/beta) и прокси выбираются
 * Rust-командами signed_*: плагиновый JS-API не умеет переопределять
 * endpoints, а UpdaterExt в Rust — умеет.
 */
const LAUNCHER_UPDATE_CHANNEL =
  import.meta.env.VITE_LAUNCHER_UPDATE_CHANNEL || "stable";
const SIGNED_UPDATER_ENABLED =
  LAUNCHER_UPDATE_CHANNEL === "stable" || LAUNCHER_UPDATE_CHANNEL === "tauri-test";

/** Проверить наличие обновления лаунчера. */
export async function checkUpdate(): Promise<UpdateInfo> {
  // Подписанный апдейтер: endpoint канала (stable/beta) и прокси подставляет
  // Rust-команда signed_check_update. Legacy-путь (check_update) оставлен
  // только как аварийный откат на сборках без плагина.
  if (SIGNED_UPDATER_ENABLED) {
    const invoke = await getInvoke();
    if (!invoke) {
      await delay(400);
      return {
        available: false,
        currentVersion: "0.1.0",
        version: null,
        notes: null,
      };
    }
    return invoke<UpdateInfo>("signed_check_update");
  }

  const invoke = await getInvoke();
  if (!invoke) {
    await delay(400);
    return {
      available: false,
      currentVersion: "0.1.0",
      version: null,
      notes: null,
    };
  }
  return invoke<UpdateInfo>("check_update");
}

/** Скачать и установить обновление, затем перезапустить лаунчер. */
export async function installUpdate(): Promise<void> {
  // Подписанный апдейтер: канал (stable/beta) выбирает Rust-команда
  // signed_install_update, прогресс приходит событиями
  // launcher://update-progress (app.emit). Legacy-путь (install_update)
  // — аварийный откат на сборках без плагина.
  if (SIGNED_UPDATER_ENABLED) {
    const invoke = await getInvoke();
    if (!invoke) throw new Error("Обновление недоступно в браузерном режиме");
    await invoke<void>("signed_install_update");
    return;
  }

  const invoke = await getInvoke();
  if (!invoke) return;
  await invoke<void>("install_update");
}

/** Подписаться на прогресс обновления лаунчера. */
export async function onUpdateProgress(
  handler: (progress: UpdateProgress) => void,
): Promise<() => void> {
  // Прогресс шлут оба Rust-пути (signed и legacy) одним событием
  // launcher://update-progress через app.emit, слушаем plugin-канал.
  try {
    const mod = await import("@tauri-apps/api/event");
    const unlisten = await mod.listen<UpdateProgress>("launcher://update-progress", (event) => {
      handler(event.payload);
    });
    return () => {
      void unlisten();
    };
  } catch {
    return () => undefined;
  }
}

/** Статистика игрока (playtime, lastJoinedAt). */
export async function getStats(): Promise<PlayerStats> {
  const invoke = await getInvoke();
  if (!invoke) {
    return { playtimeSeconds: 0, lastJoinedAt: null };
  }
  return invoke<PlayerStats>("get_stats");
}

/** Публичный статус техработ; вне Tauri источник недоступен. */
export async function getMaintenanceStatus(): Promise<MaintenanceStatus | null> {
  const invoke = await getInvoke();
  return invoke ? invoke<MaintenanceStatus>("get_maintenance_status") : null;
}

/** Короткая новость для главного экрана. */
export async function getNewsHighlight(): Promise<NewsHighlight> {
  const invoke = await getInvoke();
  if (!invoke) return { featured: null, latestUpdatedAt: null };
  return invoke<NewsHighlight>("get_news_highlight");
}

/** Полная лента новостей, загружается только при открытии панели. */
export async function getNews(): Promise<NewsPost[]> {
  const invoke = await getInvoke();
  if (!invoke) return [];
  return invoke<NewsPost[]>("get_news");
}

export async function markNewsSeen(seenAt: string): Promise<PlayerProfile> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("not in tauri");
  return invoke<PlayerProfile>("mark_news_seen", { seenAt });
}

// ───── Кастомизация ника ─────

/** Получить доступные бейджи/градиенты и активный выбор. */
export async function getCustomization(): Promise<import("./types").PlayerCustomization> {
  const invoke = await getInvoke();
  if (!invoke) {
    return { availableBadges: [], availableGradients: [], activeBadgeId: null, activeGradientId: null };
  }
  return invoke<import("./types").PlayerCustomization>("get_customization");
}

/** Установить активные бейдж и градиент. */
export async function setActiveCustomization(
  badgeId: number | null,
  gradientId: number | null,
): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) return;
  await invoke("set_active_customization", { badgeId, gradientId });
}

/** Открыть отдельное окно отладки анимаций. */
export async function openDebugWindow(): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) throw new Error("Отладочное окно доступно только в приложении");
  await invoke<void>("open_debug_window");
}

export async function abortBuild(launchId: string): Promise<void> {
  const invoke = await getInvoke();
  if (!invoke) return;
  await invoke<void>("stop_game", { launchId });
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}
