// DashboardView — дашборд admin-v2: четыре секции на реальных данных api.ts.
// Загрузка унифицирована на useAsyncData (ui/useAsyncData.ts): телеметрия
// и журнал опрашиваются каждые 30 с (с паузой на скрытой вкладке), остальное
// грузится один раз. Ошибка отдельной секции показывается внутри её карточки
// и не валит остальные.

import { Link } from "react-router-dom";
import { MaintenanceCard } from "../ui/MaintenanceCard";
import { api } from "../api";
import type { ServerTelemetry } from "../types";
import { LogTable, Metric, SectionCard } from "../ui/kit";
import type { LogRow, MetricState } from "../ui/kit";
import { formatDateTime, formatSize } from "../format";
import { OnlineChart, MSPT_BAD, MSPT_WARN } from "../ui/OnlineChart";
import { eventTypeMeta } from "../ui/eventTypes";
import { useAsyncData } from "../ui/useAsyncData";
import type { AsyncDataState } from "../ui/useAsyncData";
import { McText } from "../ui/McText";

const WINDOW_HOURS = 24;
const HOUR_MS = 3_600_000;

// Живые данные (телеметрия, журнал событий) опрашиваем так же часто,
// как журнал в разделе «События сервера».
const POLL_MS = 30_000;

// Фетчеры уровня модуля: useAsyncData подписан на смену ссылки на fetcher,
// поэтому новое замыкание на каждый рендер запускало бы бесконечную
// перезагрузку. Ссылки модуля стабильны.
const fetchTelemetry = () => api.getServerTelemetry();
const fetchServerLogs = () => api.getServerLogs();
const fetchAccounts = () => api.listAccounts();
const fetchBuilds = () => api.listBuilds();
const fetchChannels = () => api.getLauncherChannels();
const fetchReleases = () => api.getReleases();
const fetchBackup = () => api.getBackupStatus();
const fetchSettings = () => api.getSettings();

function msptState(mspt: number): MetricState {
  if (mspt <= MSPT_WARN) return "ok";
  if (mspt <= MSPT_BAD) return "warn";
  return "bad";
}

function averageHint(avg5: number | null, avg10: number | null) {
  if (avg5 == null && avg10 == null) return null;
  return (
    <span className="kit-metric-averages">
      Среднее за 5 мин: {avg5?.toFixed(1) ?? "—"} · за 10 мин: {avg10?.toFixed(1) ?? "—"}
    </span>
  );
}

function StatusLine({ label, ok, value }: { label: string; ok: boolean; value?: string }) {
  return (
    <div className={`kit-status ${ok ? "kit-status--ok" : "kit-status--bad"}`}>
      <span className="kit-status-dot" aria-hidden="true" />
      <span>{label}</span>
      {value && <span className="kit-status-value">{value}</span>}
    </div>
  );
}

export function DashboardView() {
  // Телеметрия общая для всего дерева: секции «Сервер» и «Игроки и события»
  // раньше тянули по своей копии каждого запроса. Один запрос — два потребителя.
  const telemetry = useAsyncData(fetchTelemetry, { pollMs: POLL_MS });

  return (
    <div className="kit-dashboard">
      <ServerSection telemetry={telemetry} />
      <div className="kit-dashboard-main">
        <PlayersSection telemetry={telemetry} />
        <div className="kit-dashboard-side">
          <BuildsSection />
          <MaintenanceCard />
        </div>
      </div>
      <InfraSection />
    </div>
  );
}

