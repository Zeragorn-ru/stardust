// Типы, разделяемые между UI и Rust-бэкендом лаунчера.
// Зеркалят структуры из crate `protocol` и Tauri-команд.

export interface PlayerProfile {
  /** UUID без дефисов (формат Mojang). */
  id: string;
  /** Имя игрока. */
  name: string;
  /** Активный бейдж (эмодзи-префикс), если выбран. */
  activeBadge?: Pick<Badge, "id" | "emoji" | "color" | "bold"> | null;
  /** Активный градиент (раскраска ника), если выбран. */
  activeGradient?: Pick<Gradient, "id" | "colorStart" | "colorEnd" | "bold"> | null;
  /** Активный бан на подключение к Minecraft-серверу. Лаунчер доступен. */
  ban?: BanInfo | null;
  /** Время последней прочитанной новости (ISO). */
  newsSeenAt?: string | null;
}

export interface BanInfo {
  /** null/undefined — бан навсегда. */
  bannedUntil?: string | null;
  reason?: string | null;
}

/** Бейдж для выбора. */
export interface Badge {
  id: number;
  emoji: string;
  label: string;
  color: string;
  bold?: boolean;
}

/** Градиент для выбора. */
export interface Gradient {
  id: number;
  label: string;
  colorStart: string;
  colorEnd: string;
  bold?: boolean;
}

/** Информация о кастомизации игрока. */
export interface PlayerCustomization {
  availableBadges: Badge[];
  availableGradients: Gradient[];
  activeBadgeId: number | null;
  activeGradientId: number | null;
  ownedBadgeIds?: number[];
  ownedGradientIds?: number[];
}

/** Расширенные сведения об аккаунте владельца (вкладка «Аккаунт»). */
export interface AccountInfo {
  profile: PlayerProfile;
  /** Привязан ли Telegram для 2FA. */
  telegramLinked: boolean;
  /** Имеет ли аккаунт права администратора. */
  isAdmin: boolean;
  /** Активный бан на подключение к Minecraft-серверу. */
  ban?: BanInfo | null;
}

/** Результат входа: либо сессия (профиль), либо требование второго фактора. */
export type LoginOutcome =
  | { status: "ok"; profile: PlayerProfile }
  | {
      status: "twoFactorRequired";
      challenge: string;
      hint?: string;
      /** Подтверждение кнопкой в Telegram: опрашивать статус вместо ввода кода. */
      buttonApproval: boolean;
    };

/** Результат опроса кнопочного подтверждения (вход без пароля / 2FA / сброс).
 *
 * Для сценариев входа `approved` несёт профиль (сессия уже сохранена в
 * бэкенде). Для сброса пароля `approved` приходит без профиля — нужно показать
 * форму нового пароля и вызвать `passwordResetConfirm`. */
export type ChallengeOutcome =
  | { status: "pending" }
  | { status: "approved"; profile?: PlayerProfile }
  | { status: "denied" }
  | { status: "expired" };

/** Ответ на запрос кода привязки Telegram. */
export interface TelegramLinkResponse {
  /** Код для команды `/start <code>` боту. */
  code: string;
  /** Username бота (без `@`), если известен. */
  botUsername?: string;
  /** Готовая deep-link `https://t.me/<bot>?start=<code>`, если известен бот. */
  deepLink?: string;
}

export type JavaProvider = "auto" | "temurin" | "corretto" | "microsoft" | "zulu" | "system" | "custom";

/** Найденная установка Java 21+. */
export interface JavaInstallation {
  path: string;
  home: string;
  version: string;
  major: number;
  source: string;
  /** Сборка содержит незакрытую CVE-2026-114938 (RCE в компиляторе). */
  vulnerable: boolean;
  /** Уязвимый путь реально достижим на этом CPU (нужен x86-64 с AVX-512 VBMI). */
  cpuExposed: boolean;
}

/** Поставщик Java для скачивания. */
export interface JavaVendorInfo {
  id: string;
  name: string;
  label: string;
}

/** Java, которой реально запускается активная сборка. */
export interface JavaStatus {
  /** Мажор, который требует сборка (21, 25, …). */
  requiredMajor: number;
  /** Активная установка; `null` — Java ещё не найдена, её скачает запуск. */
  active: JavaInstallation | null;
  /** Активная Java уязвима к CVE-2026-114938. */
  vulnerable: boolean;
  /** Её можно починить кнопкой «Исправить» (рантайм лаунчера). */
  repairable: boolean;
}

