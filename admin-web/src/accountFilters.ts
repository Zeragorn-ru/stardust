// Фильтры, сортировка и пагинация экрана аккаунтов: чистые функции для
// URL и localStorage, вынесенные из AccountsView, чтобы их можно было
// покрыть тестами без DOM.

export type RoleFilter = "all" | "admin" | "user";
export type StatusFilter = "all" | "active" | "banned";
export type TelegramFilter = "all" | "linked" | "unlinked";
export type ActivityFilter = "all" | "joined" | "never";
export type AccountSort = "username" | "role" | "playtime" | "lastJoined";
export type SortDirection = "asc" | "desc";

export const ACCOUNTS_PAGE_SIZE = 50;
export const ACCOUNT_FILTERS_STORAGE_KEY = "stardust.admin.accounts.filters";

/// Query-параметры адреса, которые принадлежат экрану аккаунтов. Остальные
/// (например, `tab` мобильного шелла) при синхронизации не трогаем.
export const ACCOUNT_FILTER_URL_KEYS = [
  "q",
  "role",
  "status",
  "telegram",
  "activity",
  "sort",
  "dir",
  "page",
] as const;

export type AccountFilters = {
  query: string;
  roleFilter: RoleFilter;
  statusFilter: StatusFilter;
  telegramFilter: TelegramFilter;
  activityFilter: ActivityFilter;
  sortBy: AccountSort;
  sortDir: SortDirection;
  page: number;
};

export type AccountFilterPreferences = Omit<AccountFilters, "page">;

export function defaultSortDirection(sortBy: AccountSort): SortDirection {
  return sortBy === "username" ? "asc" : "desc";
}

export function isRoleFilter(value: unknown): value is RoleFilter {
  return value === "all" || value === "admin" || value === "user";
}

export function isStatusFilter(value: unknown): value is StatusFilter {
  return value === "all" || value === "active" || value === "banned";
}

export function isTelegramFilter(value: unknown): value is TelegramFilter {
  return value === "all" || value === "linked" || value === "unlinked";
}

export function isActivityFilter(value: unknown): value is ActivityFilter {
  return value === "all" || value === "joined" || value === "never";
}

export function isAccountSort(value: unknown): value is AccountSort {
  return (
    value === "username" ||
    value === "role" ||
    value === "playtime" ||
    value === "lastJoined"
  );
}

export function isSortDirection(value: unknown): value is SortDirection {
  return value === "asc" || value === "desc";
}

export const DEFAULT_ACCOUNT_FILTERS: AccountFilters = {
  query: "",
  roleFilter: "all",
  statusFilter: "all",
  telegramFilter: "all",
  activityFilter: "all",
  sortBy: "username",
  sortDir: defaultSortDirection("username"),
  page: 1,
};

/// Разбирает query-параметры адреса. `null` означает, что ни одного
/// параметра экрана аккаунтов в адресе нет — тогда работает fallback на
/// localStorage.
export function parseAccountFiltersFromParams(params: URLSearchParams): AccountFilters | null {
  if (!ACCOUNT_FILTER_URL_KEYS.some((key) => params.has(key))) return null;

  const rawRole = params.get("role");
  const rawStatus = params.get("status");
  const rawTelegram = params.get("telegram");
  const rawActivity = params.get("activity");
  const rawSort = params.get("sort");
  const rawDir = params.get("dir");
  const rawPage = params.get("page");

  const sortBy: AccountSort = isAccountSort(rawSort) ? rawSort : "username";
  const sortDir: SortDirection = isSortDirection(rawDir)
    ? rawDir
    : defaultSortDirection(sortBy);
  const pageNumber = rawPage !== null && /^\d+$/.test(rawPage) ? Number(rawPage) : 1;

  return {
    query: params.get("q")?.trim() ?? "",
    roleFilter: isRoleFilter(rawRole) ? rawRole : "all",
    statusFilter: isStatusFilter(rawStatus) ? rawStatus : "all",
    telegramFilter: isTelegramFilter(rawTelegram) ? rawTelegram : "all",
    activityFilter: isActivityFilter(rawActivity) ? rawActivity : "all",
    sortBy,
    sortDir,
    page: Number.isSafeInteger(pageNumber) && pageNumber >= 1 ? pageNumber : 1,
  };
}

