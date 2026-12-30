// Общие секции дашборда для десктопа и мобильного обзора.
//
// Один компонент — одни данные и один порядок фактов в обоих шеллах:
// карточку на десктопе рисует kit SectionCard, на мобильном — m-section-card.
// Ссылки приходят через DashboardNavContext, чтобы секции не знали о роутере
// и вкладках мобильного шелла.

import type { ReactNode } from "react";
import { Fragment, useMemo, useState } from "react";
import { IconChevronRight, IconSync } from "../ui/icons";
import { SectionCard } from "../ui/kit";
import { McText } from "../ui/McText";
import { OnlineChart } from "../ui/OnlineChart";
import { eventTypeMeta } from "../ui/eventTypes";
import { formatDateTime } from "../format";
import { LogDetailsModal } from "../views/LogDetails";
import type { AsyncDataState } from "../ui/useAsyncData";
import {
  EVENT_COUNTERS,
  describeBackup,
  freshnessMeta,
  integrationRows,
  msptTone,
  summarizeEvents,
  summarizeTelemetry,
  tpsTone,
  type DashboardTone,
  type EventsSummary,
  type IntegrationItem,
  type MetricAverages,
  type TelemetrySummary,
} from "./model";
import { useDashboardLink } from "./nav";
import type { DashboardData } from "./useDashboardData";
import "./dashboard.css";

export type DashboardSectionProps = {
  data: DashboardData;
  /** Текущее время для относительных подписей (тик useNow). */
  now?: number;
  mobile?: boolean;
};

function cardClass(...names: (string | false | undefined)[]): string {
  return names.filter(Boolean).join(" ");
}

interface DashCardProps {
  mobile?: boolean;
  title: ReactNode;
  subtitle?: ReactNode;
  actions?: ReactNode;
  error?: ReactNode;
  loading?: boolean;
  children?: ReactNode;
}

/** Карточка секции: kit-card на десктопе, m-section-card на мобильном. */
export function DashCard({ mobile, title, subtitle, actions, error, loading, children }: DashCardProps) {
  if (mobile) {
    return (
      <section className="m-section-card dash-card">
        <div className="m-section-head dash-card-head">
          <div>
            <h2>{title}</h2>
            {subtitle && <span className="dash-card-sub">{subtitle}</span>}
          </div>
          {actions && <div className="dash-card-actions">{actions}</div>}
        </div>
        {error && <div className="dash-error" role="alert">{error}</div>}
        {loading && !error && (
          <p className="muted dash-loading"><span className="spinner" /> Загрузка…</p>
        )}
        {!loading && children}
      </section>
    );
  }
  return (
    <SectionCard title={title} subtitle={subtitle} actions={actions} error={error} loading={loading}>
      {children}
    </SectionCard>
  );
}

export function TonePill({ tone, label }: { tone: DashboardTone; label: string }) {
  return (
    <span className={`dash-pill dash-pill--${tone}`}>
      <span className="dash-pill-dot" aria-hidden="true" />
      {label}
    </span>
  );
}

function fmt1(value: number | null | undefined): string {
  return value == null ? "—" : value.toFixed(1);
}

interface StatTileProps {
  value: ReactNode;
  label: ReactNode;
  hint?: ReactNode;
  tone?: DashboardTone;
  hero?: boolean;
  /** Куда ведёт плитка; без него плитка — просто число. */
  to?: string;
}

function StatTile({ value, label, hint, tone = "neutral", hero, to }: StatTileProps) {
  const link = useDashboardLink();
  const className = cardClass(
    "dash-stat",
    hero && "dash-stat--hero",
    tone !== "neutral" && `dash-stat--${tone}`,
    to && "dash-stat--link",
  );
  const inner = (
    <>
      <span className="dash-stat-value">{value}</span>
      <span className="dash-stat-label">{label}</span>
      {hint != null && <span className="dash-stat-hint">{hint}</span>}
    </>
  );
  return to ? link(to, inner, className) : <div className={className}>{inner}</div>;
}

function LinkRow({ to, children }: { to?: string; children: ReactNode }) {
  const link = useDashboardLink();
  if (!to) return <div className="dash-row">{children}</div>;
  return link(to, children, "dash-row dash-row--link");
}

function RowValue({ children, chevron = true }: { children: ReactNode; chevron?: boolean }) {
  return (
    <span className="dash-row-value">
      {children}
      {chevron && <IconChevronRight size={14} />}
    </span>
  );
}

