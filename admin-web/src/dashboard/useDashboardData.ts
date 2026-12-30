// Загрузка данных дашборда: один набор запросов на оба шелла.
//
// Каждый источник живёт в собственном useAsyncData — ошибка одной секции
// (например, каналы без GitHub-токена) не валит остальные. Телеметрия,
// журнал, сводка аккаунтов и статус бэкапа опрашиваются; остальное
// грузится один раз и обновляется общей кнопкой «Обновить».

import { useCallback } from "react";
import { api } from "../api";
import { useAsyncData } from "../ui/useAsyncData";
import type { AsyncDataState } from "../ui/useAsyncData";
import type {
  AccountsPageResponse,
  BackupStatus,
  LauncherChannel,
  ServerLogsResponse,
  ServerTelemetry,
  Settings,
} from "../types";

const POLL_MS = 30_000;

// Фетчеры уровня модуля: useAsyncData подписан на смену ссылки на fetcher,
// поэтому ссылки должны быть стабильными между рендерами.
const fetchTelemetry = () => api.getServerTelemetry();
const fetchLogs = () => api.getServerLogs();
// Сводка аккаунтов: достаточно одной строки — сервер вернёт и счётчики
// totalAccounts/adminCount/telegramCount/bannedCount без выгрузки списка.
const fetchAccountsSummary = () =>
  api.getAccountsPage({ sort: "username", dir: "asc", limit: 1, offset: 0 });
const fetchChannels = () => api.getLauncherChannels();
const fetchBackup = () => api.getBackupStatus();
const fetchSettings = () => api.getSettings();

export interface DashboardData {
  telemetry: AsyncDataState<ServerTelemetry>;
  logs: AsyncDataState<ServerLogsResponse>;
  accounts: AsyncDataState<AccountsPageResponse>;
  channels: AsyncDataState<LauncherChannel[]>;
  backup: AsyncDataState<BackupStatus>;
  settings: AsyncDataState<Settings>;
  /** Хотя бы один запрос в полёте. */
  refreshing: boolean;
  /** Первичная загрузка хотя бы одного источника. */
  loading: boolean;
  /** Перезапросить всё разом (кнопка «Обновить»). */
  reloadAll: () => void;
}

export function useDashboardData(): DashboardData {
  const telemetry = useAsyncData(fetchTelemetry, { pollMs: POLL_MS });
  const logs = useAsyncData(fetchLogs, { pollMs: POLL_MS });
  const accounts = useAsyncData(fetchAccountsSummary, { pollMs: POLL_MS });
  const backup = useAsyncData(fetchBackup, { pollMs: POLL_MS });
  const settings = useAsyncData(fetchSettings);
  const channels = useAsyncData(fetchChannels);

  const {
    reload: reloadTelemetry,
    refreshing: refreshingTelemetry,
    loading: loadingTelemetry,
  } = telemetry;
  const { reload: reloadLogs, refreshing: refreshingLogs, loading: loadingLogs } = logs;
  const {
    reload: reloadAccounts,
    refreshing: refreshingAccounts,
    loading: loadingAccounts,
  } = accounts;
  const { reload: reloadBackup, refreshing: refreshingBackup, loading: loadingBackup } = backup;
  const {
    reload: reloadSettings,
    refreshing: refreshingSettings,
    loading: loadingSettings,
  } = settings;
  const {
    reload: reloadChannels,
    refreshing: refreshingChannels,
    loading: loadingChannels,
  } = channels;

  const reloadAll = useCallback(() => {
    reloadTelemetry();
    reloadLogs();
    reloadAccounts();
    reloadBackup();
    reloadSettings();
    reloadChannels();
  }, [
    reloadTelemetry,
    reloadLogs,
    reloadAccounts,
    reloadBackup,
    reloadSettings,
    reloadChannels,
  ]);

  return {
    telemetry,
    logs,
    accounts,
    channels,
    backup,
    settings,
    refreshing:
      refreshingTelemetry ||
      refreshingLogs ||
      refreshingAccounts ||
      refreshingBackup ||
      refreshingSettings ||
      refreshingChannels,
    loading:
      loadingTelemetry ||
      loadingLogs ||
      loadingAccounts ||
      loadingBackup ||
      loadingSettings ||
      loadingChannels,
    reloadAll,
  };
}