/** Результат кнопки «Исправить» у предупреждения о CVE-2026-114938. */
export interface FixedJavaResult {
  /** Путь установленной исправной сборки. */
  path: string;
  /** Вендор установленной сборки (настройки переводятся на него). */
  vendor: string;
  /** Мажоры Java, для которых встала исправная сборка. */
  patchedMajors: number[];
}

export interface MemoryLimits {
  minMb: number;
  maxMb: number;
  totalMb: number;
}

export interface Settings {
  /** Выделяемая память JVM, МБ. */
  memoryMb: number;
  /** Сколько файлов качать одновременно (библиотеки, ассеты, моды). */
  downloadConcurrency: number;
  /** Показывать 3D-модель скина на главном экране. */
  show3dModel: boolean;
  proxyType: "system" | "builtin" | "builtinSocks" | "none";
  /** Источник Java для запуска игры. */
  javaProvider?: JavaProvider;
  /** Путь к java, если javaProvider = custom. */
  javaCustomPath?: string | null;
  /** Админский режим: не синхронизировать локальную сборку перед запуском. */
  skipBuildCheck: boolean;
  /** Проверять и устанавливать обновления лаунчера автоматически. */
  autoUpdate: boolean;
  syncXaeroMaps: boolean;
  /** Устанавливать pre-release (бета) версии лаунчера. */
  betaUpdates: boolean;
  /** Показывать вкладку «Отладка» администратору. */
  debugEnabled: boolean;
  /** Акцентный цвет интерфейса. */
  accent?: "violet" | "gold" | "custom";
  /** Hex кастомного акцента (#RRGGBB), если accent = custom. */
  customAccent?: string | null;
  /** Тема оформления: классическая или AMOLED. */
  theme?: "classic" | "amoled";
}

/** Режим запуска лаунчера. */
export type LaunchMode = "portable" | "installed";

/** Сведения о среде запуска (read-only, для экрана настроек). */
export interface AppInfo {
  mode: LaunchMode;
  /** Абсолютный путь к папке, где лежит exe. */
  exeDir: string;
  /** Найден ли рядом с exe portable.txt/.portable. */
  portableMarker: boolean;
  /** Абсолютный путь к папке данных лаунчера. */
  dataDir: string;
  /** Версия лаунчера. */
  version: string;
}

/** Расположение данных лаунчера и необходимость выбрать его при первом запуске. */
export interface DataDirectoryInfo {
  path: string;
  defaultPath: string;
  selectionRequired: boolean;
}

/** Прогресс переноса папки данных. */
export interface DataDirectoryProgress {
  phase: "scanning" | "copying" | "finalizing";
  label: string;
  fraction: number | null;
  copiedBytes: number;
  totalBytes: number;
  copiedFiles: number;
  totalFiles: number;
}

/** Модель скина: classic (4px руки) или slim (3px руки). */
export type SkinModel = "classic" | "slim";

/** Скин игрока. */
export interface Skin {
  /** data-URL PNG, либо null если скин не задан. */
  dataUrl: string | null;
  model: SkinModel;
  /** data-URL PNG плаща, либо null если плащ не задан. */
  capeUrl: string | null;
  /** UUID лицензии-источника, если скин синхронизируется с Mojang. */
  source?: string | null;
}

/** Результат проверки обновлений лаунчера. */
export interface UpdateInfo {
  /** Доступна ли новая версия. */
  available: boolean;
  /** Текущая версия лаунчера. */
  currentVersion: string;
  /** Версия обновления, если доступно. */
  version: string | null;
  /** Заметки к релизу, если есть. */
  notes: string | null;
}

/** Прогресс обновления лаунчера (отдельно от прогресса запуска игры). */
export interface UpdateProgress {
  /** Фаза: "downloading_bootstrap" | "downloading_installer" | "verifying_sha256" | "launching" | "error". */
  phase: string;
  /** Описание для отображения. */
  label: string;
  /** Общий прогресс 0..1. */
  fraction: number | null;
  /** Сколько байт скачано. */
  downloadedBytes: number | null;
  /** Общий размер файла. */
  totalBytes: number | null;
  /** Скорость загрузки (байт/сек). */
  speedBytesPerSec: number | null;
  /** Оставшееся время (секунды). */
  etaSeconds: number | null;
}

