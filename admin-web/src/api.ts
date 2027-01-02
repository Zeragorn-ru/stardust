// HTTP-клиент админки. Токен админа храним в localStorage и шлём как Bearer.
//
// Базовый префикс пустой: в dev запросы идут на относительные пути и
// проксируются Vite на admin-server; в проде статику и API раздаёт один хост.

import type {
  Account,
  AccountsPageResponse,
  Badge,
  BackupObject,
  BackupStatus,
  BuildCheckResult,
  BuildDetail,
  BuildFile,
  BuildHeader,
  BuildRun,
  CreateBuildInput,
  DepsCheckResult,
  ExternalPurgePlayer,
  Gradient,
  Guide,
  InstallModRequest,
  InstallModResult,
  LauncherChannel,
  LauncherRelease,
  MaintenanceStatus,
  ModDetail,
  ModHit,
  ModProfile,
  ModSource,
  ModVersion,
  NewsPost,
  PlayerCustomization,
  PlayerStats,
  PromoteStatus,
  Season,
  SeasonArchiveStatus,
  SetLatestStatus,
  Settings,
  ServerTelemetry,
  ServerLogsResponse,
  ServerLogEntry,
  CrashAiAnalysis,
  ClientTelemetryEntry,
  ExternalModAllowlistEntry,
  ExternalModBlockRule,
  ExternalModFile,
  ExternalModFileVerdict,
  UploadMeta,
  UsernameHistoryPage,
} from "./types";
import { baseName } from "./format";
import type {
  AccountSort,
  ActivityFilter,
  RoleFilter,
  SortDirection,
  StatusFilter,
  TelegramFilter,
} from "./accountFilters";

const TOKEN_KEY = "admin_token";

export function getToken(): string | null {
  return localStorage.getItem(TOKEN_KEY);
}

export function setToken(token: string | null): void {
  if (token) {
    localStorage.setItem(TOKEN_KEY, token);
  } else {
    localStorage.removeItem(TOKEN_KEY);
  }
}

// Токен отозван сервером (401): сбрасываем локально и оповещаем провайдера
// сессии, чтобы интерфейс ушёл на экран входа, а не продолжал сыпать ошибками.
function onAuthRejected(): void {
  setToken(null);
  window.dispatchEvent(new Event("auth-expired"));
}

/// Ошибка с человекочитаемым сообщением от сервера.
export class ApiError extends Error {
  status: number;
  data: unknown;
  constructor(status: number, message: string, data?: unknown) {
    super(message);
    this.status = status;
    this.data = data;
  }
}

export type SkinModel = "classic" | "slim";

export interface AccountSkin {
  url: string;
  model: SkinModel;
}

/// Кэш скинов: не больше этого числа записей (записи в Map идут в порядке
/// вставки, так что «самые старые» — в начале). Каждый кэшированный скин —
/// это Object URL на blob: без лимита они копятся до перезагрузки страницы.
const SKIN_CACHE_LIMIT = 64;

const accountSkinCache = new Map<
  string,
  AccountSkin | null | Promise<AccountSkin | null>
>();

/** Вытесняет старейшие записи, ревокая их Object URL. */
function evictSkinCache(): void {
  while (accountSkinCache.size > SKIN_CACHE_LIMIT) {
    const entry = accountSkinCache.entries().next();
    if (entry.done) break;
    const [oldestUuid, oldest] = entry.value;
    accountSkinCache.delete(oldestUuid);
    if (oldest && !(oldest instanceof Promise)) URL.revokeObjectURL(oldest.url);
  }
}

async function request<T>(
  method: string,
  path: string,
  body?: unknown,
): Promise<T> {
  const headers: Record<string, string> = {};
  const token = getToken();
  if (token) headers["Authorization"] = `Bearer ${token}`;

  let payload: BodyInit | undefined;
  if (body instanceof FormData) {
    payload = body;
  } else if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    payload = JSON.stringify(body);
  }

  const resp = await fetch(path, { method, headers, body: payload });
  if (resp.status === 204) return undefined as T;

  // Протухший/отозванный токен: выходим сразу, дальнейшие запросы бессмысленны.
  // Всё, что относится к самому логину (включая опрос 2FA), исключаем: 401 там
  // означает «неверный код/истёкший challenge», а не мёртвую сессию. Иначе
  // 401 от ручного login2fa мог бы стереть токен, только что выданный poll-ом.
  if (resp.status === 401 && token && !path.startsWith("/api/login")) {
    onAuthRejected();
  }

  const text = await resp.text();
  const data = text ? safeJson(text) : undefined;
  if (!resp.ok) {
    const message =
      (data && typeof data === "object" && "error" in data
        ? String((data as { error: unknown }).error)
        : null) ?? `Ошибка ${resp.status}`;
    throw new ApiError(resp.status, message, data);
  }
  return data as T;
}

function safeJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    // Сервер вернул не-JSON (страница ошибки прокси, обрыв ответа): без
    // лога причина теряется — «undefined» в консоли ничего не объяснит.
    console.warn("Ответ сервера не разобрался как JSON:", text.slice(0, 300));
    return undefined;
  }
}

/** Query-строка для эндпоинтов /api/mods/*. */
function modSearchParams(params: {
  source: string;
  query?: string;
  projectId?: string;
  loader?: string;
  mcVersion?: string;
  offset?: number;
  sort?: string;
  categories?: string[];
}): string {
  const qs = new URLSearchParams({ source: params.source });
  if (params.query) qs.set("query", params.query);
  if (params.projectId) qs.set("projectId", params.projectId);
  if (params.loader) qs.set("loader", params.loader);
  if (params.mcVersion) qs.set("mcVersion", params.mcVersion);
  if (params.offset != null && params.offset > 0) qs.set("offset", String(params.offset));
  if (params.sort) qs.set("sort", params.sort);
  if (params.categories && params.categories.length > 0) {
    qs.set("categories", params.categories.join(","));
  }
  return qs.toString();
}

export interface LoginResult {
  status: "ok" | "two_factor_required";
  token?: string;
  username?: string;
  uuid?: string;
  challenge?: string;
}

export interface Login2faStatus {
  status: "pending" | "approved" | "denied" | "expired";
  auth?: {
    profile: { name: string };
    token: string;
  };
}

export interface SftpHostKeyChanged {
  host: string;
  fingerprint: string;
  knownFingerprint: string;
}

export interface SftpHostKeyConfirmation {
  confirmed_host: string;
  confirmed_fingerprint: string;
  known_fingerprint: string;
}

export interface SyncStatus {
  hostKeyChanged?: SftpHostKeyChanged | null;
  buildId?: number | null;
  state: "idle" | "running" | "success" | "error";
  phase: string;
  current: number;
  total: number;
  uploaded: number;
  skipped: number;
  deleted: number;
  error?: string | null;
  startedAt?: string | null;
  finishedAt?: string | null;
}

