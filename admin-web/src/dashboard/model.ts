// Сводные вычисления дашборда: чистые функции для десктопа и мобильного
// обзора. Оба экрана показывают одни и те же факты и считают их здесь,
// чтобы цифры не расходились между версиями и покрывались тестами.

import type {
  BackupStatus,
  ServerLogSummary,
  ServerTelemetry,
  ServerTelemetrySample,
  Settings,
} from "../types";
import { formatDateTime, formatSize } from "../format";

export type DashboardTone = "ok" | "warn" | "bad" | "neutral";

/** Замер телеметрии приходит раз в 15 с. Минута тишины — уже подозрительно. */
export const TELEMETRY_LIVE_SECS = 60;
/**
 * Пять минут без замеров — порог «сервер недоступен» по умолчанию в
 * admin-server (`server_down_after_secs`). Порог из настроек дашборду не
 * отдаётся, поэтому для индикации свежести берём то же значение.
 */
export const TELEMETRY_OFFLINE_SECS = 300;

/** При 20 TPS на тик отведено 50 мс; 40 мс — предупредительный порог. */
export const MSPT_WARN = 40;
export const MSPT_BAD = 50;

const HOUR_MS = 3_600_000;
const MINUTE_MS = 60_000;
const DAY_MS = 24 * HOUR_MS;

export type TelemetryFreshness = "live" | "stale" | "offline" | "none";

export interface MetricAverages {
  now: number | null;
  avg5: number | null;
  avg10: number | null;
}

export interface TelemetrySummary {
  latest: ServerTelemetrySample | null;
  sampleCount: number;
  /** Секунд с последнего замера; null, если замеров нет. */
  ageSecs: number | null;
  freshness: TelemetryFreshness;
  tps: MetricAverages;
  mspt: MetricAverages;
  /** Средний онлайн за 24 часа по всей выборке API. */
  averageOnline24h: number | null;
  /** Пик онлайна за 24 часа по замерам. */
  peakOnline24h: number | null;
  /** Сколько разных игроков было на сервере за 24 часа (события и замеры). */
  playersSeen24h: number | null;
  /** Игроки в последнем замере. */
  playersOnline: string[];
}

export type EventCounterKey =
  | "join"
  | "quit"
  | "client_crash"
  | "server_crash"
  | "external_mods";

export type EventCounts = Record<EventCounterKey, number | null>;

export interface EventCounterMeta {
  key: EventCounterKey;
  label: string;
  tone: (count: number | null) => DashboardTone;
}

/** Порядок и подписи счётчиков событий — общий для десктопа и мобильного. */
export const EVENT_COUNTERS: readonly EventCounterMeta[] = [
  {
    key: "server_crash",
    label: "Крахи сервера",
    tone: (count) => ((count ?? 0) > 0 ? "bad" : "neutral"),
  },
  {
    key: "client_crash",
    label: "Крахи клиента",
    tone: (count) => ((count ?? 0) > 0 ? "bad" : "neutral"),
  },
  {
    key: "external_mods",
    label: "Чужие моды",
    tone: (count) => ((count ?? 0) > 0 ? "warn" : "neutral"),
  },
  { key: "join", label: "Входы", tone: () => "neutral" },
  { key: "quit", label: "Выходы", tone: () => "neutral" },
];

export interface EventsSummary {
  /** За 24 часа. null — соответствующий источник недоступен. */
  counts: EventCounts;
  /** Последние инциденты (краши и чужие моды) из журнала за 30 дней. */
  incidents: ServerLogSummary[];
  /** Сколько инцидентов в полученной выборке журнала. */
  incidentsTotal: number;
  /** API ограничивает журнал последними 500 записями. */
  logsTruncated: boolean;
  /** При усечённом суточном окне счётчики инцидентов — нижние границы. */
  countsIncomplete: boolean;
}

export interface IntegrationItem {
  key: string;
  label: string;
  tone: DashboardTone;
  value: string;
}

function parseTime(value: string): number | null {
  const t = Date.parse(value);
  return Number.isFinite(t) ? t : null;
}

function validNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
}

interface TimedValue {
  t: number;
  value: number;
}

