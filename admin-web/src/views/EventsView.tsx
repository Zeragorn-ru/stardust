// EventsView — единый журнал событий сервера (объединение старого «Логов»
// и нового «Журнала»).
//
// От нового журнала: фильтры (тип/игрок/период, клиентские — API умеет
// только «срез 30 дней», лимит 500) и компактная таблица с AI-бейджами.
// От старых «Логов»: клик по строке открывает детали события (AI-разбор,
// связанные файлы, разрешение сторонних модов), автообновление раз в 30 с
// с остановкой на скрытой вкладке, кнопка «Обновить», deep-link ?type=.
//
// AI-анализ крашей: в сводках (ServerLogSummary) aiStatus нет — он есть
// только в полной записи (getServerLog). Поэтому для краш-записей
// докачиваем детали и держим статус/вердикт в карте по id.

import { useCallback, useEffect, useMemo, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { api } from "../api";
import type { CrashAiAnalysis } from "../types";
import { LogTable, SectionCard, Segmented, Select } from "../ui/kit";
import type { LogRow } from "../ui/kit";
import { IconSync } from "../ui/icons";
import { useAsyncData } from "../ui/useAsyncData";
import { eventTypeMeta } from "../ui/eventTypes";
import { LogDetailsModal } from "./LogDetails";

type EventTypeFilter = "all" | "join" | "quit" | "client_crash" | "server_crash" | "external_mods";
type TimeFilter = "24h" | "7d" | "30d" | "all";

const HOUR_MS = 3_600_000;
const DAY_MS = 24 * HOUR_MS;
const REFRESH_MS = 30_000;

// Фетчер уровня модуля: useAsyncData подписан на смену его ссылки,
// новое замыкание на каждый рендер перезапускало бы загрузку по кругу.
const fetchServerLogs = () => api.getServerLogs();

const TIME_OPTIONS: { value: TimeFilter; label: string; hint?: string }[] = [
  { value: "24h", label: "24 часа" },
  { value: "7d", label: "7 дней" },
  { value: "30d", label: "30 дней" },
  { value: "all", label: "Всё", hint: "API отдаёт максимум 30 дней сводок" },
];

const EVENT_TYPE_OPTIONS: { value: EventTypeFilter; label: string }[] = [
  { value: "all", label: "Все события" },
  { value: "join", label: "Входы" },
  { value: "quit", label: "Выходы" },
  { value: "client_crash", label: "Крахи клиента" },
  { value: "server_crash", label: "Крахи сервера" },
  { value: "external_mods", label: "Чужие моды" },
];

function isCrash(eventType: string): boolean {
  return eventType === "client_crash" || eventType === "server_crash";
}

/** Бейдж AI-статуса краша в ячейке «Событие». */
function AiBadge({ status }: { status: "pending" | "done" | "failed" | "none" }) {
  switch (status) {
    case "done":
      return <span className="kit-badge kit-badge--ok">AI: есть вердикт</span>;
    case "failed":
      return <span className="kit-badge kit-badge--bad">AI: ошибка анализа</span>;
    case "pending":
      return <span className="kit-badge">AI: анализируется</span>;
    default:
      return <span className="kit-badge">AI: нет анализа</span>;
  }
}

interface CrashInfo {
  status: "pending" | "done" | "failed" | "none";
  analysis?: CrashAiAnalysis;
}

export function EventsView() {
  // Журнал грузит общий хук useAsyncData: опрос раз в 30 с с паузой на
  // скрытой вкладке, защита от наложения запросов и немедленный догруз
  // при возврате на вкладку. Раньше вся эта логика была заинлайнена здесь.
  const { data, loading, refreshing, error, reload } = useAsyncData(fetchServerLogs, { pollMs: REFRESH_MS });
  const logs = data?.logs ?? null;
  const averageOnline = data?.averageOnline ?? null;

  const [timeFilter, setTimeFilter] = useState<TimeFilter>("7d");
  const [playerFilter, setPlayerFilter] = useState("");

  // Deep-link ?type=external_mods (сюда ведёт ссылка из «Внешних модов»):
  // фильтр живёт в query, ссылкой можно поделиться.
  const [searchParams, setSearchParams] = useSearchParams();
  const typeFilter = parseTypeFilter(searchParams.get("type"));

  const setTypeFilter = useCallback(
    (value: EventTypeFilter) => {
      setSearchParams((params) => {
        if (value === "all") params.delete("type");
        else params.set("type", value);
        return params;
      });
    },
    [setSearchParams],
  );

  // AI-статусы крашей: id записи → статус/вердикт. Грузятся после основного
  // списка, только для краш-записей.
  const [crashInfo, setCrashInfo] = useState<Record<number, CrashInfo>>({});
  const [analyzing, setAnalyzing] = useState<Record<number, boolean>>({});
  const [analyzeError, setAnalyzeError] = useState<string | null>(null);

  useEffect(() => {
    if (!logs) return;
    let alive = true;
    const crashes = logs.filter((entry) => isCrash(entry.eventType));
    Promise.all(
      crashes.map(async (entry) => {
        try {
          const details = await api.getServerLog(entry.id);
          const status = details.aiStatus === "pending" || details.aiStatus === "done" || details.aiStatus === "failed" ? details.aiStatus : "none";
          return [entry.id, { status, analysis: details.aiAnalysis } as CrashInfo] as const;
        } catch {
          return [entry.id, { status: "none" } as CrashInfo] as const;
        }
      }),
    ).then((pairs) => {
      if (!alive) return;
      setCrashInfo(Object.fromEntries(pairs));
    });
    return () => {
      alive = false;
    };
  }, [logs]);

  const filtered = useMemo(() => {
    const list = logs ?? [];
    const since = timeFilter === "all" ? 0 : Date.now() - (timeFilter === "24h" ? DAY_MS : timeFilter === "7d" ? 7 * DAY_MS : 30 * DAY_MS);
    const player = playerFilter.trim().toLowerCase();
    return list.filter((entry) => {
      if (typeFilter !== "all" && entry.eventType !== typeFilter) return false;
      if (Date.parse(entry.recordedAt) < since) return false;
      if (player && !(entry.username ?? "").toLowerCase().includes(player)) return false;
      return true;
    });
  }, [logs, typeFilter, timeFilter, playerFilter]);

  const analyze = useCallback(
    async (id: number) => {
      setAnalyzing((state) => ({ ...state, [id]: true }));
      setAnalyzeError(null);
      try {
        const analysis = await api.analyzeServerLog(id);
        setCrashInfo((state) => ({
          ...state,
          [id]: { status: analysis.error ? "failed" : "done", analysis },
        }));
      } catch (cause: unknown) {
        const message = cause instanceof Error ? cause.message : "Не удалось выполнить анализ";
        setAnalyzeError(`Крах #${id}: ${message}`);
        setCrashInfo((state) => ({ ...state, [id]: { status: "failed", analysis: state[id]?.analysis } }));
      } finally {
        setAnalyzing((state) => ({ ...state, [id]: false }));
      }
    },
    [],
  );

  // Детали события: клик по строке таблицы открывает модалку (AI-разбор,
  // файлы краша, разрешение сторонних модов).
  const [selectedId, setSelectedId] = useState<number | null>(null);

  const rows: LogRow[] = filtered.map((entry) => {
    const meta = eventTypeMeta(entry.eventType);
    const info = isCrash(entry.eventType) ? crashInfo[entry.id] : undefined;
    const summary = (
      <>
        {entry.summary}
        {info && <span className="kit-logtable-badge"> <AiBadge status={info.status} /></span>}
      </>
    );
    return { id: entry.id, time: entry.recordedAt, type: meta.label, state: meta.state, player: entry.username, summary };
  });

  return (
    <div className="kit-events">
      {typeof averageOnline === "number" && (
        <div className="kit-events--average">
          <span className="kit-events-average-value">{averageOnline.toFixed(1)}</span>
          <span className="muted">средний онлайн за всё время</span>
        </div>
      )}
      <SectionCard
        title="События сервера"
        subtitle={logs ? `Записей за 30 дней: ${logs.length} · показано: ${filtered.length}` : undefined}
        loading={loading}
        error={Boolean(error) && !logs ? error : null}
        actions={
          <button type="button" className="kit-button" onClick={reload} disabled={loading || refreshing}>
            <IconSync size={14} className={refreshing ? "spin" : ""} />
            {refreshing ? "Обновление…" : "Обновить"}
          </button>
        }
      >
        <div className="kit-events-filters">
          <Select<EventTypeFilter>
            value={typeFilter}
            onChange={setTypeFilter}
            options={EVENT_TYPE_OPTIONS}
            ariaLabel="Тип события"
            label="Тип события"
          />
          <label className="kit-input">
            <span className="kit-input-label">Игрок</span>
            <input
              type="text"
              value={playerFilter}
              placeholder="ник или часть ника"
              onChange={(event) => setPlayerFilter(event.target.value)}
            />
          </label>
          <div className="kit-input">
            <span className="kit-input-label">Период</span>
            <Segmented<TimeFilter> value={timeFilter} onChange={setTimeFilter} options={TIME_OPTIONS} ariaLabel="Период" />
          </div>
        </div>
        {/* Фоновое обновление не удалось: показываем причину, не убирая список. */}
        {error && logs && <div className="kit-card-error">Не удалось обновить журнал: {error}</div>}
        {analyzeError && <div className="kit-card-error">{analyzeError}</div>}
        <LogTable
          rows={rows}
          onRowClick={(row) => {
            if (typeof row.id === "number") setSelectedId(row.id);
          }}
          renderActions={(row) => {
            const entry = filtered.find((item) => item.id === row.id);
            if (!entry || !isCrash(entry.eventType)) return null;
            const info = crashInfo[entry.id];
            if (info?.status === "done") return <span className="kit-muted-note">вердикт получен</span>;
            if (info?.status === "pending") return <span className="kit-muted-note">анализ идёт</span>;
            return (
              <button
                type="button"
                className="kit-button"
                disabled={Boolean(analyzing[entry.id])}
                onClick={(event) => {
                  event.stopPropagation();
                  void analyze(entry.id);
                }}
                title={info?.status === "failed" ? "Повторить AI-анализ краша" : "Разобрать краш через AI"}
              >
                {analyzing[entry.id] ? "Анализ…" : info?.status === "failed" ? "Повторить AI" : "Разобрать AI"}
              </button>
            );
          }}
        />
      </SectionCard>
      {selectedId !== null && <LogDetailsModal logId={selectedId} onClose={() => setSelectedId(null)} />}
    </div>
  );
}

/** ?type= из query → фильтр; неизвестное значение — «все события». */
function parseTypeFilter(raw: string | null): EventTypeFilter {
  if (raw && EVENT_TYPE_OPTIONS.some((option) => option.value === raw)) {
    return raw as EventTypeFilter;
  }
  return "all";
}