function PerformanceTile({ label, metric, toneFor }: {
  label: string;
  metric: MetricAverages;
  toneFor: (value: number | null) => DashboardTone;
}) {
  return (
    <div className="dash-stat dash-performance">
      <span className="dash-stat-label">{label}</span>
      <div className="dash-performance-values">
        {([["сейчас", metric.now], ["5 мин", metric.avg5], ["10 мин", metric.avg10]] as const).map(([period, value]) => (
          <span key={period} className={`dash-performance-cell dash-stat--${toneFor(value)}`}>
            <strong className="dash-stat-value">{fmt1(value)}</strong>
            <small>{period}</small>
          </span>
        ))}
      </div>
    </div>
  );
}

// ─── Панель обновления ─────────────────────────────────────────

export function DashboardToolbar({ data, mobile }: { data: DashboardData; mobile?: boolean }) {
  return (
    <div className={cardClass("dash-toolbar", mobile && "dash-toolbar--mobile")}>
      <span className="dash-toolbar-meta">Автообновление каждые 30 секунд</span>
      <button
        type="button"
        className={mobile ? "dash-refresh" : "kit-button dash-refresh"}
        onClick={data.reloadAll}
        disabled={data.refreshing}
      >
        <IconSync size={14} className={data.refreshing ? "spin" : ""} />
        {data.refreshing ? "Обновление…" : "Обновить всё"}
      </button>
    </div>
  );
}

// ─── Сервер ────────────────────────────────────────────────────

function ServerBody({ summary, samples, now, mobile }: { summary: TelemetrySummary; samples: Parameters<typeof OnlineChart>[0]["samples"]; now: number; mobile?: boolean }) {
  const { latest, tps, mspt } = summary;
  return (
    <>
      <div className="dash-server-metrics">
        <div className="dash-stat dash-stat--hero dash-online">
          <div className="dash-online-main">
            <span className="dash-stat-value">{latest?.onlineCount ?? "—"}</span>
            <span className="dash-stat-label">{mobile ? "Онлайн сейчас" : "Онлайн"}</span>
          </div>
          <div className="dash-online-kpis">
            <span><strong>{summary.peakOnline24h ?? "—"}</strong><small>пик за сутки</small></span>
            <span><strong>{fmt1(summary.averageOnline24h)}</strong><small>в среднем</small></span>
          </div>
          <div className="dash-online-players" aria-label="Игроки онлайн">
            {summary.playersOnline.length > 0
              ? summary.playersOnline.map((player) => <McText key={player} text={player} />)
              : <span className="dash-stat-hint">{latest ? "Сейчас на сервере никого нет" : "Нет данных об игроках"}</span>}
          </div>
        </div>
        <div className="dash-server-performance">
          <PerformanceTile label="TPS" metric={tps} toneFor={tpsTone} />
          <PerformanceTile label={mobile ? "MSPT · мс" : "MSPT"} metric={mspt} toneFor={msptTone} />
        </div>
      </div>
      <div className="dash-block">
        <h3 className="dash-subhead">Онлайн и MSPT за {mobile ? "3 часа" : "24 часа"}</h3>
        <OnlineChart samples={samples} hours={mobile ? 3 : 24} now={now} />
      </div>
    </>
  );
}

export function ServerSection({ data, now = Date.now(), mobile }: DashboardSectionProps) {
  const telemetry = data.telemetry;
  const samples = useMemo(
    () => (Array.isArray(telemetry.data?.samples) ? telemetry.data!.samples : []),
    [telemetry.data],
  );
  const summary = useMemo(() => summarizeTelemetry(telemetry.data, now), [telemetry.data, now]);
  const fresh = freshnessMeta(summary.freshness, summary.ageSecs);

  return (
    <DashCard
      mobile={mobile}
      title="Сервер"
      subtitle={summary.latest ? `Последний замер: ${formatDateTime(summary.latest.recordedAt)}` : "Замеров пока не было"}
      actions={<TonePill tone={fresh.tone} label={fresh.label} />}
      loading={telemetry.loading}
      error={telemetry.error}
    >
      <ServerBody summary={summary} samples={samples} now={now} mobile={mobile} />
    </DashCard>
  );
}

// ─── События за 24 часа ────────────────────────────────────────