function averageInRange(series: TimedValue[], from: number, to: number): number | null {
  let sum = 0;
  let count = 0;
  for (const item of series) {
    if (item.t >= from && item.t <= to) {
      sum += item.value;
      count += 1;
    }
  }
  return count > 0 ? sum / count : null;
}

function fieldSeries(
  samples: { t: number; sample: ServerTelemetrySample }[],
  field: "tps" | "mspt",
): TimedValue[] {
  const series: TimedValue[] = [];
  for (const { t, sample } of samples) {
    const value = sample[field];
    if (validNumber(value)) series.push({ t, value });
  }
  return series;
}

function averagesFor(
  samples: { t: number; sample: ServerTelemetrySample }[],
  latestTime: number | null,
  field: "tps" | "mspt",
): MetricAverages {
  if (latestTime === null) return { now: null, avg5: null, avg10: null };
  const series = fieldSeries(samples, field);
  const latestValue = samples.length > 0 ? samples[samples.length - 1].sample[field] : null;
  return {
    now: validNumber(latestValue) ? latestValue : null,
    avg5: averageInRange(series, latestTime - 5 * MINUTE_MS, latestTime),
    avg10: averageInRange(series, latestTime - 10 * MINUTE_MS, latestTime),
  };
}

/** Сводка по телеметрии сервера за 24 часа. */
export function summarizeTelemetry(
  data: ServerTelemetry | null,
  now: number = Date.now(),
): TelemetrySummary {
  const rawSamples = Array.isArray(data?.samples) ? data.samples : [];
  const timed = rawSamples
    .map((sample) => ({ t: parseTime(sample.recordedAt), sample }))
    .filter((item): item is { t: number; sample: ServerTelemetrySample } => item.t !== null)
    .sort((a, b) => a.t - b.t);

  const latestEntry = timed.length > 0 ? timed[timed.length - 1] : null;
  const latest = latestEntry?.sample ?? null;
  const latestTime = latestEntry?.t ?? null;
  const ageSecs =
    latestTime === null ? null : Math.max(0, Math.floor((now - latestTime) / 1000));

  let freshness: TelemetryFreshness = "none";
  if (ageSecs !== null) {
    if (ageSecs <= TELEMETRY_LIVE_SECS) freshness = "live";
    else if (ageSecs <= TELEMETRY_OFFLINE_SECS) freshness = "stale";
    else freshness = "offline";
  }

  const averageOnlineRaw = data?.averageOnline;
  const averageOnline24h =
    latest !== null && validNumber(averageOnlineRaw) ? averageOnlineRaw : null;

  const dayAgo = now - DAY_MS;
  let peakOnline24h: number | null = null;
  for (const { t, sample } of timed) {
    if (t < dayAgo) continue;
    if (validNumber(sample.onlineCount)) {
      peakOnline24h = peakOnline24h === null ? sample.onlineCount : Math.max(peakOnline24h, sample.onlineCount);
    }
  }

  let playersSeen24h: number | null = null;
  if (data) {
    const events = Array.isArray(data.events) ? data.events : [];
    const seen = new Set<string>();
    for (const event of events) {
      const t = parseTime(event.recordedAt);
      if (t === null || t < dayAgo || t > now) continue;
      seen.add(event.username);
    }
    for (const { t, sample } of timed) {
      if (t < dayAgo || t > now) continue;
      for (const player of sample.players ?? []) seen.add(player);
    }
    playersSeen24h = seen.size;
  }

  return {
    latest,
    sampleCount: timed.length,
    ageSecs,
    freshness,
    tps: averagesFor(timed, latestTime, "tps"),
    mspt: averagesFor(timed, latestTime, "mspt"),
    averageOnline24h,
    peakOnline24h,
    playersSeen24h,
    playersOnline: Array.isArray(latest?.players) ? latest.players : [],
  };
}