/// Каноническая запись фильтров в URL: значения по умолчанию опускаем,
/// чтобы ссылка оставалась короткой и стабильной.
export function serializeAccountFilters(filters: AccountFilters): URLSearchParams {
  const out = new URLSearchParams();
  const query = filters.query.trim();
  if (query) out.set("q", query);
  if (filters.roleFilter !== "all") out.set("role", filters.roleFilter);
  if (filters.statusFilter !== "all") out.set("status", filters.statusFilter);
  if (filters.telegramFilter !== "all") out.set("telegram", filters.telegramFilter);
  if (filters.activityFilter !== "all") out.set("activity", filters.activityFilter);
  if (filters.sortBy !== "username") out.set("sort", filters.sortBy);
  if (filters.sortDir !== defaultSortDirection(filters.sortBy)) out.set("dir", filters.sortDir);
  if (filters.page > 1) out.set("page", String(filters.page));
  return out;
}

export function accountFiltersKey(filters: AccountFilters): string {
  return serializeAccountFilters(filters).toString();
}

/// Валидирует сохранённые в localStorage настройки; мусор игнорируется
/// по полям, остальное сохраняется.
export function parseStoredAccountFilters(raw: string | null): Partial<AccountFilterPreferences> {
  if (!raw) return {};
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object") return {};
    return {
      query: typeof parsed.query === "string" ? parsed.query : undefined,
      roleFilter: isRoleFilter(parsed.roleFilter) ? parsed.roleFilter : undefined,
      statusFilter: isStatusFilter(parsed.statusFilter) ? parsed.statusFilter : undefined,
      telegramFilter: isTelegramFilter(parsed.telegramFilter) ? parsed.telegramFilter : undefined,
      activityFilter: isActivityFilter(parsed.activityFilter) ? parsed.activityFilter : undefined,
      sortBy: isAccountSort(parsed.sortBy) ? parsed.sortBy : undefined,
      sortDir: isSortDirection(parsed.sortDir) ? parsed.sortDir : undefined,
    };
  } catch {
    return {};
  }
}

/// Начальное состояние экрана: URL важнее localStorage, иначе — сохранённые
/// настройки, иначе — значения по умолчанию. Страница из localStorage не
/// восстанавливается: после перезахода открываем начало списка.
export function initialAccountFilters(
  search: string,
  stored: Partial<AccountFilterPreferences>,
): AccountFilters {
  const fromUrl = parseAccountFiltersFromParams(new URLSearchParams(search));
  if (fromUrl) return fromUrl;
  const sortBy = stored.sortBy ?? DEFAULT_ACCOUNT_FILTERS.sortBy;
  return {
    query: stored.query?.trim() ?? "",
    roleFilter: stored.roleFilter ?? "all",
    statusFilter: stored.statusFilter ?? "all",
    telegramFilter: stored.telegramFilter ?? "all",
    activityFilter: stored.activityFilter ?? "all",
    sortBy,
    sortDir: stored.sortDir ?? defaultSortDirection(sortBy),
    page: 1,
  };
}

/// Заменяет query-параметры экрана аккаунтов в переданной строке, сохраняя
/// чужие параметры (мобильный шелл: `tab`, `build`).
export function applyAccountFiltersToSearch(currentSearch: string, filters: AccountFilters): string {
  const params = new URLSearchParams(currentSearch);
  for (const key of ACCOUNT_FILTER_URL_KEYS) params.delete(key);
  serializeAccountFilters(filters).forEach((value, key) => params.set(key, value));
  return params.toString();
}