function IncidentList({ summary }: { summary: EventsSummary }) {
  const [selectedId, setSelectedId] = useState<number | null>(null);
  if (summary.incidents.length === 0) {
    return (
      <p className="dash-empty">
        {summary.counts.server_crash == null && summary.counts.client_crash == null
          ? "Журнал недоступен"
          : summary.logsTruncated
            ? "В последних 500 записях инцидентов нет; более старые записи не загружены"
            : "За последние 30 дней инцидентов не было"}
      </p>
    );
  }
  return (
    <>
      <div className="dash-incidents">
      {summary.incidents.map((entry) => {
        const meta = eventTypeMeta(entry.eventType);
        const className = `dash-incident dash-incident--${meta.state}`;
        const inner = (
          <>
            <span className="dash-incident-type">{meta.label}</span>
            <span className="dash-incident-time">{formatDateTime(entry.recordedAt, { day: "2-digit", month: "short" })}</span>
            <span className="dash-incident-summary">
              {entry.username && <><McText text={entry.username} /> · </>}
              <McText text={entry.summary} />
            </span>
          </>
        );
        return <button key={entry.id} type="button" className={className} onClick={() => setSelectedId(entry.id)}>{inner}</button>;
      })}
      </div>
      {selectedId !== null && <LogDetailsModal logId={selectedId} onClose={() => setSelectedId(null)} />}
    </>
  );
}

function EventsBody({ summary, mobile }: { summary: EventsSummary; mobile?: boolean }) {
  const link = useDashboardLink();
  return (
    <>
      <div className="dash-counters">
        {EVENT_COUNTERS.map((meta) => {
          const count = summary.counts[meta.key];
          const tone = meta.tone(count);
          const className = cardClass(
            "dash-counter",
            tone !== "neutral" && `dash-counter--${tone}`,
            "dash-counter--link",
          );
          return <Fragment key={meta.key}>{link(
            `/events?type=${meta.key}`,
            (
              <>
                <span className="dash-counter-value">{count ?? "—"}{count !== null && summary.countsIncomplete && meta.key !== "join" && meta.key !== "quit" ? "+" : ""}</span>
                <span className="dash-counter-label">{meta.label}</span>
              </>
            ),
            className,
          )}</Fragment>;
        })}
      </div>
      {summary.countsIncomplete && <p className="dash-note">Журнал ограничен 500 записями: счётчики инцидентов с «+» показывают минимум за сутки, не полный итог.</p>}
      <div className="dash-block">
        <h3 className="dash-subhead">Последние инциденты</h3>
        <IncidentList summary={summary} />
      </div>
      <div className="dash-card-foot">
        {link("/events", mobile ? "Весь журнал →" : "весь журнал событий →", mobile ? "m-text-link" : "kit-card-link")}
      </div>
    </>
  );
}

export function EventsSection({ data, now = Date.now(), mobile }: DashboardSectionProps) {
  const logs = Array.isArray(data.logs.data?.logs) ? data.logs.data!.logs : null;
  const summary = useMemo(
    () => summarizeEvents(data.telemetry.data, logs, now),
    [data.telemetry.data, logs, now],
  );
  const errors = [
    data.logs.error && `Журнал: ${data.logs.error}`,
    data.telemetry.error && `Телеметрия: ${data.telemetry.error}`,
  ].filter(Boolean);
  return (
    <DashCard
      mobile={mobile}
      title="События за 24 часа"
      subtitle="Входы, выходы, краши и сторонние моды"
      loading={data.logs.loading && data.telemetry.loading}
      error={errors.length > 0 ? errors.join(" · ") : null}
    >
      <EventsBody summary={summary} mobile={mobile} />
    </DashCard>
  );
}

// ─── Аккаунты ──────────────────────────────────────────────────