export const api = {
  async login(username: string, password: string): Promise<LoginResult> {
    return request<LoginResult>("POST", "/api/login", {
      username,
      password,
    });
  },

  /** Второй фактор (Telegram): код по challenge из login(). */
  async login2fa(challenge: string, code: string): Promise<LoginResult> {
    const res = await request<LoginResult>("POST", "/api/login/2fa", {
      challenge,
      code,
    });
    if (res.token) setToken(res.token);
    return res;
  },

  async login2faStatus(challenge: string): Promise<Login2faStatus> {
    // Токен сохраняет вызывающий компонент — только когда он действительно
    // собирается войти. Иначе заброшенный опрос (размонтирование, отменённый
    // challenge) оставлял бы в localStorage живую сессию.
    return request<Login2faStatus>("POST", "/api/login/2fa/status", {
      challenge,
    });
  },

  async logout(): Promise<void> {
    try {
      await request<void>("POST", "/api/logout");
    } finally {
      setToken(null);
    }
  },

  me(): Promise<{ username: string; uuid: string }> {
    return request("GET", "/api/me");
  },

  listBuilds(): Promise<BuildHeader[]> {
    return request("GET", "/api/builds");
  },

  listNews(): Promise<NewsPost[]> { return request("GET", "/api/news"); },
  createNews(input: Pick<NewsPost, "title" | "markdown" | "pinned">): Promise<NewsPost> { return request("POST", "/api/news", input); },
  updateNews(id: number, input: Pick<NewsPost, "title" | "markdown" | "pinned">): Promise<NewsPost> { return request("PATCH", `/api/news/${id}`, input); },
  deleteNews(id: number): Promise<void> { return request("DELETE", `/api/news/${id}`); },

  listGuides(): Promise<Guide[]> { return request("GET", "/api/guides"); },
  createGuide(input: Omit<Guide, "id" | "authorName" | "createdAt" | "updatedAt">): Promise<Guide> { return request("POST", "/api/guides", input); },
  updateGuide(id: number, input: Omit<Guide, "id" | "authorName" | "createdAt" | "updatedAt">): Promise<Guide> { return request("PATCH", `/api/guides/${id}`, input); },
  deleteGuide(id: number): Promise<void> { return request("DELETE", `/api/guides/${id}`); },

  getBuild(id: number): Promise<BuildDetail> {
    return request("GET", `/api/builds/${id}`);
  },

  createBuild(input: CreateBuildInput): Promise<{ id: number }> {
    return request("POST", "/api/builds", input);
  },

  deleteBuild(id: number): Promise<void> {
    return request("DELETE", `/api/builds/${id}`);
  },

  activateBuild(id: number): Promise<void> {
    return request("POST", `/api/builds/${id}/activate`);
  },

  // Клонирует сборку со всеми файлами в новую (неактивную). Имя
  // необязательное — сервер сам подставит «<имя> (копия)».
  cloneBuild(id: number, name?: string): Promise<{ id: number }> {
    return request("POST", `/api/builds/${id}/clone`, name ? { name } : {});
  },

  // Загрузка с прогрессом через XHR (fetch не даёт upload-progress).
  uploadFileProgress(
    buildId: number,
    file: File,
    meta: UploadMeta,
    onProgress?: (fraction: number) => void,
  ): Promise<BuildFile> {
    return new Promise<BuildFile>((resolve, reject) => {
      const form = new FormData();
      form.append("meta", JSON.stringify(meta));
      form.append("file", file, file.name);

      const xhr = new XMLHttpRequest();
      xhr.open("POST", `/api/builds/${buildId}/files`);
      const token = getToken();
      if (token) xhr.setRequestHeader("Authorization", `Bearer ${token}`);
      // Файлы сборки бывают до сотен МБ, поэтому таймаут — не на весь запрос,
      // а на застой: 120 с без единого байта прогресса = «источник умер».
      let stallTimer: ReturnType<typeof setTimeout> | undefined;
      const STALL_TIMEOUT_MS = 120_000;
      const armStall = () => {
        clearTimeout(stallTimer);
        stallTimer = setTimeout(() => xhr.abort(), STALL_TIMEOUT_MS);
      };
      xhr.upload.onprogress = (e) => {
        armStall();
        if (e.lengthComputable && onProgress) onProgress(e.loaded / e.total);
      };
      armStall();
      xhr.onload = () => {
        clearTimeout(stallTimer);
        const text = xhr.responseText;
        const data = text ? safeJson(text) : undefined;
        if (xhr.status >= 200 && xhr.status < 300) {
          resolve(data as BuildFile);
        } else {
          if (xhr.status === 401 && token) onAuthRejected();
          const message =
            data && typeof data === "object" && "error" in data
              ? String((data as { error: unknown }).error)
              : `Ошибка ${xhr.status}`;
          reject(new ApiError(xhr.status, message));
        }
      };
      xhr.onabort = () =>
        reject(new ApiError(0, `Загрузка прервана: нет прогресса ${STALL_TIMEOUT_MS / 1000} с`));
      xhr.onerror = () => {
        clearTimeout(stallTimer);
        reject(new ApiError(0, "Сетевая ошибка при загрузке"));
      };
      xhr.send(form);
    });
  },

  // Создаёт новый (по умолчанию пустой) файл по пути. Содержимое
  // редактируется отдельно через редактор. Реализовано поверх загрузки.
  createFile(
    buildId: number,
    meta: UploadMeta,
    content = "",
  ): Promise<BuildFile> {
    const file = new File([content], baseName(meta.path), {
      type: "text/plain",
    });
    return this.uploadFileProgress(buildId, file, meta);
  },

  deleteFile(fileId: number): Promise<void> {
    return request("DELETE", `/api/builds/files/${fileId}`);
  },

  updateFile(fileId: number, patch: Partial<UploadMeta>): Promise<BuildFile> {
    return request("PATCH", `/api/builds/files/${fileId}`, patch);
  },

  // Профили опциональных модов сборки (пресеты «Производительность»/«Качество»).
  listModProfiles(buildId: number): Promise<ModProfile[]> {
    return request("GET", `/api/builds/${buildId}/mod-profiles`);
  },

  upsertModProfile(
    buildId: number,
    input: { key: string; name: string; description?: string; sortOrder?: number },
  ): Promise<ModProfile> {
    return request("POST", `/api/builds/${buildId}/mod-profiles`, input);
  },

  deleteModProfile(buildId: number, key: string): Promise<void> {
    return request("DELETE", `/api/builds/${buildId}/mod-profiles/${key}`);
  },

  // Скачивает указанные файлы с CDN прямо на сервер и кладёт их в сборку.
  // Браузер в передаче байтов не участвует: сервер сам считает SHA-1 и
  // регистрирует файл, а мы получаем результат построчно (в т.ч. ошибки).
  installMods(buildId: number, items: InstallModRequest[]): Promise<InstallModResult[]> {
    return request("POST", `/api/builds/${buildId}/install-mods`, items);
  },

  searchMods(params: {
    source: ModSource;
    query: string;
    loader?: string;
    mcVersion?: string;
    offset?: number;
    sort?: string;
    categories?: string[];
  }): Promise<{ hits: ModHit[]; totalCount: number }> {
    return request("GET", `/api/mods/search?${modSearchParams(params)}`);
  },

  modVersions(params: {
    source: ModSource;
    projectId: string;
    loader?: string;
    mcVersion?: string;
  }): Promise<{ versions: ModVersion[] }> {
    return request("GET", `/api/mods/versions?${modSearchParams(params)}`);
  },

  // Одна лучшая версия проекта под MC/загрузчик — для автоустановки
  // зависимостей мода (пользователь их не выбирает).
  resolveMod(params: {
    source: ModSource;
    projectId: string;
    loader?: string;
    mcVersion?: string;
  }): Promise<{ version: ModVersion | null }> {
    return request("GET", `/api/mods/resolve?${modSearchParams(params)}`);
  },

  /** Полные детали мода (описание, галерея, ссылки). */
  modDetail(params: { source: ModSource; projectId: string }): Promise<ModDetail> {
    const p = new URLSearchParams({ source: params.source, projectId: params.projectId });
    return request<ModDetail>("GET", `/api/mods/detail?${p}`);
  },

  // Содержимое файла читаем напрямую из контент-адресного хранилища по sha1.
  async getFileContent(sha1: string): Promise<string> {
    const headers: Record<string, string> = {};
    const token = getToken();
    if (token) headers["Authorization"] = `Bearer ${token}`;
    const resp = await fetch(`/files/${sha1}`, { headers });
    if (resp.status === 401 && token) onAuthRejected();
    if (!resp.ok) throw new ApiError(resp.status, `Ошибка ${resp.status}`);
    return resp.text();
  },

  updateFileContent(
    fileId: number,
    content: string,
    baseSha1?: string,
  ): Promise<BuildFile> {
    // baseSha1 — optimistic-concurrency: сервер отвергнет сохранение 409,
    // если файл менялся после того, как редактор его открыл.
    return request("PUT", `/api/builds/files/${fileId}/content`, {
      content,
      ...(baseSha1 ? { baseSha1 } : {}),
    });
  },

  // Скачивает папку сборки одним zip-архивом: сервер собирает его на лету
  // из контент-адресных блобов. Токен и обработка ошибок — как в request(),
  // но ответ бинарный, поэтому отдельно.
  async downloadFolderArchive(buildId: number, path: string): Promise<void> {
    const headers: Record<string, string> = {};
    const token = getToken();
    if (token) headers["Authorization"] = `Bearer ${token}`;

    const resp = await fetch(
      `/api/builds/${buildId}/folder-archive?path=${encodeURIComponent(path)}`,
      { headers },
    );
    if (resp.status === 401 && token) onAuthRejected();
    if (!resp.ok) {
      const message = await errorMessage(resp);
      throw new ApiError(resp.status, message);
    }

    const blob = await resp.blob();
    // Имя берём из Content-Disposition, если сервер прислал распарсиваемое.
    const filename = filenameFromDisposition(
      resp.headers.get("Content-Disposition"),
    ) ?? `${path.split("/").pop() || "folder"}.zip`;
    const url = URL.createObjectURL(blob);
    try {
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = filename;
      anchor.click();
    } finally {
      URL.revokeObjectURL(url);
    }
  },

  listAccounts(): Promise<Account[]> {
    return request("GET", "/api/accounts");
  },

  /** Серверная страница аккаунтов: поиск, фильтры, сортировка, пагинация. */
  getAccountsPage(params: {
    q?: string;
    role?: RoleFilter;
    status?: StatusFilter;
    telegram?: TelegramFilter;
    activity?: ActivityFilter;
    sort: AccountSort;
    dir: SortDirection;
    limit: number;
    offset: number;
  }): Promise<AccountsPageResponse> {
    const qs = new URLSearchParams();
    if (params.q?.trim()) qs.set("q", params.q.trim());
    if (params.role && params.role !== "all") qs.set("role", params.role);
    if (params.status && params.status !== "all") qs.set("status", params.status);
    if (params.telegram && params.telegram !== "all") qs.set("telegram", params.telegram);
    if (params.activity && params.activity !== "all") qs.set("activity", params.activity);
    qs.set("sort", params.sort);
    qs.set("dir", params.dir);
    qs.set("limit", String(params.limit));
    qs.set("offset", String(params.offset));
    return request("GET", `/api/accounts/page?${qs.toString()}`);
  },

  /** Пакетная статистика по UUID одним запросом (ключи — UUID без дефисов). */
  getAccountsStats(uuids: string[]): Promise<Record<string, PlayerStats>> {
    return request("POST", "/api/accounts/stats", { uuids });
  },

  getServerTelemetry(): Promise<ServerTelemetry> {
    return request("GET", "/api/server/telemetry");
  },

  getServerLogs(): Promise<ServerLogsResponse> {
    return request("GET", "/api/server/logs");
  },
  getServerLog(id: number): Promise<ServerLogEntry> {
    return request("GET", `/api/server/logs/${id}`);
  },
  /** Ручной (пере)анализ краша через AI. Долгий запрос — ждёт ответа провайдера. */
  analyzeServerLog(id: number): Promise<CrashAiAnalysis> {
    return request("POST", `/api/server/logs/${id}/analyze`);
  },
  listExternalModAllowlist(): Promise<{ entries: ExternalModAllowlistEntry[] }> {
    return request("GET", "/api/server/external-mod-allowlist");
  },
  allowExternalMod(input: { modId: string; jarName: string; sha256: string }): Promise<void> {
    return request("POST", "/api/server/external-mod-allowlist", input);
  },
  removeExternalModAllowlist(id: number): Promise<void> {
    return request("DELETE", `/api/server/external-mod-allowlist/${id}`);
  },
  listExternalModBlockRules(): Promise<{ rules: ExternalModBlockRule[] }> {
    return request("GET", "/api/server/external-mod-block-rules");
  },
  addExternalModBlockRule(input: { sha256?: string; nameSubstring?: string }): Promise<void> {
    return request("POST", "/api/server/external-mod-block-rules", input);
  },
  removeExternalModBlockRule(id: number): Promise<void> {
    return request("DELETE", `/api/server/external-mod-block-rules/${id}`);
  },
  listExternalPurgePlayers(): Promise<{ players: ExternalPurgePlayer[] }> {
    return request("GET", "/api/server/external-purge-players");
  },
  addExternalPurgePlayer(input: { username: string }): Promise<void> {
    return request("POST", "/api/server/external-purge-players", input);
  },
  removeExternalPurgePlayer(uuid: string): Promise<void> {
    return request("DELETE", `/api/server/external-purge-players/${uuid}`);
  },
  listExternalModFiles(): Promise<{ files: ExternalModFile[] }> {
    return request("GET", "/api/server/external-files");
  },
  async analyzeExternalModFile(sha256: string): Promise<ExternalModFileVerdict> {
    return request("POST", `/api/server/external-files/${sha256}/analyze`);
  },
  // Скачивание бинарное — как folder-archive: отдельный fetch с токеном,
  // имя файла из Content-Disposition.
  async downloadExternalModFile(sha256: string): Promise<void> {
    const headers: Record<string, string> = {};
    const token = getToken();
    if (token) headers["Authorization"] = `Bearer ${token}`;
    const resp = await fetch(`/api/server/external-files/${sha256}/download`, { headers });
    if (resp.status === 401 && token) onAuthRejected();
    if (!resp.ok) {
      const message = await errorMessage(resp);
      throw new ApiError(resp.status, message);
    }
    const blob = await resp.blob();
    const filename = filenameFromDisposition(resp.headers.get("Content-Disposition")) ?? sha256;
    const url = URL.createObjectURL(blob);
    try {
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = filename;
      anchor.click();
    } finally {
      URL.revokeObjectURL(url);
    }
  },
  generateServerTelemetryToken(): Promise<{ token: string }> {
    return request("POST", "/api/settings/server-token/generate");
  },

  renameAccount(uuid: string, username: string): Promise<Account> {
    return request("PATCH", `/api/accounts/${uuid}`, { username });
  },

  deleteAccount(uuid: string): Promise<void> {
    return request("DELETE", `/api/accounts/${uuid}`);
  },

  banAccount(
    uuid: string,
    opts: { durationSecs?: number; reason?: string } = {},
  ): Promise<Account> {
    return request("POST", `/api/accounts/${uuid}/ban`, opts);
  },

  unbanAccount(uuid: string): Promise<Account> {
    return request("POST", `/api/accounts/${uuid}/unban`);
  },

  setRole(uuid: string, role: "admin" | "user"): Promise<Account> {
    return request("POST", `/api/accounts/${uuid}/role`, { role });
  },

  // Сброс пароля аккаунта админом (старый пароль не нужен).
  setPassword(uuid: string, password: string): Promise<void> {
    return request("POST", `/api/accounts/${uuid}/password`, { password });
  },

  // Отвязать Telegram от аккаунта (например, игрок потерял доступ).
  unlinkTelegram(uuid: string): Promise<Account> {
    return request("DELETE", `/api/accounts/${uuid}/telegram`);
  },

  // Вручную задать или очистить Telegram chat_id у аккаунта.
  setTelegram(uuid: string, chatId: string | null): Promise<Account> {
    return request("PUT", `/api/accounts/${uuid}/telegram`, {
      chat_id: chatId,
    });
  },

  getSettings(): Promise<Settings> {
    return request("GET", "/api/settings");
  },

  getMaintenance(): Promise<MaintenanceStatus> {
    return request("GET", "/api/settings/maintenance");
  },

  saveMaintenance(status: MaintenanceStatus): Promise<MaintenanceStatus> {
    return request("PUT", "/api/settings/maintenance", status);
  },

  getBackupStatus(): Promise<BackupStatus> {
    return request("GET", "/api/settings/backup-status");
  },

  listBackups(): Promise<{ backups: BackupObject[] }> {
    return request("GET", "/api/settings/backups");
  },

  deleteBackup(key: string): Promise<void> {
    return request("DELETE", `/api/settings/backups?key=${encodeURIComponent(key)}`);
  },

  updateBuild(id: number, input: CreateBuildInput): Promise<void> {
    return request("PATCH", `/api/builds/${id}`, input);
  },

  syncToPanel(
    buildId: number,
    confirmation?: SftpHostKeyConfirmation,
  ): Promise<{ uploaded: number; skipped: number; deleted: number; inProgress?: boolean }> {
    return request("POST", `/api/builds/${buildId}/sync-to-panel`, confirmation);
  },

  syncToPanelStatus(buildId: number): Promise<SyncStatus> {
    return request("GET", `/api/builds/${buildId}/sync-to-panel/status`);
  },

  saveSettings(patch: {
    telegramToken?: string;
    sftpHost?: string;
    sftpUsername?: string;
    sftpPassword?: string;
    sftpStatsPath?: string;
    backupEndpoint?: string;
    backupBucket?: string;
    backupRegion?: string;
    backupPrefix?: string;
    backupAccessKey?: string;
    backupSecretKey?: string;
    backupPassword?: string;
    achievementCoinReward?: number;
    githubToken?: string;
    crashAiEnabled?: boolean;
    crashAiEndpoint?: string;
    crashAiModel?: string;
    crashAiApiKey?: string;
    curseforgeApiKey?: string;
  }): Promise<Settings> {
    return request("PUT", "/api/settings", patch);
  },

  /** Пробный запрос к настроенному AI-провайдеру (проверка endpoint/ключа). */
  testCrashAi(): Promise<{ ok: boolean; model: string }> {
    return request("POST", "/api/settings/crash-ai/test");
  },

  runBackup(): Promise<void> {
    return request("POST", "/api/settings/backup");
  },

  syncStats(confirmation?: SftpHostKeyConfirmation): Promise<{ updated: number }> {
    return request("POST", "/api/settings/sync-stats", confirmation);
  },

  /** Сбрасывает пиннинг SSH-ключа SFTP-хоста для обоих мест (auth-server и
   *  admin-server). Нужен, когда Minecraft-сервер пересобрали и его SSH-ключ
   *  сменился легитимно при том же адресе: после сброса следующее подключение
   *  примет новый ключ (trust-on-first-use). */
  resetSftpFingerprint(): Promise<{ ok: boolean }> {
    return request("DELETE", "/api/settings/sftp-fingerprint");
  },

  buildCheck(buildId?: number): Promise<BuildCheckResult> {
    const qs = buildId != null ? `?build_id=${buildId}` : "";
    return request("GET", `/api/build-check${qs}`);
  },

  depsCheck(buildId?: number): Promise<DepsCheckResult> {
    const qs = buildId != null ? `?build_id=${buildId}` : "";
    return request("GET", `/api/deps-check${qs}`);
  },

  getUsernameHistory(uuid: string, before?: number): Promise<UsernameHistoryPage> {
    const query = before == null ? "" : `?before=${before}`;
    return request("GET", `/api/accounts/${encodeURIComponent(uuid)}/username-history${query}`);
  },

  /** Клиентская телеметрия игрока: отчёты запусков, свежие сверху. */
  getAccountClientTelemetry(uuid: string): Promise<ClientTelemetryEntry[]> {
    return request("GET", `/api/accounts/${encodeURIComponent(uuid)}/client-telemetry`);
  },

  getAccountStats(uuid: string): Promise<PlayerStats> {
    return request("GET", `/api/accounts/${uuid}/stats`);
  },

  updatePlaytime(
    uuid: string,
    seconds: number | null,
  ): Promise<void> {
    // Для очистки отправляем null → PATCH-тело без поля playtimeSeconds
    const body = seconds != null ? { playtimeSeconds: seconds } : {};
    return request("PATCH", `/api/accounts/${uuid}`, body);
  },

  // PNG запрашивается только из карточки игрока. Object URL кэшируется, чтобы
  // голова в заголовке и 3D-превью не скачивали один и тот же скин дважды.
  async getAccountSkin(uuid: string): Promise<AccountSkin | null> {
    const cached = accountSkinCache.get(uuid);
    if (cached !== undefined) return cached;

    const pending = (async () => {
    const headers: Record<string, string> = {};
    const token = getToken();
    if (token) headers["Authorization"] = `Bearer ${token}`;
    const resp = await fetch(`/api/accounts/${uuid}/skin`, { headers });
    if (resp.status === 404) return null;
    if (resp.status === 401 && token) onAuthRejected();
    if (!resp.ok) throw new ApiError(resp.status, `Ошибка ${resp.status}`);
    const blob = await resp.blob();
      const model = resp.headers.get("X-Skin-Model") === "slim" ? "slim" : "classic";
      return { url: URL.createObjectURL(blob), model } satisfies AccountSkin;
    })();
    accountSkinCache.set(uuid, pending);
    try {
      const skin = await pending;
      accountSkinCache.delete(uuid);
      accountSkinCache.set(uuid, skin);
      evictSkinCache();
      return skin;
    } catch (error) {
      accountSkinCache.delete(uuid);
      throw error;
    }
  },

  async getAccountSkinUrl(uuid: string): Promise<string | null> {
    return (await this.getAccountSkin(uuid))?.url ?? null;
  },

  async downloadAccountSkin(uuid: string, filename: string): Promise<boolean> {
    const skin = await this.getAccountSkin(uuid);
    if (!skin) return false;
    const anchor = document.createElement("a");
    anchor.href = skin.url;
    anchor.download = filename;
    anchor.click();
    return true;
  },

  invalidateAccountSkin(uuid: string): void {
    const cached = accountSkinCache.get(uuid);
    if (cached && !(cached instanceof Promise)) URL.revokeObjectURL(cached.url);
    accountSkinCache.delete(uuid);
  },

  async setAccountSkin(uuid: string, file: File, model: SkinModel): Promise<Account> {
    const pngBase64 = await fileToBase64(file);
    const account = await request<Account>("PUT", `/api/accounts/${uuid}/skin`, {
      pngBase64,
      model,
    });
    this.invalidateAccountSkin(uuid);
    return account;
  },

  // ───── Кастомизация ника ─────

  listBadges(): Promise<Badge[]> {
    return request("GET", "/api/badges");
  },

  createBadge(emoji: string, label: string, description: string, color: string, bold?: boolean): Promise<Badge> {
    return request("POST", "/api/badges", { emoji, label, description, color, bold });
  },

  updateBadge(id: number, emoji: string, label: string, description: string, color: string, bold?: boolean): Promise<void> {
    return request("PATCH", `/api/badges/${id}`, { emoji, label, description, color, bold });
  },

  deleteBadge(id: number): Promise<void> {
    return request("DELETE", `/api/badges/${id}`);
  },

  listGradients(): Promise<Gradient[]> {
    return request("GET", "/api/gradients");
  },

  createGradient(label: string, description: string, colorStart: string, colorEnd: string, bold?: boolean): Promise<Gradient> {
    return request("POST", "/api/gradients", { label, description, colorStart, colorEnd, bold });
  },

  updateGradient(id: number, label: string, description: string, colorStart: string, colorEnd: string, bold?: boolean): Promise<void> {
    return request("PATCH", `/api/gradients/${id}`, { label, description, colorStart, colorEnd, bold });
  },

  deleteGradient(id: number): Promise<void> {
    return request("DELETE", `/api/gradients/${id}`);
  },

  getAccountCustomization(uuid: string): Promise<PlayerCustomization> {
    return request("GET", `/api/accounts/${uuid}/customization`);
  },

  setAccountBadges(uuid: string, ids: number[]): Promise<void> {
    return request("PUT", `/api/accounts/${uuid}/badges`, { ids });
  },

  setAccountGradients(uuid: string, ids: number[]): Promise<void> {
    return request("PUT", `/api/accounts/${uuid}/gradients`, { ids });
  },

  setAccountActive(uuid: string, badgeId: number | null, gradientId: number | null): Promise<void> {
    return request("PUT", `/api/accounts/${uuid}/active`, { badgeId, gradientId });
  },

  setAccountSiteShowcase(uuid: string, enabled: boolean): Promise<Account> {
    return request("POST", `/api/accounts/${uuid}/site-showcase`, { enabled });
  },

  // ───── Деплой мода ─────

  deployMod(): Promise<{ inProgress: boolean }> {
    return request("POST", "/api/deploy-mod");
  },

  getDeployModStatus(): Promise<{
    state: string;
    phase: string;
    version: string | null;
    error: string | null;
    startedAt: string | null;
    finishedAt: string | null;
  }> {
    return request("GET", "/api/deploy-mod/status");
  },

  // ───── Сезоны ─────

  getSeasons(): Promise<Season[]> {
    return request("GET", "/api/seasons");
  },

  // Завершает активный сезон: снимок статистики всех игроков, сброс
  // счётчиков и открытие следующего сезона. Фоновая задача (202).
  archiveSeason(): Promise<{ inProgress: boolean }> {
    return request("POST", "/api/seasons/archive");
  },

  getSeasonArchiveStatus(): Promise<SeasonArchiveStatus> {
    return request("GET", "/api/seasons/archive-status");
  },

  // ───── Релизы лаунчера ─────

  getReleases(): Promise<LauncherRelease[]> {
    return request("GET", "/api/releases");
  },

  // Состояние каналов апдейтера: какой тег раздаёт beta/stable.
  getLauncherChannels(): Promise<LauncherChannel[]> {
    return request("GET", "/api/launcher/channels");
  },

  // Прогоны сборки релизов в GitHub Actions — теги, ещё не ставшие
  // релизами (progress matrix-leg'ов windows/linux/macos).
  getBuildRuns(): Promise<BuildRun[]> {
    return request("GET", "/api/releases/build-runs");
  },

  // Переводит pre-release в полноценный релиз и обновляет latest.json
  // канала launcher-stable. Фоновая задача (202).
  promoteRelease(tag: string): Promise<{ inProgress: boolean }> {
    return request("POST", `/api/releases/${encodeURIComponent(tag)}/promote`);
  },

  // Меняет только GitHub Latest, не latest.json каналов апдейтера.
  setGithubLatest(tag: string): Promise<void> {
    return request("POST", `/api/releases/${encodeURIComponent(tag)}/github-latest`);
  },

  getPromoteStatus(): Promise<PromoteStatus> {
    return request("GET", "/api/releases/promote-status");
  },

  // Направляет канал апдейтера (beta/stable) на релиз с этим тегом:
  // latest.json релиза копируется в алиас канала. Фоновая задача (202).
  setLatest(tag: string, channel: string): Promise<{ inProgress: boolean }> {
    return request("POST", `/api/releases/${encodeURIComponent(tag)}/set-latest`, {
      channel,
    });
  },

  getSetLatestStatus(): Promise<SetLatestStatus> {
    return request("GET", "/api/releases/set-latest-status");
  },
};

