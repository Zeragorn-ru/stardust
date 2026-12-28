import { useSftpHostKey } from "../ui/sftpHostKey";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, ApiError } from "../api";
import type { Account, PlayerStats } from "../types";
import { useToast } from "../ui/feedback";
import { IconCopy, IconFilter, IconSearch, IconSync } from "../ui/icons";
import { PlayerCardModal } from "../ui/PlayerCardModal";
import { McText } from "../ui/McText";
import { EmptyPanel, ErrorPanel, LoadPanel, StaleBanner } from "../ui/EmptyState";
import { formatDateTime, formatPlaytime } from "../format";
import { Badge, Button, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "../ui/shadcn";
import { Select } from "../ui/kit";

function normalizeUuid(uuid: string): string {
  return uuid.replace(/-/g, "").toLowerCase();
}

function formatLastJoin(iso?: string): string {
  if (!iso) return "—";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "—";
  return formatDateTime(iso, { day: "2-digit", month: "2-digit" });
}

async function copyText(value: string) {
  await navigator.clipboard.writeText(value);
}

type RoleFilter = "all" | "admin" | "user";
type StatusFilter = "all" | "active" | "banned";
type TelegramFilter = "all" | "linked" | "unlinked";
type ActivityFilter = "all" | "joined" | "never";
type AccountSort = "username" | "role" | "playtime" | "lastJoined";

// Статистика на аккаунт — явная state machine, чтобы различать
// «ещё грузится» (шеймер) и «не загрузилось» (— и предупреждение).
type StatsEntry =
  | { status: "loading" }
  | { status: "ready"; data: PlayerStats }
  | { status: "error" };

type AccountFilterPreferences = {
  query: string;
  roleFilter: RoleFilter;
  statusFilter: StatusFilter;
  telegramFilter: TelegramFilter;
  activityFilter: ActivityFilter;
  sortBy: AccountSort;
};

const ACCOUNT_FILTERS_STORAGE_KEY = "stardust.admin.accounts.filters";

function isRoleFilter(value: unknown): value is RoleFilter {
  return value === "all" || value === "admin" || value === "user";
}

function isStatusFilter(value: unknown): value is StatusFilter {
  return value === "all" || value === "active" || value === "banned";
}

function isTelegramFilter(value: unknown): value is TelegramFilter {
  return value === "all" || value === "linked" || value === "unlinked";
}

function isActivityFilter(value: unknown): value is ActivityFilter {
  return value === "all" || value === "joined" || value === "never";
}

function isAccountSort(value: unknown): value is AccountSort {
  return value === "username" || value === "role" || value === "playtime" || value === "lastJoined";
}

function readAccountFilterPreferences(): Partial<AccountFilterPreferences> {
  try {
    const raw = localStorage.getItem(ACCOUNT_FILTERS_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    return {
      query: typeof parsed.query === "string" ? parsed.query : undefined,
      roleFilter: isRoleFilter(parsed.roleFilter) ? parsed.roleFilter : undefined,
      statusFilter: isStatusFilter(parsed.statusFilter) ? parsed.statusFilter : undefined,
      telegramFilter: isTelegramFilter(parsed.telegramFilter) ? parsed.telegramFilter : undefined,
      activityFilter: isActivityFilter(parsed.activityFilter) ? parsed.activityFilter : undefined,
      sortBy: isAccountSort(parsed.sortBy) ? parsed.sortBy : undefined,
    };
  } catch {
    return {};
  }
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
  role: "Админы сверху",
  playtime: "По времени в игре",
  lastJoined: "По последнему входу",
};

export function AccountsView() {
  const toast = useToast();
  const { syncStats: syncStatsWithConfirmation } = useSftpHostKey();
  const initialFilters = useMemo(() => readAccountFilterPreferences(), []);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [loading, setLoading] = useState(true);
  const [listError, setListError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [query, setQuery] = useState(initialFilters.query ?? "");
  const [roleFilter, setRoleFilter] = useState<RoleFilter>(initialFilters.roleFilter ?? "all");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>(initialFilters.statusFilter ?? "all");
  const [telegramFilter, setTelegramFilter] = useState<TelegramFilter>(initialFilters.telegramFilter ?? "all");
  const [activityFilter, setActivityFilter] = useState<ActivityFilter>(initialFilters.activityFilter ?? "all");
  const [sortBy, setSortBy] = useState<AccountSort>(initialFilters.sortBy ?? "username");
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [selfUuid, setSelfUuid] = useState<string | null>(null);
  const [selfLookupFailed, setSelfLookupFailed] = useState(false);
  const [selectedAccount, setSelectedAccount] = useState<Account | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [statsByUuid, setStatsByUuid] = useState<Record<string, StatsEntry>>({});
  const [statsRetrying, setStatsRetrying] = useState(false);

  const statsPending = useMemo(
    () => Object.values(statsByUuid).some((entry) => entry.status === "loading"),
    [statsByUuid],
  );
  const statsErrorCount = useMemo(
    () => Object.values(statsByUuid).filter((entry) => entry.status === "error").length,
    [statsByUuid],
  );

  async function syncStats() {
    setSyncing(true);
    try {
      const res = await syncStatsWithConfirmation();
      if (!res) return;
      toast.success(`Статистика обновлена: ${res.updated} игроков`);
      // Подтягиваем свежие значения, иначе таблица останется устаревшей
      // до перезахода на экран.
      await load();
    } catch (err) {
      toast.error(
        err instanceof ApiError ? err.message : "Ошибка синхронизации",
      );
    } finally {
      setSyncing(false);
    }
  }

  // Двухфазная загрузка (план 3.3): список аккаунтов рендерится сразу,
  // статистика каждого догружается в фоне (шеймер в ячейках до её прихода).
  // TODO: batched-эндпоинт статистики одним запросом — вне скоупа UI-плана.
  const loadAttempted = useRef(false);
  // Guard от наложения: поздний ответ СТАРОГО запроса не должен перетирать
  // свежий список (двойной клик «Повторить», рефреш поверх медленной загрузки).
  const loadSeq = useRef(0);
  const retrySeq = useRef(0);
  const load = useCallback(async () => {
    const seq = ++loadSeq.current;
    retrySeq.current += 1;
    setStatsRetrying(false);
    // Повторный вызов (после сбоя, кнопкой «Повторить» или после
    // синхронизации) — это фоновой рефреш, экран уже отрисован.
    if (loadAttempted.current) setRefreshing(true);
    loadAttempted.current = true;
    try {
      const nextAccounts = await api.listAccounts();
      if (seq !== loadSeq.current) return; // устарели — более новый load в полёте
      setAccounts(nextAccounts);
      setListError(null);
      setLoading(false);

      // Статистику переводим в loading только после успешного ответа списка:
      // при фоновом сбое listAccounts уже загруженные числа не зависают
      // в вечном шеймере. Заодно чистим записи удалённых аккаунтов.
      const seeded: Record<string, StatsEntry> = {};
      for (const account of nextAccounts) {
        seeded[normalizeUuid(account.uuid)] = { status: "loading" };
      }
      setStatsByUuid(seeded);

      await Promise.all(
        nextAccounts.map(async (account) => {
          const key = normalizeUuid(account.uuid);
          try {
            const stats = await api.getAccountStats(account.uuid);
            if (seq !== loadSeq.current) return;
            setStatsByUuid((cur) => ({
              ...cur,
              [key]: { status: "ready", data: stats },
            }));
          } catch {
            if (seq !== loadSeq.current) return;
            setStatsByUuid((cur) => ({ ...cur, [key]: { status: "error" } }));
          }
        }),
      );
    } catch (err) {
      if (seq !== loadSeq.current) return;
      // Сбой загрузки списка — это не «Аккаунтов пока нет» (план 3.3):
      // показываем ErrorPanel с причиной и «Повторить».
      setListError(err instanceof ApiError ? err.message : "Не удалось загрузить аккаунты");
      setLoading(false);
    } finally {
      if (seq === loadSeq.current) setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  // Повторяем только упавшие статистики, не перезапрашивая весь список.
  // Записи остаются error до ответа, поэтому предупреждение и кнопка
  // со спиннером не размонтируются и фокус не теряется.
  const retryFailedStats = useCallback(async () => {
    const failedKeys = Object.entries(statsByUuid)
      .filter(([, entry]) => entry.status === "error")
      .map(([key]) => key);
    if (failedKeys.length === 0) return;
    const accountsByKey = new Map(accounts.map((a) => [normalizeUuid(a.uuid), a]));
    const seq = loadSeq.current;
    const attempt = ++retrySeq.current;
    setStatsRetrying(true);
    try {
      await Promise.all(
        failedKeys.map(async (key) => {
          const account = accountsByKey.get(key);
          if (!account) return;
          try {
            const stats = await api.getAccountStats(account.uuid);
            if (seq !== loadSeq.current || attempt !== retrySeq.current) return;
            setStatsByUuid((cur) => ({
              ...cur,
              [key]: { status: "ready", data: stats },
            }));
          } catch {
            // Запись остаётся error — предупреждение и кнопка не исчезают.
          }
        }),
      );
    } finally {
      if (seq === loadSeq.current && attempt === retrySeq.current) {
        setStatsRetrying(false);
      }
    }
  }, [accounts, statsByUuid]);

  useEffect(() => {
    try {
      localStorage.setItem(ACCOUNT_FILTERS_STORAGE_KEY, JSON.stringify({
        query,
        roleFilter,
        statusFilter,
        telegramFilter,
        activityFilter,
        sortBy,
      }));
    } catch {
      return;
    }
  }, [activityFilter, query, roleFilter, sortBy, statusFilter, telegramFilter]);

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

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    const uuidQuery = normalizeUuid(q);
    const list = accounts.filter((account) => {
      const uuid = normalizeUuid(account.uuid);
      const entry = statsByUuid[uuid];
      const stats = entry?.status === "ready" ? entry.data : null;
      const matchesQuery = q
        ? account.username.toLowerCase().includes(q) || (uuidQuery !== "" && uuid.includes(uuidQuery))
        : true;
      const matchesRole = roleFilter === "all" || (roleFilter === "admin" ? account.isAdmin : !account.isAdmin);
      const matchesStatus = statusFilter === "all" || (statusFilter === "banned" ? account.banned : !account.banned);
      const matchesTelegram = telegramFilter === "all" || (telegramFilter === "linked" ? account.telegramLinked : !account.telegramLinked);
      // Пока статистика не готова, неизвестные строки не выбрасываем из выдачи.
      const matchesActivity =
        activityFilter === "all" ||
        stats === null ||
        (activityFilter === "joined" ? Boolean(stats.lastJoinedAt) : !stats.lastJoinedAt);
      return matchesQuery && matchesRole && matchesStatus && matchesTelegram && matchesActivity;
    });

    // Пока статистика не догрузилась, сортируем весь список по нику целиком:
    // смешение временного и именного компаратора нетранзитивно.
    if (statsPending) {
      return [...list].sort((a, b) => a.username.localeCompare(b.username));
    }

    const statsOf = (account: Account) => {
      const entry = statsByUuid[normalizeUuid(account.uuid)];
      return entry?.status === "ready" ? entry.data : undefined;
    };

    return [...list].sort((a, b) => {
      if (sortBy === "role" && a.isAdmin !== b.isAdmin) return a.isAdmin ? -1 : 1;
      if (sortBy === "playtime") {
        const secondsA = statsOf(a)?.playtimeSeconds ?? -1;
        const secondsB = statsOf(b)?.playtimeSeconds ?? -1;
        if (secondsA !== secondsB) return secondsB - secondsA;
      }
      if (sortBy === "lastJoined") {
        const dataA = statsOf(a);
        const dataB = statsOf(b);
        const timeA = dataA?.lastJoinedAt ? new Date(dataA.lastJoinedAt).getTime() : 0;
        const timeB = dataB?.lastJoinedAt ? new Date(dataB.lastJoinedAt).getTime() : 0;
        if (timeA !== timeB) return timeB - timeA;
      }
      return a.username.localeCompare(b.username);
    });
  }, [accounts, statsByUuid, statsPending, activityFilter, query, roleFilter, sortBy, statusFilter, telegramFilter]);

  const adminCount = accounts.filter((a) => a.isAdmin).length;
  const bannedCount = accounts.filter((a) => a.banned).length;
  const telegramCount = accounts.filter((a) => a.telegramLinked).length;
  // Чипы показываем для всего, что реально влияет на выборку: сортировка
  // состав не меняет, но показывает порядок — тоже видимая настройка.
  const filtersActive = Boolean(query.trim()) || roleFilter !== "all" || statusFilter !== "all" || telegramFilter !== "all" || activityFilter !== "all" || sortBy !== "username";
  const activeFilterCount = [
    roleFilter !== "all",
    statusFilter !== "all",
    telegramFilter !== "all",
    activityFilter !== "all",
  ].filter(Boolean).length;
  const noAccounts = !loading && accounts.length === 0;
  const sortUsesStats = sortBy === "playtime" || sortBy === "lastJoined";
  // Если статистики ещё нет, фактическая сортировка — по нику; aria-sort
  // и стрелки должны отражать реальный порядок, а не сохранённый выбор.
  const effectiveSort: AccountSort = statsPending ? "username" : sortBy;
  const selectedStatsEntry = selectedAccount ? statsByUuid[normalizeUuid(selectedAccount.uuid)] : undefined;

  function resetFilters() {
    setQuery("");
    setRoleFilter("all");
    setStatusFilter("all");
    setTelegramFilter("all");
    setActivityFilter("all");
    setSortBy("username");
  }

  function resetQuery() {
    setQuery("");
  }

  function resetRole() {
    setRoleFilter("all");
  }

  function resetStatus() {
    setStatusFilter("all");
  }

  function resetTelegram() {
    setTelegramFilter("all");
  }

  function resetActivity() {
    setActivityFilter("all");
  }

  function resetSort() {
    setSortBy("username");
  }

  return (
    <div className="view accounts-view">
      <header className="accounts-tools">
        <div className="search">
          <IconSearch />
          <input
            type="search"
            aria-label="Поиск по нику или UUID"
            placeholder="Поиск по нику или UUID"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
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
            disabled={syncing || loading || accounts.length === 0}
          >
            <IconSync size={14} className={syncing ? "spin" : ""} />
            {syncing ? "Синхронизация…" : (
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
            onChange={setRoleFilter}
            options={[
              { value: "all", label: "Все" },
              { value: "admin", label: "Админы" },
              { value: "user", label: "Игроки" },
            ]}
          />
          <Select
            label="Статус"
            value={statusFilter}
            onChange={setStatusFilter}
            options={[
              { value: "all", label: "Все" },
              { value: "active", label: "Активные" },
              { value: "banned", label: "В бане" },
            ]}
          />
          <Select
            label="Telegram"
            value={telegramFilter}
            onChange={setTelegramFilter}
            options={[
              { value: "all", label: "Все" },
              { value: "linked", label: "Привязан" },
              { value: "unlinked", label: "Не привязан" },
            ]}
          />
          <Select
            label={statsPending && activityFilter !== "all" ? "Активность (ждём статистику)" : "Активность"}
            value={activityFilter}
            onChange={setActivityFilter}
            options={[
              { value: "all", label: "Все" },
              { value: "joined", label: "Заходили", disabled: statsPending },
              { value: "never", label: "Без входов", disabled: statsPending },
            ]}
          />
          <Select
            label="Сортировка"
            value={sortBy}
            onChange={setSortBy}
            options={[
              { value: "username", label: "По имени" },
              { value: "role", label: "Админы сверху" },
              { value: "playtime", label: "По времени в игре", disabled: statsPending },
              { value: "lastJoined", label: "По последнему входу", disabled: statsPending },
            ]}
          />
          <Button variant="ghost" onClick={resetFilters} disabled={!filtersActive}>Сбросить всё</Button>
        </div>
      )}

      {!loading && accounts.length > 0 && (
        <div className="accounts-summary">
          <span role="status" className="accounts-summary-result">
            Показано <strong>{filtered.length}</strong> из <strong>{accounts.length}</strong>
          </span>
          <span className="accounts-summary-totals">
            <span className="accounts-summary-total-label">Всего:</span>
            <span>админов <strong>{adminCount}</strong></span>
            <span>с Telegram <strong>{telegramCount}</strong></span>
            <span>в бане <strong>{bannedCount}</strong></span>
          </span>
        </div>
      )}

      {/* Активные фильтры всегда видимы над таблицей (план 3.3): раньше
          сохранённое в localStorage состояние было спрятано за свёрнутой
          панелью, и отфильтрованный список выглядел как «Аккаунтов нет».
          С DOM-порядком тулбар → фильтры → сводка → чипы они остаются
          якорем состояния непосредственно у списка, даже когда панель
          фильтров на мобильном свёрнута. Чипы по образцу .fm-chips из
          FileManager: «×» снимает один фильтр, «Сбросить всё» — весь набор. */}
      {!noAccounts && filtersActive && (
        <div className="fm-chips accounts-chips" role="group" aria-label="Активные фильтры">
          {query.trim() !== "" && (
            <span className="fm-chip">
              Поиск: {query.trim()}
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: поиск" onClick={resetQuery}>×</button>
            </span>
          )}
          {roleFilter !== "all" && (
            <span className="fm-chip">
              Роль: {ROLE_LABELS[roleFilter]}
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: роль" onClick={resetRole}>×</button>
            </span>
          )}
          {statusFilter !== "all" && (
            <span className="fm-chip">
              Статус: {STATUS_LABELS[statusFilter]}
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: статус" onClick={resetStatus}>×</button>
            </span>
          )}
          {telegramFilter !== "all" && (
            <span className="fm-chip">
              Telegram: {TELEGRAM_LABELS[telegramFilter]}
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: Telegram" onClick={resetTelegram}>×</button>
            </span>
          )}
          {activityFilter !== "all" && (
            <span className="fm-chip">
              Активность: {ACTIVITY_LABELS[activityFilter]}
              {statsPending
                ? " (ждём статистику)"
                : statsErrorCount > 0
                  ? " (неполные данные)"
                  : ""}
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: активность" onClick={resetActivity}>×</button>
            </span>
          )}
          {sortBy !== "username" && (
            <span className="fm-chip">
              Сортировка: {SORT_LABELS[sortBy]}
              {statsPending && sortUsesStats ? " (ждём статистику)" : ""}
              <button type="button" className="fm-chip-x" aria-label="Сбросить сортировку" onClick={resetSort}>×</button>
            </span>
          )}
          <button type="button" className="fm-chip fm-chip-reset accounts-chip-reset" onClick={resetFilters}>
            Сбросить всё
          </button>
        </div>
      )}

      {(statsErrorCount > 0 || statsRetrying) && (
        <div className="panel panel-flat account-stats-warning">
          <div>
            <strong>Часть статистики недоступна</strong>
            <span>
              {statsErrorCount > 0 ? `Не загрузилось: ${statsErrorCount}. ` : ""}
              Фильтр активности и сортировка по времени могут быть неполными.
            </span>
          </div>
          <Button variant="secondary" onClick={retryFailedStats} disabled={statsRetrying}>
            {statsRetrying ? (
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
          <Button variant="secondary" onClick={lookupSelf}>Повторить</Button>
        </div>
      )}

      {listError && accounts.length > 0 && (
        <StaleBanner onRetry={load} busy={refreshing}>
          {listError}
        </StaleBanner>
      )}

      <div className="panel panel-flat table-panel">
        {loading ? (
          <LoadPanel>Загрузка аккаунтов…</LoadPanel>
        ) : accounts.length === 0 ? (
          listError ? (
            <ErrorPanel title="Не удалось загрузить аккаунты" onRetry={load} busy={refreshing}>
              {listError}
            </ErrorPanel>
          ) : (
            <EmptyPanel title="Аккаунтов пока нет">
              Игроки появятся после первой регистрации или входа через лаунчер.
            </EmptyPanel>
          )
        ) : filtered.length === 0 ? (
          <EmptyPanel
            title="Ничего не найдено"
            action={
              <button className="secondary" type="button" onClick={resetFilters}>
                Сбросить фильтры
              </button>
            }
          >
            Под текущие фильтры не подходит ни один аккаунт — ослабьте условия или сбросьте фильтры.
          </EmptyPanel>
        ) : (
          <Table aria-label="Аккаунты">
            <TableHeader>
              <TableRow>
                <TableHead
                  scope="col"
                  aria-sort={effectiveSort === "username" ? "ascending" : effectiveSort === "role" ? "descending" : undefined}
                >
                  Игрок
                  {effectiveSort === "username" && <span className="account-sort-mark" aria-hidden="true">↑</span>}
                  {effectiveSort === "role" && <span className="account-sort-mark" aria-hidden="true">↓</span>}
                </TableHead>
                <TableHead scope="col">UUID</TableHead>
                <TableHead scope="col" aria-sort={effectiveSort === "playtime" ? "descending" : undefined}>
                  В игре
                  {effectiveSort === "playtime" && <span className="account-sort-mark" aria-hidden="true">↓</span>}
                </TableHead>
                <TableHead scope="col" aria-sort={effectiveSort === "lastJoined" ? "descending" : undefined}>
                  Последний вход
                  {effectiveSort === "lastJoined" && <span className="account-sort-mark" aria-hidden="true">↓</span>}
                </TableHead>
                <TableHead scope="col"><span className="sr-only">Открыть</span></TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {filtered.map((a) => {
                const uuid = normalizeUuid(a.uuid);
                const isSelf = selfUuid === uuid;
                const entry = statsByUuid[uuid];
                const statLabel =
                  entry?.status === "error"
                    ? "Статистика недоступна"
                    : entry?.status === "loading"
                      ? "Загрузка статистики"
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
                            <McText text={a.username} />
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
                            {a.banReason && <span className="account-ban-reason">: {a.banReason}</span>}
                          </Badge>
                        )}
                      </div>
                    </TableCell>
                    <TableCell className="mono muted account-uuid-cell" data-label="UUID">
                      <span className="copy-cell">
                        <span>{a.uuid}</span>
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
                    <TableCell data-label="В игре">
                      <span
                        className={`account-stat-value${entry?.status === "loading" ? " is-loading" : entry?.status === "error" ? " is-error" : ""}`}
                        aria-busy={entry?.status === "loading" || undefined}
                        aria-label={statLabel}
                        title={entry?.status === "error" ? "Статистика недоступна" : undefined}
                      >
                        {entry?.status === "ready"
                          ? formatPlaytime(entry.data.playtimeSeconds)
                          : entry?.status === "error"
                            ? "—"
                            : "…"}
                      </span>
                    </TableCell>
                    <TableCell data-label="Последний вход">
                      <span
                        className={`account-stat-value${entry?.status === "loading" ? " is-loading" : entry?.status === "error" ? " is-error" : ""}`}
                        aria-busy={entry?.status === "loading" || undefined}
                        aria-label={statLabel}
                        title={entry?.status === "error" ? "Статистика недоступна" : undefined}
                      >
                        {entry?.status === "ready"
                          ? formatLastJoin(entry.data.lastJoinedAt)
                          : entry?.status === "error"
                            ? "—"
                            : "…"}
                      </span>
                    </TableCell>
                    <TableCell className="account-arrow-cell">
                      <span className="row-arrow" aria-hidden="true">→</span>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        )}
      </div>

      {selectedAccount && (
        <PlayerCardModal
          account={selectedAccount}
          isSelf={selfUuid !== null && selfUuid === normalizeUuid(selectedAccount.uuid)}
          // Статистика уже загружена таблицей — InfoTab не рефетчит (план 3.3);
          // передаём только готовую запись, чтобы ошибка/загрузка выглядели как есть.
          stats={selectedStatsEntry?.status === "ready" ? selectedStatsEntry.data : undefined}
          onClose={() => setSelectedAccount(null)}
          onUpdated={(updated) => {
            setAccounts((prev) => prev.map((a) => (a.uuid === updated.uuid ? updated : a)));
            setSelectedAccount(updated);
          }}
          onDeleted={(uuid) => {
            const key = normalizeUuid(uuid);
            setAccounts((prev) => prev.filter((a) => a.uuid !== uuid));
            setStatsByUuid((cur) => {
              if (!(key in cur)) return cur;
              const next = { ...cur };
              delete next[key];
              return next;
            });
            setSelectedAccount(null);
          }}
        />
      )}
    </div>
  );
}
