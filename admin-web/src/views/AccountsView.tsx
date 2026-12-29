import { useSftpHostKey } from "../ui/sftpHostKey";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { api, ApiError } from "../api";
import type { Account, PlayerStats } from "../types";
import { useToast } from "../ui/feedback";
import { IconCopy, IconFilter, IconSearch, IconSync } from "../ui/icons";
import { PlayerCardModal } from "../ui/PlayerCardModal";
import { McText } from "../ui/McText";
import { EmptyPanel, ErrorPanel, StaleBanner } from "../ui/EmptyState";
import { formatDateTime, formatPlaytime, formatRelativeTime } from "../format";
import { Badge, Button, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "../ui/shadcn";
import { Select } from "../ui/kit";
import {
  ACCOUNT_FILTERS_STORAGE_KEY,
  ACCOUNTS_PAGE_SIZE,
  accountFiltersKey,
  applyAccountFiltersToSearch,
  defaultSortDirection,
  initialAccountFilters,
  parseAccountFiltersFromParams,
  parseStoredAccountFilters,
  type AccountFilterPreferences,
  type AccountFilters,
  type AccountSort,
  type ActivityFilter,
  type RoleFilter,
  type SortDirection,
  type StatusFilter,
  type TelegramFilter,
} from "../accountFilters";
import { highlightParts, highlightUuidParts } from "../textHighlight";

function normalizeUuid(uuid: string): string {
  return uuid.replace(/-/g, "").toLowerCase();
}

async function copyText(value: string) {
  await navigator.clipboard.writeText(value);
}

const ROLE_LABELS: Record<RoleFilter, string> = {
  all: "Все",
  admin: "Админы",
  user: "Игроки",
};

const STATUS_LABELS: Record<StatusFilter, string> = {
  all: "Все",
  active: "Активные",
  banned: "В бане",
};

const TELEGRAM_LABELS: Record<TelegramFilter, string> = {
  all: "Все",
  linked: "Привязан",
  unlinked: "Не привязан",
};

const ACTIVITY_LABELS: Record<ActivityFilter, string> = {
  all: "Все",
  joined: "Заходили",
  never: "Без входов",
};

const SORT_LABELS: Record<AccountSort, string> = {
  username: "По имени",
  role: "По роли",
  playtime: "По наигранному времени",
  lastJoined: "По последнему входу",
};

function readStoredAccountFilters(): Partial<AccountFilterPreferences> {
  try {
    return parseStoredAccountFilters(localStorage.getItem(ACCOUNT_FILTERS_STORAGE_KEY));
  } catch {
    return {};
  }
}

/// Фокус потерян (элемент размонтирован) — только в этом случае эффекты
/// восстановления фокуса имеют право его вернуть.
function focusLostToBody(): boolean {
  const active = document.activeElement;
  return active === null || active === document.body;
}

// Авторетрай статистики: первая попытка + два повтора с backoff.
const STATS_AUTO_RETRIES = 2;
const STATS_RETRY_DELAYS = [1000, 2500];
const SKELETON_ROWS = 8;

type SortableHeaderField = "username" | "playtime" | "lastJoined";
type StatsStatus = "loading" | "ready" | "error";

function formatFullDateTime(iso: string): string {
  return formatDateTime(iso, { day: "2-digit", month: "2-digit", year: "numeric" });
}

function formatFullDateTimeFromMs(ms: number): string {
  return formatFullDateTime(new Date(ms).toISOString());
}

function HighlightedUsername({ username, query }: { username: string; query: string }) {
  const parts = highlightParts(username, query);
  if (!parts.some((part) => part.hit)) return <McText text={username} />;
  return (
    <>
      {parts.map((part, index) =>
        part.hit ? (
          <mark key={index} className="search-hit">
            <McText text={part.text} />
          </mark>
        ) : (
          <McText key={index} text={part.text} />
        ),
      )}
    </>
  );
}

function HighlightedUuid({ uuid, query }: { uuid: string; query: string }) {
  const parts = highlightUuidParts(uuid, query);
  if (!parts.some((part) => part.hit)) return <>{uuid}</>;
  return (
    <>
      {parts.map((part, index) =>
        part.hit ? (
          <mark key={index} className="search-hit">
            {part.text}
          </mark>
        ) : (
          <span key={index}>{part.text}</span>
        ),
      )}
    </>
  );
}

function SortableHead({
  label,
  field,
  sortBy,
  sortDir,
  onSort,
}: {
  label: string;
  field: SortableHeaderField;
  sortBy: AccountSort;
  sortDir: SortDirection;
  onSort: (field: SortableHeaderField) => void;
}) {
  const active = sortBy === field;
  return (
    <TableHead
      scope="col"
      aria-sort={active ? (sortDir === "asc" ? "ascending" : "descending") : undefined}
    >
      <button
        type="button"
        className={`account-sort-btn${active ? " is-active" : ""}`}
        data-focus-key={`sort:${field}`}
        title={`Сортировать: ${label}`}
        onClick={() => onSort(field)}
      >
        {label}
        <span className="account-sort-mark" aria-hidden="true">
          {active ? (sortDir === "asc" ? "↑" : "↓") : "↕"}
        </span>
      </button>
    </TableHead>
  );
}

function AccountsTableSkeleton() {
  return (
    <>
      <div role="status" className="sr-only">
        Загрузка аккаунтов…
      </div>
      <Table aria-label="Аккаунты" aria-busy="true">
        <TableHeader>
          <TableRow>
            <TableHead scope="col">Игрок</TableHead>
            <TableHead scope="col">UUID</TableHead>
            <TableHead scope="col">Наиграно</TableHead>
            <TableHead scope="col">Последний вход</TableHead>
            <TableHead scope="col">
              <span className="sr-only">Открыть</span>
            </TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {Array.from({ length: SKELETON_ROWS }, (_, index) => (
            <TableRow key={index} className="account-row account-skeleton-row" aria-hidden="true">
              <TableCell>
                <div className="cell-main">
                  <span className="account-initial skeleton-avatar" />
                  <span className="skeleton-bar skeleton-bar--name" />
                </div>
              </TableCell>
              <TableCell className="account-uuid-cell" data-label="UUID">
                <span className="skeleton-bar skeleton-bar--uuid" />
              </TableCell>
              <TableCell data-label="Наиграно">
                <span className="skeleton-bar skeleton-bar--short" />
              </TableCell>
              <TableCell data-label="Последний вход">
                <span className="skeleton-bar skeleton-bar--medium" />
              </TableCell>
              <TableCell className="account-arrow-cell" />
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </>
  );
}

function AccountsPager({
  page,
  totalPages,
  total,
  rangeFrom,
  rangeTo,
  busy,
  onPage,
}: {
  page: number;
  totalPages: number;
  total: number;
  rangeFrom: number;
  rangeTo: number;
  busy: boolean;
  onPage: (page: number) => void;
}) {
  return (
    <nav className="accounts-pager" aria-label="Страницы аккаунтов">
      <Button
        variant="secondary"
        type="button"
        data-focus-key="pager:prev"
        onClick={() => onPage(page - 1)}
        disabled={busy || page <= 1}
      >
        ← Назад
      </Button>
      <span className="accounts-pager-status">
        Страница {page} из {totalPages} · {rangeFrom}–{rangeTo} из {total}
      </span>
      <Button
        variant="secondary"
        type="button"
        data-focus-key="pager:next"
        onClick={() => onPage(page + 1)}
        disabled={busy || page >= totalPages}
      >
        Вперёд →
      </Button>
    </nav>
  );
}

export function AccountsView({ mobile = false }: { mobile?: boolean }) {
  const toast = useToast();
  const { syncStats: syncStatsWithConfirmation } = useSftpHostKey();
  const [searchParams, setSearchParams] = useSearchParams();

  // Начальное состояние: URL важнее localStorage (ссылка из другого браузера
  // должна открывать то же состояние), иначе — сохранённые настройки.
  const initialFilters = useMemo(
    () => initialAccountFilters(window.location.search, readStoredAccountFilters()),
    [],
  );
  const initialUrlHadFilters = useMemo(
    () => parseAccountFiltersFromParams(new URLSearchParams(window.location.search)) !== null,
    [],
  );
  const lastSyncedKeyRef = useRef<string>(
    initialUrlHadFilters ? accountFiltersKey(initialFilters) : "",
  );

  const [accounts, setAccounts] = useState<Account[]>([]);
  const [total, setTotal] = useState(0);
  const [totalAccounts, setTotalAccounts] = useState(0);
  const [adminCount, setAdminCount] = useState(0);
  const [telegramCount, setTelegramCount] = useState(0);
  const [bannedCount, setBannedCount] = useState(0);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [listError, setListError] = useState<string | null>(null);
  const [loadedFiltersKey, setLoadedFiltersKey] = useState<string | null>(null);

  const [queryInput, setQueryInput] = useState(initialFilters.query);
  const [query, setQuery] = useState(initialFilters.query);
  const [roleFilter, setRoleFilter] = useState<RoleFilter>(initialFilters.roleFilter);
  const [statusFilter, setStatusFilter] = useState<StatusFilter>(initialFilters.statusFilter);
  const [telegramFilter, setTelegramFilter] = useState<TelegramFilter>(initialFilters.telegramFilter);
  const [activityFilter, setActivityFilter] = useState<ActivityFilter>(initialFilters.activityFilter);
  const [sortBy, setSortBy] = useState<AccountSort>(initialFilters.sortBy);
  const [sortDir, setSortDir] = useState<SortDirection>(initialFilters.sortDir);
  const [page, setPage] = useState(initialFilters.page);
  const [filtersOpen, setFiltersOpen] = useState(false);

  const [selfUuid, setSelfUuid] = useState<string | null>(null);
  const [selfLookupFailed, setSelfLookupFailed] = useState(false);
  const [selectedAccount, setSelectedAccount] = useState<Account | null>(null);
  const [syncing, setSyncing] = useState(false);

  const [statsByUuid, setStatsByUuid] = useState<Record<string, PlayerStats>>({});
  const [statsStatus, setStatsStatus] = useState<StatsStatus>("loading");
  const [statsRetrying, setStatsRetrying] = useState(false);
  const [statsAutoAttempt, setStatsAutoAttempt] = useState<number | null>(null);
  const [statsUpdatedAt, setStatsUpdatedAt] = useState<number | null>(null);
  const [nowTick, setNowTick] = useState(() => Date.now());
  const [mobileSearch, setMobileSearch] = useState(() => window.location.search);

  const tablePanelRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const pendingDeleteFocusRef = useRef<number | null>(null);
  const pendingActionFocusRef = useRef<string | null>(null);
  const [deleteFocusTick, setDeleteFocusTick] = useState(0);
  const loadedFiltersKeyRef = useRef<string | null>(null);
  const loadSeq = useRef(0);
  const statsSeq = useRef(0);
  const setSearchParamsRef = useRef(setSearchParams);
  setSearchParamsRef.current = setSearchParams;
  // Ключ внешнего URL, уже принятого эффектом URL→state: пока состояние
  // не догнало его, обратный эффект не должен возвращать старые фильтры.
  const pendingStateKeyRef = useRef<string | null>(null);

  const currentFilters = useMemo<AccountFilters>(
    () => ({
      query,
      roleFilter,
      statusFilter,
      telegramFilter,
      activityFilter,
      sortBy,
      sortDir,
      page,
    }),
    [activityFilter, page, query, roleFilter, sortBy, sortDir, statusFilter, telegramFilter],
  );
  const filtersKey = useMemo(() => accountFiltersKey(currentFilters), [currentFilters]);
  // Актуальные фильтры и строки для асинхронных колбэков: пока запрос летит
  // или открыта карточка, пользователь мог уже сменить фильтр/страницу.
  const currentFiltersRef = useRef(currentFilters);
  currentFiltersRef.current = currentFilters;
  const accountsRef = useRef(accounts);
  accountsRef.current = accounts;

  const writeFiltersToUrl = useCallback(
    (filters: AccountFilters) => {
      if (mobile) {
        const nextSearch = applyAccountFiltersToSearch(window.location.search, filters);
        const nextUrl = `${window.location.pathname}${nextSearch ? `?${nextSearch}` : ""}${window.location.hash}`;
        window.history.replaceState(window.history.state, "", nextUrl);
        setMobileSearch(window.location.search);
      } else {
        // setSearchParams react-router меняет идентичность при каждой
        // навигации; через ref колбэк остаётся стабильным и не дёргает
        // эффект state→URL на чужих переходах по истории.
        setSearchParamsRef.current(
          (prev) =>
            new URLSearchParams(applyAccountFiltersToSearch(prev.toString(), filters)),
          { replace: true },
        );
      }
    },
    [mobile],
  );

  // Относительное время («5 минут назад») не должно застывать на экране.
  useEffect(() => {
    const timer = window.setInterval(() => setNowTick(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(
    () => () => {
      loadSeq.current += 1;
      statsSeq.current += 1;
    },
    [],
  );

  // Поиск с дебаунсом: ввод не должен дёргать сервер на каждую букву.
  useEffect(() => {
    const trimmed = queryInput.trim();
    if (trimmed === query) return;
    const timer = window.setTimeout(() => {
      setQuery(trimmed);
      setPage(1);
    }, 250);
    return () => window.clearTimeout(timer);
  }, [query, queryInput]);

  // Мобильный шелл живёт на query-параметрах адреса; popstate сообщает
  // о переходах назад/вперёд, когда AccountsView остаётся смонтированным.
  useEffect(() => {
    if (!mobile) return;
    const onPopState = () => setMobileSearch(window.location.search);
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, [mobile]);

  const urlSearch = mobile ? mobileSearch : searchParams.toString();

  // Внешнее изменение адреса (ссылка, назад/вперёд, правка URL) применяем
  // к состоянию, если его ещё не синхронизировали мы сами. Адрес без
  // параметров экрана — это fallback на localStorage (как при первом
  // открытии) с канонизацией адреса под восстановленные фильтры.
  useEffect(() => {
    const parsed = parseAccountFiltersFromParams(new URLSearchParams(urlSearch));
    if (parsed === null) {
      const fallback = initialAccountFilters("", readStoredAccountFilters());
      const key = accountFiltersKey(fallback);
      if (key !== lastSyncedKeyRef.current) {
        lastSyncedKeyRef.current = key;
        pendingStateKeyRef.current =
          key === accountFiltersKey(currentFiltersRef.current) ? null : key;
        setQueryInput(fallback.query);
        setQuery(fallback.query);
        setRoleFilter(fallback.roleFilter);
        setStatusFilter(fallback.statusFilter);
        setTelegramFilter(fallback.telegramFilter);
        setActivityFilter(fallback.activityFilter);
        setSortBy(fallback.sortBy);
        setSortDir(fallback.sortDir);
        setPage(1);
      }
      if (key !== "") writeFiltersToUrl(fallback);
      return;
    }
    const key = accountFiltersKey(parsed);
    if (key === lastSyncedKeyRef.current) return;
    lastSyncedKeyRef.current = key;
    pendingStateKeyRef.current =
      key === accountFiltersKey(currentFiltersRef.current) ? null : key;
    setQueryInput(parsed.query);
    setQuery(parsed.query);
    setRoleFilter(parsed.roleFilter);
    setStatusFilter(parsed.statusFilter);
    setTelegramFilter(parsed.telegramFilter);
    setActivityFilter(parsed.activityFilter);
    setSortBy(parsed.sortBy);
    setSortDir(parsed.sortDir);
    setPage(parsed.page);
  }, [urlSearch, writeFiltersToUrl]);

  // Обратная синхронизация: состояние → адрес. Чужие параметры (tab, build
  // мобильного шелла) сохраняем. replace вместо push — фильтры не должны
  // засорять историю браузера.
  useEffect(() => {
    if (filtersKey === lastSyncedKeyRef.current) {
      pendingStateKeyRef.current = null;
      return;
    }
    if (pendingStateKeyRef.current !== null) return;
    lastSyncedKeyRef.current = filtersKey;
    writeFiltersToUrl(currentFilters);
  }, [currentFilters, filtersKey, writeFiltersToUrl]);

  // localStorage — fallback, когда в адресе нет параметров экрана.
  useEffect(() => {
    try {
      const preferences: AccountFilterPreferences = {
        query,
        roleFilter,
        statusFilter,
        telegramFilter,
        activityFilter,
        sortBy,
        sortDir,
      };
      localStorage.setItem(ACCOUNT_FILTERS_STORAGE_KEY, JSON.stringify(preferences));
    } catch {
      return;
    }
  }, [activityFilter, query, roleFilter, sortBy, sortDir, statusFilter, telegramFilter]);

  // Свой UUID — чтобы не предлагать снять с себя права/забанить себя.
  // Ошибка не глохнет: без selfUuid бейдж «вы» и isSelf-защита отключены,
  // поэтому показываем постоянное предупреждение с повтором.
  const lookupSelf = useCallback(() => {
    api
      .me()
      .then((me) => {
        setSelfUuid(normalizeUuid(me.uuid));
        setSelfLookupFailed(false);
      })
      .catch(() => setSelfLookupFailed(true));
  }, []);

  useEffect(() => {
    lookupSelf();
  }, [lookupSelf]);

  // Пакетная статистика одним запросом. Авторетрай (2 повтора с backoff)
  // включается только для автоматической загрузки; ручная кнопка «Повторить»
  // делает ровно одну попытку и держит спиннер, пока она идёт.
  const runStatsRequest = useCallback(async (uuids: string[], automatic: boolean) => {
    const seq = ++statsSeq.current;
    if (automatic) {
      setStatsRetrying(false);
      setStatsAutoAttempt(null);
    }
    if (uuids.length === 0) {
      setStatsByUuid({});
      setStatsStatus("ready");
      setStatsAutoAttempt(null);
      setStatsRetrying(false);
      return;
    }
    setStatsStatus("loading");
    const maxRetries = automatic ? STATS_AUTO_RETRIES : 0;
    for (let attempt = 0; attempt <= maxRetries; attempt++) {
      if (attempt > 0) {
        setStatsAutoAttempt(attempt);
        const delay = STATS_RETRY_DELAYS[attempt - 1] ?? 2000;
        await new Promise<void>((resolve) => window.setTimeout(resolve, delay));
        if (seq !== statsSeq.current) return;
      }
      try {
        const result = await api.getAccountsStats(uuids);
        if (seq !== statsSeq.current) return;
        const next: Record<string, PlayerStats> = {};
        for (const uuid of uuids) {
          const stats = result[uuid];
          if (stats) next[uuid] = stats;
        }
        setStatsByUuid(next);
        setStatsStatus("ready");
        setStatsAutoAttempt(null);
        setStatsRetrying(false);
        const now = Date.now();
        setStatsUpdatedAt(now);
        setNowTick(now);
        return;
      } catch {
        if (seq !== statsSeq.current) return;
      }
    }
    if (seq !== statsSeq.current) return;
    setStatsStatus("error");
    setStatsAutoAttempt(null);
    setStatsRetrying(false);
  }, []);

  const load = useCallback(
    async (requestFilters: AccountFilters) => {
      const key = accountFiltersKey(requestFilters);
      // Устаревший вызов (например, syncStats завершился после смены
      // фильтров) не должен ни отменить актуальный запрос, ни перетереть
      // актуальную выдачу: сверяем ключ до занимания очереди loadSeq.
      if (key !== accountFiltersKey(currentFiltersRef.current)) return;
      const seq = ++loadSeq.current;
      const isFilterChange = loadedFiltersKeyRef.current !== key;
      if (isFilterChange) {
        setLoading(true);
        setAccounts([]);
        setListError(null);
        setRefreshing(false);
        statsSeq.current += 1;
        setStatsByUuid({});
        setStatsStatus("loading");
        setStatsAutoAttempt(null);
        setStatsRetrying(false);
        setStatsUpdatedAt(null);
      } else {
        setRefreshing(true);
      }

      try {
        const response = await api.getAccountsPage({
          q: requestFilters.query,
          role: requestFilters.roleFilter,
          status: requestFilters.statusFilter,
          telegram: requestFilters.telegramFilter,
          activity: requestFilters.activityFilter,
          sort: requestFilters.sortBy,
          dir: requestFilters.sortDir,
          limit: ACCOUNTS_PAGE_SIZE,
          offset: (requestFilters.page - 1) * ACCOUNTS_PAGE_SIZE,
        });
        if (seq !== loadSeq.current) return;

        const lastPage = Math.max(1, Math.ceil(response.total / ACCOUNTS_PAGE_SIZE));
        if (requestFilters.page > lastPage) {
          // Ссылка на несуществующую страницу (или данные убавились):
          // прижимаем к последней, эффект перезапустит загрузку.
          setPage(lastPage);
          return;
        }

        loadedFiltersKeyRef.current = key;
        setLoadedFiltersKey(key);
        setAccounts(response.items);
        setTotal(response.total);
        setTotalAccounts(response.totalAccounts);
        setAdminCount(response.adminCount);
        setTelegramCount(response.telegramCount);
        setBannedCount(response.bannedCount);
        setListError(null);
        setLoading(false);
        void runStatsRequest(
          response.items.map((account) => normalizeUuid(account.uuid)),
          true,
        );
      } catch (err) {
        if (seq !== loadSeq.current) return;
        setListError(err instanceof ApiError ? err.message : "Не удалось загрузить аккаунты");
        setLoading(false);
      } finally {
        if (seq === loadSeq.current) setRefreshing(false);
      }
    },
    [runStatsRequest],
  );

  useEffect(() => {
    void load(currentFilters);
  }, [currentFilters, filtersKey, load]);

  const retryFailedStats = useCallback(() => {
    if (accounts.length === 0) return;
    setStatsRetrying(true);
    void runStatsRequest(
      accounts.map((account) => normalizeUuid(account.uuid)),
      false,
    );
  }, [accounts, runStatsRequest]);

  const awaitingFilters = loadedFiltersKey !== filtersKey;
  const showSkeleton =
    !listError &&
    (loading || awaitingFilters || (refreshing && accounts.length === 0));
  const noAccounts = loadedFiltersKey === filtersKey && !listError && totalAccounts === 0;
  const hasSummary = loadedFiltersKey === filtersKey && totalAccounts > 0;
  const totalPages = Math.max(1, Math.ceil(total / ACCOUNTS_PAGE_SIZE));
  const rangeFrom = total === 0 || accounts.length === 0 ? 0 : (page - 1) * ACCOUNTS_PAGE_SIZE + 1;
  const rangeTo =
    rangeFrom === 0 ? 0 : Math.min(total, rangeFrom + accounts.length - 1);

  const filtersActive =
    Boolean(query.trim()) ||
    roleFilter !== "all" ||
    statusFilter !== "all" ||
    telegramFilter !== "all" ||
    activityFilter !== "all" ||
    sortBy !== "username" ||
    sortDir !== defaultSortDirection(sortBy);
  const activeFilterCount = [
    roleFilter !== "all",
    statusFilter !== "all",
    telegramFilter !== "all",
    activityFilter !== "all",
  ].filter(Boolean).length;
  const hasNarrowing =
    Boolean(query.trim()) ||
    roleFilter !== "all" ||
    statusFilter !== "all" ||
    telegramFilter !== "all" ||
    activityFilter !== "all";
  const sortIsDefault = sortBy === "username" && sortDir === defaultSortDirection(sortBy);

  // Фокус после удаления: на следующую строку (или предыдущую, если удалили
  // последнюю), а если строк не осталось — в поиск. Не оставляем фокус в body.
  useEffect(() => {
    if (pendingDeleteFocusRef.current === null) return;
    // Не отбираем фокус, если пользователь уже перешёл в другой контрол,
    // пока летел запрос: восстанавливаем только потерянный (focus → body).
    if (!focusLostToBody()) {
      pendingDeleteFocusRef.current = null;
      return;
    }
    // Ошибка загрузки тоже завершает сценарий удаления: уводим фокус в поиск,
    // иначе после закрытия модалки он останется на body.
    if (listError && accounts.length === 0) {
      pendingDeleteFocusRef.current = null;
      searchInputRef.current?.focus();
      return;
    }
    if (loading || awaitingFilters || showSkeleton) return;
    const index = pendingDeleteFocusRef.current;
    pendingDeleteFocusRef.current = null;
    if (accounts.length === 0 || index === -1) {
      searchInputRef.current?.focus();
      return;
    }
    const targetIndex = Math.min(index, accounts.length - 1);
    const links = tablePanelRef.current?.querySelectorAll<HTMLButtonElement>(
      ".account-row .account-open-link",
    );
    const target = links?.[targetIndex];
    if (target) target.focus();
    else searchInputRef.current?.focus();
  }, [accounts, awaitingFilters, deleteFocusTick, listError, loading, showSkeleton]);

  // Смена страницы или сортировки по заголовку прячет таблицу под скелетон
  // и размонтирует нажатую кнопку. После загрузки возвращаем фокус на неё
  // (если она исчезла/стала disabled — в поиск), чтобы не терять клавиатуру.
  useEffect(() => {
    const focusKey = pendingActionFocusRef.current;
    if (focusKey === null) return;
    if (!focusLostToBody()) {
      pendingActionFocusRef.current = null;
      return;
    }
    if (listError && accounts.length === 0) {
      pendingActionFocusRef.current = null;
      searchInputRef.current?.focus();
      return;
    }
    if (loading || awaitingFilters || showSkeleton) return;
    pendingActionFocusRef.current = null;
    if (focusKey === "search") {
      searchInputRef.current?.focus();
      return;
    }
    const target = tablePanelRef.current?.querySelector<HTMLButtonElement>(
      `[data-focus-key="${focusKey}"]`,
    );
    if (target && !target.disabled) target.focus();
    else searchInputRef.current?.focus();
  }, [accounts, awaitingFilters, listError, loading, showSkeleton]);

  function resetFilters() {
    // Если нажатая кнопка/чип размонтируется вместе с фильтром, эффект
    // восстановления фокуса вернёт его в поиск; если контрол остался на
    // месте (панель фильтров), фокус не трогаем.
    pendingActionFocusRef.current = "search";
    setQueryInput("");
    setQuery("");
    setRoleFilter("all");
    setStatusFilter("all");
    setTelegramFilter("all");
    setActivityFilter("all");
    setSortBy("username");
    setSortDir(defaultSortDirection("username"));
    setPage(1);
  }

  function resetQuery() {
    pendingActionFocusRef.current = "search";
    setQueryInput("");
    setQuery("");
    setPage(1);
  }

  function resetRole() {
    pendingActionFocusRef.current = "search";
    setRoleFilter("all");
    setPage(1);
  }

  function resetStatus() {
    pendingActionFocusRef.current = "search";
    setStatusFilter("all");
    setPage(1);
  }

  function resetTelegram() {
    pendingActionFocusRef.current = "search";
    setTelegramFilter("all");
    setPage(1);
  }

  function resetActivity() {
    pendingActionFocusRef.current = "search";
    setActivityFilter("all");
    setPage(1);
  }

  function resetSort() {
    pendingActionFocusRef.current = "search";
    setSortBy("username");
    setSortDir(defaultSortDirection("username"));
    setPage(1);
  }

  function changeSort(next: AccountSort) {
    setSortBy(next);
    setSortDir(defaultSortDirection(next));
    setPage(1);
  }

  function toggleSortDirection() {
    setSortDir((current) => (current === "asc" ? "desc" : "asc"));
    setPage(1);
  }

  function handleHeaderSort(field: SortableHeaderField) {
    pendingActionFocusRef.current = `sort:${field}`;
    if (sortBy === field) {
      setSortDir((current) => (current === "asc" ? "desc" : "asc"));
    } else {
      setSortBy(field);
      setSortDir(defaultSortDirection(field));
    }
    setPage(1);
  }

  function goToPage(next: number) {
    const target = Math.max(1, Math.min(next, totalPages));
    if (target === page) return;
    pendingActionFocusRef.current = target > page ? "pager:next" : "pager:prev";
    setPage(target);
  }

  async function syncStats() {
    setSyncing(true);
    try {
      const res = await syncStatsWithConfirmation();
      if (!res) return;
      toast.success(`Статистика обновлена: ${res.updated} игроков`);
      // Подтягиваем свежие значения, иначе таблица останется устаревшей
      // до перезахода на экран.
      void load(currentFiltersRef.current);
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Ошибка синхронизации");
    } finally {
      setSyncing(false);
    }
  }

  const selectedStats = selectedAccount
    ? statsByUuid[normalizeUuid(selectedAccount.uuid)]
    : undefined;

  return (
    <div className="view accounts-view">
      <header className="accounts-tools">
        <div className="search">
          <IconSearch />
          <input
            ref={searchInputRef}
            type="search"
            aria-label="Поиск по нику или UUID"
            placeholder="Поиск по нику или UUID"
            value={queryInput}
            onChange={(e) => setQueryInput(e.target.value)}
            onKeyDown={(event) => {
              if (event.key !== "Enter") return;
              const trimmed = queryInput.trim();
              if (trimmed !== query) {
                setQuery(trimmed);
                setPage(1);
              }
            }}
          />
        </div>
        <div className="accounts-tools-actions">
          {!noAccounts && (
            <Button
              variant="secondary"
              className="accounts-filters-toggle"
              aria-expanded={filtersOpen}
              aria-controls="accounts-filter-panel"
              onClick={() => setFiltersOpen((v) => !v)}
            >
              <IconFilter size={14} />
              Фильтры{activeFilterCount > 0 ? ` · ${activeFilterCount}` : ""}
            </Button>
          )}
          <Button
            variant="secondary"
            className="accounts-sync-btn"
            onClick={syncStats}
            disabled={
              syncing || loading || awaitingFilters || refreshing || totalAccounts === 0
            }
          >
            <IconSync size={14} className={syncing ? "spin" : ""} />
            {syncing ? (
              "Синхронизация…"
            ) : (
              <>
                <span className="accounts-sync-label-long">Синхронизировать статистику</span>
                <span className="accounts-sync-label-short">Обновить статистику</span>
              </>
            )}
          </Button>
        </div>
      </header>

      {!noAccounts && (
        <div
          id="accounts-filter-panel"
          role="group"
          aria-label="Фильтры аккаунтов"
          className={`panel panel-flat accounts-filter-panel${filtersOpen ? "" : " accounts-filter-panel--collapsed-mobile"}`}
        >
          <Select
            label="Роль"
            value={roleFilter}
            onChange={(value) => {
              setRoleFilter(value);
              setPage(1);
            }}
            options={[
              { value: "all", label: "Все" },
              { value: "admin", label: "Админы" },
              { value: "user", label: "Игроки" },
            ]}
          />
          <Select
            label="Статус"
            value={statusFilter}
            onChange={(value) => {
              setStatusFilter(value);
              setPage(1);
            }}
            options={[
              { value: "all", label: "Все" },
              { value: "active", label: "Активные" },
              { value: "banned", label: "В бане" },
            ]}
          />
          <Select
            label="Telegram"
            value={telegramFilter}
            onChange={(value) => {
              setTelegramFilter(value);
              setPage(1);
            }}
            options={[
              { value: "all", label: "Все" },
              { value: "linked", label: "Привязан" },
              { value: "unlinked", label: "Не привязан" },
            ]}
          />
          <Select
            label="Активность"
            value={activityFilter}
            onChange={(value) => {
              setActivityFilter(value);
              setPage(1);
            }}
            options={[
              { value: "all", label: "Все" },
              { value: "joined", label: "Заходили" },
              { value: "never", label: "Без входов" },
            ]}
          />
          <div className="accounts-sort-control">
            <Select
              label="Сортировка"
              value={sortBy}
              onChange={changeSort}
              options={[
                { value: "username", label: "По имени" },
                { value: "role", label: "По роли" },
                { value: "playtime", label: "По наигранному времени" },
                { value: "lastJoined", label: "По последнему входу" },
              ]}
            />
            <Button
              variant="secondary"
              type="button"
              className="accounts-sort-dir-btn"
              aria-label={`Направление сортировки: ${sortDir === "asc" ? "по возрастанию" : "по убыванию"}`}
              title={sortDir === "asc" ? "По возрастанию" : "По убыванию"}
              onClick={toggleSortDirection}
            >
              <span aria-hidden="true">{sortDir === "asc" ? "↑" : "↓"}</span>
            </Button>
          </div>
          <Button variant="ghost" onClick={resetFilters} disabled={!filtersActive}>
            Сбросить всё
          </Button>
        </div>
      )}

      {hasSummary && (
        <div className="accounts-summary">
          <span role="status" className="accounts-summary-result">
            {hasNarrowing ? (
              <>
                Найдено <strong>{total}</strong> из <strong>{totalAccounts}</strong>
                {total > 0 && accounts.length > 0 && (
                  <>
                    {" "}
                    · показано <strong>{rangeFrom}–{rangeTo}</strong>
                  </>
                )}
              </>
            ) : (
              <>
                Показано <strong>{rangeFrom}–{rangeTo}</strong> из{" "}
                <strong>{totalAccounts}</strong>
              </>
            )}
          </span>
          <span className="accounts-summary-totals">
            <span className="accounts-summary-total-label">Всего:</span>
            <span>
              админов <strong>{adminCount}</strong>
            </span>
            <span>
              с Telegram <strong>{telegramCount}</strong>
            </span>
            <span>
              в бане <strong>{bannedCount}</strong>
            </span>
          </span>
          {statsStatus === "loading" ? (
            <span className="accounts-summary-updated">Обновляем статистику…</span>
          ) : statsUpdatedAt !== null ? (
            <span
              className="accounts-summary-updated"
              title={formatFullDateTimeFromMs(statsUpdatedAt)}
            >
              Статистика обновлена {formatRelativeTime(statsUpdatedAt, nowTick)}
            </span>
          ) : null}
        </div>
      )}

      {/* Активные фильтры всегда видимы над таблицей: сохранённое в
          localStorage состояние не должно быть спрятано за свёрнутой
          панелью, иначе отфильтрованный список выглядит как «Аккаунтов нет».
          Чипы по образцу .fm-chips из FileManager: «×» снимает один фильтр,
          «Сбросить всё» — весь набор. */}
      {!noAccounts && filtersActive && (
        <div className="fm-chips accounts-chips" role="group" aria-label="Активные фильтры">
          {query.trim() !== "" && (
            <span className="fm-chip">
              Поиск: {query.trim()}
              <button
                type="button"
                className="fm-chip-x"
                aria-label="Убрать фильтр: поиск"
                onClick={resetQuery}
              >
                ×
              </button>
            </span>
          )}
          {roleFilter !== "all" && (
            <span className="fm-chip">
              Роль: {ROLE_LABELS[roleFilter]}
              <button
                type="button"
                className="fm-chip-x"
                aria-label="Убрать фильтр: роль"
                onClick={resetRole}
              >
                ×
              </button>
            </span>
          )}
          {statusFilter !== "all" && (
            <span className="fm-chip">
              Статус: {STATUS_LABELS[statusFilter]}
              <button
                type="button"
                className="fm-chip-x"
                aria-label="Убрать фильтр: статус"
                onClick={resetStatus}
              >
                ×
              </button>
            </span>
          )}
          {telegramFilter !== "all" && (
            <span className="fm-chip">
              Telegram: {TELEGRAM_LABELS[telegramFilter]}
              <button
                type="button"
                className="fm-chip-x"
                aria-label="Убрать фильтр: Telegram"
                onClick={resetTelegram}
              >
                ×
              </button>
            </span>
          )}
          {activityFilter !== "all" && (
            <span className="fm-chip">
              Активность: {ACTIVITY_LABELS[activityFilter]}
              <button
                type="button"
                className="fm-chip-x"
                aria-label="Убрать фильтр: активность"
                onClick={resetActivity}
              >
                ×
              </button>
            </span>
          )}
          {!sortIsDefault && (
            <span className="fm-chip">
              Сортировка: {SORT_LABELS[sortBy]} {sortDir === "asc" ? "↑" : "↓"}
              <button
                type="button"
                className="fm-chip-x"
                aria-label="Сбросить сортировку"
                onClick={resetSort}
              >
                ×
              </button>
            </span>
          )}
          <button
            type="button"
            className="fm-chip fm-chip-reset accounts-chip-reset"
            onClick={resetFilters}
          >
            Сбросить всё
          </button>
        </div>
      )}

      {(statsStatus === "error" || statsAutoAttempt !== null || statsRetrying) && (
        <div className="panel panel-flat account-stats-warning">
          <div>
            <strong>
              {statsAutoAttempt !== null
                ? "Повторяем загрузку статистики"
                : "Часть статистики недоступна"}
            </strong>
            <span>
              {statsAutoAttempt !== null
                ? `Попытка ${statsAutoAttempt} из ${STATS_AUTO_RETRIES}: сервер не ответил, пробуем ещё раз…`
                : "Не удалось загрузить статистику. Время игры и последний вход могут быть неполными."}
            </span>
          </div>
          <Button
            variant="secondary"
            onClick={retryFailedStats}
            disabled={statsRetrying || statsAutoAttempt !== null}
          >
            {statsRetrying || statsAutoAttempt !== null ? (
              <>
                <span className="spinner" /> Повторяем…
              </>
            ) : (
              "Повторить"
            )}
          </Button>
        </div>
      )}

      {selfLookupFailed && (
        <div className="panel panel-flat account-stats-warning" role="alert">
          <div>
            <strong>Не удалось определить ваш аккаунт</strong>
            <span>Бейдж «вы» и защита от действий над собой временно недоступны.</span>
          </div>
          <Button variant="secondary" onClick={lookupSelf}>
            Повторить
          </Button>
        </div>
      )}

      {listError && accounts.length > 0 && (
        <StaleBanner onRetry={() => void load(currentFilters)} busy={refreshing || loading}>
          {listError}
        </StaleBanner>
      )}

      <div
        className="panel panel-flat table-panel"
        ref={tablePanelRef}
        aria-busy={showSkeleton || refreshing || undefined}
      >
        {listError && accounts.length === 0 ? (
          <ErrorPanel
            title="Не удалось загрузить аккаунты"
            onRetry={() => void load(currentFilters)}
            busy={loading || refreshing}
          >
            {listError}
          </ErrorPanel>
        ) : showSkeleton ? (
          <AccountsTableSkeleton />
        ) : accounts.length === 0 ? (
          totalAccounts > 0 ? (
            <EmptyPanel
              title="Ничего не найдено"
              action={
                <button className="secondary" type="button" onClick={resetFilters}>
                  Сбросить фильтры
                </button>
              }
            >
              Под текущие фильтры не подходит ни один аккаунт — ослабьте условия или сбросьте
              фильтры.
            </EmptyPanel>
          ) : (
            <EmptyPanel title="Аккаунтов пока нет">
              Игроки появятся после первой регистрации или входа через лаунчер.
            </EmptyPanel>
          )
        ) : (
          <>
            <Table aria-label="Аккаунты">
              <TableHeader>
                <TableRow>
                  <SortableHead
                    label="Игрок"
                    field="username"
                    sortBy={sortBy}
                    sortDir={sortDir}
                    onSort={handleHeaderSort}
                  />
                  <TableHead scope="col">UUID</TableHead>
                  <SortableHead
                    label="Наиграно"
                    field="playtime"
                    sortBy={sortBy}
                    sortDir={sortDir}
                    onSort={handleHeaderSort}
                  />
                  <SortableHead
                    label="Последний вход"
                    field="lastJoined"
                    sortBy={sortBy}
                    sortDir={sortDir}
                    onSort={handleHeaderSort}
                  />
                  <TableHead scope="col">
                    <span className="sr-only">Открыть</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {accounts.map((a) => {
                  const uuid = normalizeUuid(a.uuid);
                  const isSelf = selfUuid === uuid;
                  const stats = statsByUuid[uuid];
                  const hasStats = stats !== undefined;
                  const statsLoading = !hasStats && statsStatus === "loading";
                  const statsError = !hasStats && statsStatus === "error";
                  const statsStale = hasStats && statsStatus === "error";
                  const statsLabel = statsLoading
                    ? "Загрузка статистики"
                    : statsError
                      ? "Статистика недоступна"
                      : undefined;
                  const lastJoined = stats?.lastJoinedAt;
                  const lastJoinedTitle = hasStats
                    ? statsStale
                      ? "Статистика недоступна — показаны последние данные"
                      : lastJoined
                        ? formatFullDateTime(lastJoined)
                        : "Ещё не заходил"
                    : statsError
                      ? "Статистика недоступна"
                      : undefined;
                  return (
                    <TableRow
                      key={a.uuid}
                      className="clickable-row account-row"
                      onClick={() => setSelectedAccount(a)}
                    >
                      <TableCell>
                        <div className="cell-main">
                          <span className="account-initial" aria-hidden="true">
                            {/* Первый графем ника: может быть эмодзи — тогда рисуем глиф. */}
                            <McText text={Array.from(a.username)[0]?.toUpperCase() ?? ""} />
                          </span>
                          <strong>
                            <button
                              type="button"
                              className="account-open-link"
                              aria-label={`Открыть аккаунт ${a.username}`}
                              onClick={(event) => {
                                event.stopPropagation();
                                setSelectedAccount(a);
                              }}
                            >
                              <HighlightedUsername username={a.username} query={query} />
                            </button>
                          </strong>
                          {isSelf && <Badge variant="outline">вы</Badge>}
                          {a.isAdmin && <Badge variant="success">админ</Badge>}
                          {a.telegramLinked && <Badge variant="muted">TG</Badge>}
                          {a.banned && (
                            <Badge
                              variant="destructive"
                              className="account-ban-badge"
                              title={a.banReason || undefined}
                            >
                              бан
                              {a.banReason && (
                                <span className="account-ban-reason">: {a.banReason}</span>
                              )}
                            </Badge>
                          )}
                        </div>
                      </TableCell>
                      <TableCell className="mono muted account-uuid-cell" data-label="UUID">
                        <span className="copy-cell">
                          <span>
                            <HighlightedUuid uuid={a.uuid} query={query} />
                          </span>
                          <button
                            type="button"
                            className="icon-only copy-inline"
                            title="Скопировать UUID"
                            aria-label={`Скопировать UUID ${a.username}`}
                            onClick={async (e) => {
                              e.stopPropagation();
                              try {
                                await copyText(a.uuid);
                                toast.success("UUID скопирован");
                              } catch {
                                toast.error("Не удалось скопировать UUID");
                              }
                            }}
                          >
                            <IconCopy size={14} />
                          </button>
                        </span>
                      </TableCell>
                      <TableCell data-label="Наиграно">
                        {hasStats ? (
                          <span
                            className={`account-stat-value${statsStale ? " is-error" : ""}`}
                            title={
                              statsStale
                                ? "Статистика недоступна — показаны последние данные"
                                : undefined
                            }
                          >
                            {formatPlaytime(stats.playtimeSeconds)}
                          </span>
                        ) : (
                          <span
                            className={`account-stat-value${statsLoading ? " is-loading" : " is-error"}`}
                            aria-busy={statsLoading || undefined}
                            aria-label={statsLabel}
                            title={statsError ? "Статистика недоступна" : undefined}
                          >
                            {statsLoading ? "…" : "—"}
                          </span>
                        )}
                      </TableCell>
                      <TableCell data-label="Последний вход">
                        {hasStats ? (
                          <span
                            className={`account-stat-value${statsStale ? " is-error" : ""}`}
                            title={lastJoinedTitle}
                          >
                            {lastJoined ? formatRelativeTime(lastJoined, nowTick) : "—"}
                          </span>
                        ) : (
                          <span
                            className={`account-stat-value${statsLoading ? " is-loading" : " is-error"}`}
                            aria-busy={statsLoading || undefined}
                            aria-label={statsLabel}
                            title={statsError ? "Статистика недоступна" : undefined}
                          >
                            {statsLoading ? "…" : "—"}
                          </span>
                        )}
                      </TableCell>
                      <TableCell className="account-arrow-cell">
                        <span className="row-arrow" aria-hidden="true">
                          →
                        </span>
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
            {totalPages > 1 && (
              <AccountsPager
                page={page}
                totalPages={totalPages}
                total={total}
                rangeFrom={rangeFrom}
                rangeTo={rangeTo}
                busy={loading || awaitingFilters || refreshing}
                onPage={goToPage}
              />
            )}
          </>
        )}
      </div>

      {selectedAccount && (
        <PlayerCardModal
          account={selectedAccount}
          isSelf={selfUuid !== null && selfUuid === normalizeUuid(selectedAccount.uuid)}
          // Статистика уже загружена таблицей — InfoTab не рефетчит;
          // передаём только готовую запись, чтобы ошибка/загрузка выглядели как есть.
          stats={selectedStats}
          onClose={() => setSelectedAccount(null)}
          onUpdated={(updated) => {
            setAccounts((prev) => prev.map((a) => (a.uuid === updated.uuid ? updated : a)));
            setSelectedAccount(updated);
            // Актуальные фильтры, а не замкнутые из рендера, в котором
            // открывалась карточка: пока шло сохранение, фильтр мог смениться.
            void load(currentFiltersRef.current);
          }}
          onDeleted={(uuid) => {
            const latestAccounts = accountsRef.current;
            const latestFilters = currentFiltersRef.current;
            const removed = latestAccounts.find((a) => a.uuid === uuid);
            const index = latestAccounts.findIndex((a) => a.uuid === uuid);
            if (!removed) {
              // Строки уже нет в текущей выдаче — закрываем карточку,
              // возвращаем фокус в поиск и подтягиваем актуальные счётчики.
              setSelectedAccount(null);
              pendingDeleteFocusRef.current = -1;
              setDeleteFocusTick((value) => value + 1);
              void load(latestFilters);
              return;
            }
            const remaining = latestAccounts.filter((a) => a.uuid !== uuid);
            const key = normalizeUuid(uuid);
            setAccounts(remaining);
            setStatsByUuid((cur) => {
              if (!(key in cur)) return cur;
              const next = { ...cur };
              delete next[key];
              return next;
            });
            setTotal((value) => Math.max(0, value - 1));
            setTotalAccounts((value) => Math.max(0, value - 1));
            if (removed.isAdmin) setAdminCount((value) => Math.max(0, value - 1));
            if (removed.telegramLinked) setTelegramCount((value) => Math.max(0, value - 1));
            if (removed.banned) setBannedCount((value) => Math.max(0, value - 1));
            setSelectedAccount(null);
            if (remaining.length === 0 && latestFilters.page > 1) {
              // Удалили единственную строку последней страницы — после
              // перехода на предыдущую фокус уйдёт на её последнюю строку.
              pendingDeleteFocusRef.current = Number.MAX_SAFE_INTEGER;
              setPage(latestFilters.page - 1);
            } else {
              pendingDeleteFocusRef.current = index;
              void load(latestFilters);
            }
          }}
        />
      )}
    </div>
  );
}