function ServerSection({ telemetry }: { telemetry: AsyncDataState<ServerTelemetry> }) {
  const rawSamples = telemetry.data?.samples;
  const samples = Array.isArray(rawSamples) ? rawSamples : [];
  const latest = samples.length > 0 ? samples[samples.length - 1] : null;
  const averageOnline = telemetry.data?.averageOnline;

  const avg = (field: "tps" | "mspt", count: number) => {
    const slice = samples.slice(-count);
    return slice.length > 0 ? slice.reduce((sum, sample) => sum + sample[field], 0) / slice.length : null;
  };
  const tps5 = avg("tps", 20);
  const tps10 = avg("tps", 40);
  const mspt5 = avg("mspt", 20);
  const mspt10 = avg("mspt", 40);

  return (
    <SectionCard
      title="Сервер"
      subtitle={latest ? `Последний замер: ${formatDateTime(latest.recordedAt)}` : undefined}
      loading={telemetry.loading}
      error={telemetry.error}
    >
      <div className="kit-metric-strip">
        <Metric
          value={latest?.onlineCount ?? "—"}
          label="Онлайн"
          hero
          hint={latest && (
            <span className="kit-online-details">
              {averageOnline != null && <span>В среднем за сутки: {averageOnline.toFixed(1)}</span>}
              {latest.players.length > 0 && (
                /* Ники из телеметрии — контент игрока: эмодзи через McText. */
                <span className="kit-online-players-list">{latest.players.map((player) => <McText key={player} text={player} />)}</span>
              )}
            </span>
          )}
        />
        <Metric
          value={latest ? latest.tps.toFixed(1) : "—"}
          label="TPS"
          hint={averageHint(tps5, tps10)}
          state={latest && latest.tps >= 19 ? "ok" : "warn"}
        />
        <Metric
          value={latest ? latest.mspt.toFixed(1) : "—"}
          label="MSPT"
          hint={averageHint(mspt5, mspt10)}
          state={latest ? msptState(latest.mspt) : "neutral"}
        />
      </div>
      <div className="kit-dashboard-block">
        <h3 className="kit-card-title">Онлайн и MSPT за 24 часа</h3>
        <OnlineChart samples={samples} hours={WINDOW_HOURS} />
      </div>
    </SectionCard>
  );
}

function PlayersSection({ telemetry }: { telemetry: AsyncDataState<ServerTelemetry> }) {
  const logs = useAsyncData(fetchServerLogs, { pollMs: POLL_MS });
  const accounts = useAsyncData(fetchAccounts);

  const rows: LogRow[] = (logs.data?.logs ?? []).slice(0, 10).map((entry) => {
    const meta = eventTypeMeta(entry.eventType);
    return { time: entry.recordedAt, type: meta.label, state: meta.state, player: entry.username, summary: entry.summary };
  });

  const list = Array.isArray(accounts.data) ? accounts.data : [];
  const dayAgo = Date.now() - WINDOW_HOURS * HOUR_MS;
  const seenToday = new Set(
    (Array.isArray(telemetry.data?.events) ? telemetry.data.events : [])
      .filter((event) => Date.parse(event.recordedAt) >= dayAgo)
      .map((event) => event.username),
  ).size;

  return (
    <SectionCard
      title="Игроки и события"
      subtitle="Последние события сервера и сводка аккаунтов"
      loading={logs.loading}
      error={logs.error}
      actions={<Link className="kit-card-link" to="/events">весь журнал →</Link>}
    >
      <div className="kit-metric-strip kit-metric-strip--4">
        <Metric value={accounts.error ? "—" : list.length} label="Аккаунтов" state="neutral" />
        <Metric value={accounts.error ? "—" : list.filter((account) => account.telegramLinked).length} label="С Telegram" />
        <Metric value={accounts.error ? "—" : list.filter((account) => account.banned).length} label="Забанено" state="neutral" />
        <Metric value={telemetry.error ? "—" : seenToday} label="Игроков за 24 ч" state="ok" />
      </div>
      {accounts.error && <div className="kit-card-error">Аккаунты: {accounts.error}</div>}
      {telemetry.error && <div className="kit-card-error">Телеметрия: {telemetry.error}</div>}
      <div className="kit-dashboard-block">
        <h3 className="kit-subhead">Последние события</h3>
        <div className="kit-dashboard-table">
          <LogTable rows={rows} />
        </div>
      </div>
    </SectionCard>
  );
}