export function AccountsSection({ data, now = Date.now(), mobile }: DashboardSectionProps) {
  const link = useDashboardLink();
  const accounts = data.accounts;
  const page = accounts.data;
  const telemetrySummary = useMemo(
    () => summarizeTelemetry(data.telemetry.data, now),
    [data.telemetry.data, now],
  );
  const seen = telemetrySummary.playersSeen24h;
  const total = page?.totalAccounts ?? null;

  return (
    <DashCard
      mobile={mobile}
      title="Аккаунты"
      subtitle="Сводка по базе игроков"
      actions={link("/accounts?sort=username&dir=asc", mobile ? "Все аккаунты →" : "все аккаунты →", mobile ? "m-text-link" : "kit-card-link")}
      loading={accounts.loading}
      error={accounts.error}
    >
      <div className="dash-stats dash-stats--4">
        <StatTile
          to="/accounts?sort=username&dir=asc"
          label="Аккаунтов"
          value={total ?? "—"}
          hint={page ? `${page.adminCount} админов` : undefined}
        />
        <StatTile
          to="/accounts?telegram=linked"
          label="С Telegram"
          value={page?.telegramCount ?? "—"}
          hint={total != null ? `из ${total}` : undefined}
        />
        <StatTile
          to="/accounts?status=banned"
          label="Забанено"
          value={page?.bannedCount ?? "—"}
          tone={(page?.bannedCount ?? 0) > 0 ? "bad" : "neutral"}
        />
        <StatTile
          to="/accounts?sort=lastJoined&dir=desc"
          label="Игроков за 24 ч"
          value={data.telemetry.error ? "—" : seen ?? "—"}
          tone={seen != null && seen > 0 ? "ok" : "neutral"}
          hint="заходили на сервер"
        />
      </div>
    </DashCard>
  );
}

// ─── Каналы апдейтера ─────────────────────────────────────────

function sourceError(state: AsyncDataState<unknown>): boolean {
  return Boolean(state.error) && !state.data;
}

export function PlatformSection({ data, mobile }: DashboardSectionProps) {
  const link = useDashboardLink();
  const channels = Array.isArray(data.channels.data) ? data.channels.data : null;
  return (
    <DashCard
      mobile={mobile}
      title="Каналы апдейтера"
      subtitle="Какие теги сейчас раздаёт beta и stable"
      actions={link("/releases", mobile ? "Релизы →" : "к релизам →", mobile ? "m-text-link" : "kit-card-link")}
      loading={data.channels.loading}
      error={data.channels.error}
    >
      <div className="dash-rows">
        {(["beta", "stable"] as const).map((name) => (
          <LinkRow key={name} to="/releases">
            <span className="dash-row-label">Канал {name}</span>
            <RowValue>
              <span className="dash-mono">{channels
                ? channels.find((channel) => channel.channel === name)?.tag ?? "не настроен"
                : sourceError(data.channels) ? "недоступен · проверьте GitHub-токен" : "…"}</span>
            </RowValue>
          </LinkRow>
        ))}
      </div>
    </DashCard>
  );
}

// ─── Интеграции и сервисы ──────────────────────────────────────

function IntegrationRow({ item, backup }: { item: IntegrationItem; backup?: ReturnType<typeof describeBackup> }) {
  if (backup) return (
    <div className="dash-row dash-row--backup">
      <span className="dash-row-label">{item.label}</span>
      <TonePill tone={backup.tone} label={backup.label} />
      {backup.detail && <span className="dash-backup-detail">{backup.detail}</span>}
    </div>
  );
  return (
    <div className="dash-row">
      <span className="dash-row-label">{item.label}</span>
      <span className="dash-row-value">
        <TonePill tone={item.tone} label={item.value} />
      </span>
    </div>
  );
}

export function IntegrationsSection({ data, mobile }: DashboardSectionProps) {
  const link = useDashboardLink();
  const settings = data.settings.data;
  const rows = useMemo(
    () => integrationRows(settings, data.backup.data, data.backup.error),
    [settings, data.backup.data, data.backup.error],
  );
  const backup = data.backup.error
    ? { tone: "bad" as const, label: "статус недоступен", detail: data.backup.error, value: "статус недоступен" }
    : data.backup.loading
      ? { tone: "neutral" as const, label: "загрузка…", detail: null, value: "загрузка…" }
      : describeBackup(data.backup.data);
  const error = data.settings.error;
  const loading = data.settings.loading && data.backup.loading;

  return (
    <DashCard
      mobile={mobile}
      title="Интеграции и сервисы"
      subtitle="Бэкапы, Telegram, SFTP и AI — настройка в разделе «Настройки»"
      actions={link("/settings", mobile ? "Настройки →" : "к настройкам →", mobile ? "m-text-link" : "kit-card-link")}
      loading={loading}
      error={error}
    >
      <div className="dash-rows">
        {rows.map((item) => (
          <IntegrationRow key={item.key} item={item} backup={item.key === "backup" ? backup : undefined} />
        ))}
      </div>
    </DashCard>
  );
}