/// Сообщение об ошибке из тела ответа (как в request(), но для fetch,
/// где тело читается вручную).
async function errorMessage(resp: Response): Promise<string> {
  const text = await resp.text().catch(() => "");
  const data = text ? safeJson(text) : undefined;
  if (data && typeof data === "object" && "error" in data) {
    const message = String((data as { error: unknown }).error);
    if (message) return message;
  }
  return `Ошибка ${resp.status}`;
}

/// Имя файла из Content-Disposition: сначала RFC 5987 filename*
/// (UTF-8), затем обычный filename. null, если заголовка нет.
function filenameFromDisposition(header: string | null): string | null {
  if (!header) return null;
  const star = /filename\*=(?:UTF-8|utf-8)''([^;]+)/.exec(header);
  if (star) {
    try {
      return decodeURIComponent(star[1]);
    } catch {
      // падение decode — используем обычный filename ниже
    }
  }
  const plain = /filename="([^"]*)"/.exec(header);
  return plain ? plain[1] : null;
}

function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const value = typeof reader.result === "string" ? reader.result : "";
      const comma = value.indexOf(",");
      if (comma < 0) {
        reject(new Error("Не удалось прочитать PNG"));
        return;
      }
      resolve(value.slice(comma + 1));
    };
    reader.onerror = () => reject(new Error("Не удалось прочитать PNG"));
    reader.readAsDataURL(file);
  });
}