/** Опциональный мод активной сборки (вкладка «Сборка»). */
export interface OptionalMod {
  /** Стабильный идентификатор (modId из манифеста). */
  modId: string;
  /** Человекочитаемое имя. */
  name: string;
  /** Короткое описание, либо null. */
  description: string | null;
  /** Включён ли мод у текущего игрока. */
  enabled: boolean;
  /** Размер файла в байтах. */
  size: number;
  /** modId конфликтующих опциональных модов. */
  conflictsWith: string[];
  /** Профили, в которых состоит мод; пусто = «общий» (есть во всех). */
  profiles: string[];
  /** Недоступен ли мод в выбранном профиле: не переключается руками
   *  и принудительно выключен, пока не выбран профиль с его тегом. */
  locked: boolean;
  /** Опциональный ли мод: у неопционального нет ручного тумблера,
   *  его состояние полностью определяет выбранный профиль. */
  optional: boolean;
}

/** Профиль модов (пресет «Производительность»/«Качество») активной сборки. */
export interface ModProfileInfo {
  /** Стабильный ключ профиля. */
  key: string;
  /** Человекочитаемое имя. */
  name: string;
  /** Короткое описание, либо null. */
  description: string | null;
  /** Выбран ли профиль (профили взаимоисключающие, выбран ровно один). */
  selected: boolean;
  /** Сколько опциональных модов входит в профиль. */
  modCount: number;
}

/** Этап работы лаунчера, влияет на отображаемый экран/состояние. */
export type LauncherPhase =
  | "idle"
  | "checking"
  | "downloading"
  | "extracting"
  | "launching"
  | "running"
  | "error";

/** Прогресс обновления/запуска, приходит событиями из бэкенда. */
export interface Progress {
  phase: LauncherPhase;
  /** Человекочитаемое описание текущего шага. */
  label: string;
  /** 0..1; null — неопределённый прогресс. */
  fraction: number | null;
  /**
   * Доля текущего этапа 0..1. `fraction` — общий прогресс всей подготовки,
   * у первой загрузки (Java) он упирается в вес этапа, поэтому для прогресса
   * отдельной загрузки берём это поле.
   */
  stageFraction?: number | null;
  /** Сколько байт уже готово в рамках текущего шага. */
  downloadedBytes?: number | null;
  /** Общий размер текущего шага, если известен. */
  totalBytes?: number | null;
  /** Скорость скачивания, байт/сек. */
  speedBytesPerSec?: number | null;
  /** Оставшееся время, секунд. */
  etaSeconds?: number | null;
}

/** Статистика игрока. */
export interface PlayerStats {
  /** Суммарное время игры, секунды. */
  playtimeSeconds: number;
  /** ISO-8601 дата последнего подтверждённого захода на сервер, либо null. */
  lastJoinedAt: string | null;
}

export interface MaintenanceStatus {
  enabled: boolean;
  comment: string;
}

export interface NewsSummary {
  id: number;
  title: string;
  excerpt: string;
  authorName: string;
  pinned: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface NewsHighlight {
  featured: NewsSummary | null;
  latestUpdatedAt: string | null;
}

export interface NewsPost extends NewsSummary {
  markdown: string;
}

/** Пути к логам лаунчера и Minecraft. */
export interface LogPaths {
  launcherLogDir: string;
  launcherLogLatest: string;
  launcherLogFiles: LogFile[];
  minecraftLogsDir: string;
  minecraftLatestLog: string;
  minecraftDebugLog: string;
  crashReportsDir: string;
  dataDir: string;
  legacyGameDir?: string | null;
  activeGameDir?: string | null;
  crashReportsExists: boolean;
}

/** Лог-файл, доступный для просмотра в лаунчере. */
export interface LogFile {
  label: string;
  path: string;
}

/** Хвост лог-файла. */
export interface LogTail {
  path: string;
  lines: string[];
  truncated: boolean;
  exists: boolean;
}

/** Пак (шейдерпак/ресурспак) в результатах поиска Modrinth. */
export interface PackSearchHit {
  projectId: string;
  slug: string;
  title: string;
  description: string;
  iconUrl: string | null;
  downloads: number;
  follows: number;
}

/** Скачанный пак (в папке shaderpacks или resourcepacks). */
export interface DownloadedPack {
  filename: string;
  size: number;
  /** Иконка пака (base64 PNG), если сохранена рядом с архивом. */
  iconBase64?: string | null;
}

/** Файл версии пака (обычно один, primary — основной JAR). */
export interface PackFile {
  url: string;
  filename: string;
  size: number;
  primary: boolean;
}

/** Версия пака Modrinth со списком файлов. */
export interface PackVersion {
  id: string;
  versionNumber: string;
  name: string;
  gameVersions: string[];
  loaders: string[];
  files: PackFile[];
}

export type LogFolderKind = "launcherLogs" | "minecraftLogs" | "crashReports";