/** Сводка журнала: счётчики за 24 часа и последние инциденты. */
export function summarizeEvents(
  telemetry: ServerTelemetry | null,
  logs: ServerLogSummary[] | null,
  now: number = Date.now(),
): EventsSummary {
  const dayAgo = now - DAY_MS;
  const counts: EventCounts = {
    join: null,
    quit: null,
    client_crash: null,
    server_crash: null,
    external_mods: null,
  };

  // Входы/выходы считаем по событиям телеметрии: они приходят за те же 24
  // часа и не упираются в лимит 500 записей журнала за 30 дней.
  if (telemetry) {
    const events = Array.isArray(telemetry.events) ? telemetry.events : [];
    let join = 0;
    let quit = 0;
    for (const event of events) {
      const t = parseTime(event.recordedAt);
      if (t === null || t < dayAgo) continue;
      if (event.event === "join") join += 1;
      else if (event.event === "quit") quit += 1;
    }
    counts.join = join;
    counts.quit = quit;
  }

  let incidents: ServerLogSummary[] = [];
  if (logs) {
    let clientCrash = 0;
    let serverCrash = 0;
    let externalMods = 0;
    for (const entry of logs) {
      const t = parseTime(entry.recordedAt);
      const inDay = t !== null && t >= dayAgo;
      switch (entry.eventType) {
        case "client_crash":
          if (inDay) clientCrash += 1;
          break;
        case "server_crash":
          if (inDay) serverCrash += 1;
          break;
        case "external_mods":
          if (inDay) externalMods += 1;
          break;
        default:
          break;
      }
    }
    counts.client_crash = clientCrash;
    counts.server_crash = serverCrash;
    counts.external_mods = externalMods;
    incidents = logs
      .filter((entry) => isIncident(entry.eventType))
      .slice()
      .sort((a, b) => (parseTime(b.recordedAt) ?? 0) - (parseTime(a.recordedAt) ?? 0));
  }

  const logsTruncated = logs !== null && logs.length >= 500;
  const countsIncomplete = logsTruncated && !logs.some((entry) => {
    const t = parseTime(entry.recordedAt);
    return t !== null && t < dayAgo;
  });

  return {
    counts,
    incidents: incidents.slice(0, 3),
    incidentsTotal: incidents.length,
    logsTruncated,
    countsIncomplete,
  };
}

function isIncident(eventType: string): boolean {
  return (
    eventType === "client_crash" ||
    eventType === "server_crash" ||
    eventType === "external_mods"
  );
}

/** Тон и подпись свежести телеметрии для бейджа сервера. */
export function freshnessMeta(
  freshness: TelemetryFreshness,
  ageSecs: number | null,
): { tone: DashboardTone; label: string } {
  switch (freshness) {
    case "live":
      return { tone: "ok", label: "на связи" };
    case "stale": {
      const minutes = ageSecs != null ? Math.max(1, Math.round(ageSecs / 60)) : null;
      return {
        tone: "warn",
        label: minutes != null ? `данные устарели на ${minutes} мин` : "данные устарели",
      };
    }
    case "offline": {
      const minutes = ageSecs != null ? Math.round(ageSecs / 60) : null;
      return {
        tone: "bad",
        label: minutes != null ? `нет данных ${minutes} мин` : "нет связи",
      };
    }
    default:
      return { tone: "neutral", label: "нет данных" };
  }
}

/** Состояние MSPT → тон метрики. */
export function msptTone(mspt: number | null): DashboardTone {
  if (mspt === null) return "neutral";
  if (mspt <= MSPT_WARN) return "ok";
  if (mspt <= MSPT_BAD) return "warn";
  return "bad";
}

/** Состояние TPS → тон метрики. */
export function tpsTone(tps: number | null): DashboardTone {
  if (tps === null) return "neutral";
  if (tps >= 19) return "ok";
  if (tps >= 15) return "warn";
  return "bad";
}

function formatStamp(value: string | null | undefined): string | null {
  if (!value) return null;
  const text = formatDateTime(value, { day: "2-digit", month: "short" });
  return text === "—" ? null : text;
}

export interface BackupDisplay {
  tone: DashboardTone;
  /** Короткий статус: «успешно», «ошибка», «идёт архивация»… */
  label: string;
  /** Дата/размер/шифрование или текст ошибки. */
  detail: string | null;
  /** Готовая строка для строки статуса. */
  value: string;
}

/**
 * Человекочитаемое состояние бэкапа.
 *
 * admin-server (`backup::Status`) отдаёт `lastStartedAt` / `lastFinishedAt` /
 * `lastObject` / `lastSizeBytes` / `encrypted`; старые поля `finishedAt`,
 * `lastRunAt`, `startedAt` оставлены как фоллбэк для совместимости.
 */