function BuildsSection() {
  const builds = useAsyncData(fetchBuilds);
  const channels = useAsyncData(fetchChannels);
  const releases = useAsyncData(fetchReleases);

  const list = Array.isArray(builds.data) ? builds.data : [];
  const channelList = Array.isArray(channels.data) ? channels.data : [];
  const latestRelease = releases.data?.[0] ?? null;

  return (
    <SectionCard
      title="Сборки и релизы"
      subtitle={latestRelease ? `Последний релиз: ${latestRelease.tag}${latestRelease.prerelease ? " (pre-release)" : ""}` : undefined}
      loading={builds.loading}
      error={builds.error}
    >
      <div className="kit-dashboard-block">
        <h3 className="kit-subhead">Сборки</h3>
        <div className="kit-build-list">
          {list.map((build) => (
            <div key={build.id} className={`kit-build-row${build.isActive ? " kit-build-row--active" : ""}`}>
              <span className="kit-build-name">
                {build.name}
                {build.isActive ? " · активная" : ""}
              </span>
              <span className="kit-build-meta">
                {build.mcVersion} · {build.loaderKind} {build.loaderVersion}
              </span>
            </div>
          ))}
          {!builds.loading && !builds.error && list.length === 0 && <div className="kit-card-empty">Сборок нет</div>}
        </div>
      </div>
      <div className="kit-dashboard-block">
        <h3 className="kit-subhead">Каналы апдейтера</h3>
        <div className="kit-channels">
          {channelList.map((channel) => (
            <div key={channel.channel} className="kit-channel">
              <span className="kit-channel-name">Канал {channel.channel}</span>
              <span className="kit-channel-tag">{channel.tag ?? "не настроен"}</span>
            </div>
          ))}
          {!channels.loading && !channels.error && channelList.length === 0 && (
            <div className="kit-card-empty">Каналы апдейтера не настроены</div>
          )}
        </div>
      </div>
      {channels.error && <div className="kit-card-error">Каналы: {channels.error}</div>}
      {releases.error && <div className="kit-card-error">Релизы: {releases.error}</div>}
    </SectionCard>
  );
}

function InfraSection() {
  const backup = useAsyncData(fetchBackup);
  const settings = useAsyncData(fetchSettings);

  const state = backup.data?.state ?? backup.data?.status ?? null;
  const finishedAt = backup.data?.finishedAt ?? backup.data?.lastRunAt ?? null;
  const size = backup.data?.lastSizeBytes;

  return (
    <SectionCard title="Инфраструктура" subtitle="Бэкапы, SFTP и сервисы платформы" loading={backup.loading && settings.loading} error={backup.error}>
      <div className="kit-infra-list">
        <div className="kit-infra-row">
          <span>Последний бэкап</span>
          <span className="kit-infra-value">
            {finishedAt ? formatDateTime(finishedAt) : "—"}
            {size != null ? ` · ${formatSize(size)}` : ""}
          </span>
        </div>
        <div className="kit-infra-row">
          <span>Статус бэкапа</span>
          <StatusLine
            label={state ?? "неизвестно"}
            ok={state === "success" || state === "idle"}
          />
        </div>
        {settings.error ? (
          <div className="kit-card-error">Настройки: {settings.error}</div>
        ) : settings.data ? (
          <>
            <div className="kit-infra-row">
              <span>SFTP</span>
              <StatusLine
                label={settings.data.sftpHost ? "настроен" : "не настроен"}
                ok={Boolean(settings.data.sftpHost)}
                value={settings.data.sftpHost}
              />
            </div>
            <div className="kit-infra-row">
              <span>Telegram-бот</span>
              <StatusLine label={settings.data.telegramTokenSet ? "токен задан" : "токен не задан"} ok={settings.data.telegramTokenSet} />
            </div>
            <div className="kit-infra-row">
              <span>Crash-AI</span>
              <StatusLine
                label={settings.data.crashAiEnabled ? "включён" : "выключен"}
                ok={Boolean(settings.data.crashAiEnabled)}
                value={settings.data.crashAiModel}
              />
            </div>
            <div className="kit-infra-row">
              <span>Очистка чужих модов</span>
              <span className="muted">по игрокам — в разделе античита</span>
            </div>
          </>
        ) : null}
      </div>
    </SectionCard>
  );
}