export function describeBackup(status: BackupStatus | null): BackupDisplay {
  const state = status?.state ?? status?.status ?? "idle";
  const finishedAt =
    status?.lastFinishedAt ?? status?.finishedAt ?? status?.lastRunAt ?? null;
  const startedAt = status?.lastStartedAt ?? status?.startedAt ?? null;
  const sizeBytes = status?.lastSizeBytes ?? null;
  const encrypted = status?.encrypted ?? null;
  const error = status?.error?.trim() || null;

  const finish = (tone: DashboardTone, label: string, detail: string | null): BackupDisplay => ({
    tone,
    label,
    detail,
    value: detail ? `${label} · ${detail}` : label,
  });

  switch (state) {
    case "running": {
      const started = formatStamp(startedAt);
      return finish("warn", "идёт архивация", started ? `начат ${started}` : null);
    }
    case "success": {
      const parts = [
        formatStamp(finishedAt),
        sizeBytes != null ? formatSize(sizeBytes) : null,
        encrypted ? "зашифрован" : encrypted === false ? "без шифрования" : null,
      ].filter((part): part is string => Boolean(part));
      return finish("ok", "успешно", parts.length > 0 ? parts.join(" · ") : null);
    }
    case "error": {
      const detail = error ?? formatStamp(finishedAt);
      return finish("bad", "ошибка", detail);
    }
    case "disabled":
      return error
        ? finish("bad", "ошибка автоматического бэкапа", error)
        : finish("neutral", "отключены", "хранилище не настроено");
    case "idle": {
      const last = formatStamp(finishedAt) ?? formatStamp(startedAt);
      return finish("neutral", "ещё не запускались", last);
    }
    default:
      return finish("neutral", state, error);
  }
}

/** Строки состояния интеграций для карточки «Интеграции и сервисы». */
export function integrationRows(
  settings: Settings | null,
  backup: BackupStatus | null,
  backupError?: string | null,
): IntegrationItem[] {
  const rows: IntegrationItem[] = [];

  if (backupError) {
    rows.push({
      key: "backup",
      label: "Бэкапы",
      tone: "bad",
      value: "статус недоступен",
    });
  } else {
    const backupDisplay = describeBackup(backup);
    rows.push({
      key: "backup",
      label: "Бэкапы",
      tone: backupDisplay.tone,
      value: backupDisplay.value,
    });
  }

  if (!settings) return rows;

  rows.push({
    key: "telegram",
    label: "Telegram-бот",
    tone: settings.telegramTokenSet ? "ok" : "warn",
    value: settings.telegramTokenSet
      ? (settings.telegramBotUsername ? `@${settings.telegramBotUsername}` : "подключён")
      : "не настроен",
  });

  const sftpReady = Boolean(settings.sftpHost) && settings.sftpPasswordSet;
  rows.push({
    key: "sftp",
    label: "SFTP",
    tone: sftpReady ? "ok" : "warn",
    value: settings.sftpHost
      ? `${settings.sftpHost}${settings.sftpPasswordSet ? "" : " · нет пароля"}`
      : "не настроен",
  });

  rows.push({
    key: "telemetry",
    label: "Телеметрия сервера",
    tone: settings.serverTelemetryTokenSet ? "ok" : "warn",
    value: settings.serverTelemetryTokenSet ? "токен задан" : "токен не задан",
  });

  if (settings.crashAiEnabled && settings.crashAiApiKeySet) {
    rows.push({
      key: "crash_ai",
      label: "AI-анализ крашей",
      tone: "ok",
      value: settings.crashAiModel ? `включён · ${settings.crashAiModel}` : "включён",
    });
  } else if (settings.crashAiEnabled) {
    rows.push({
      key: "crash_ai",
      label: "AI-анализ крашей",
      tone: "bad",
      value: "включён, но API-ключ не задан",
    });
  } else {
    rows.push({
      key: "crash_ai",
      label: "AI-анализ крашей",
      tone: "neutral",
      value: "выключен",
    });
  }

  rows.push({
    key: "github",
    label: "GitHub-токен",
    tone: settings.githubTokenSet ? "ok" : "warn",
    value: settings.githubTokenSet ? "задан" : "не задан",
  });

  return rows;
}
