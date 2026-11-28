import { useCallback, useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { api, ApiError } from "../api";
import type { ServerLogSummary } from "../types";
import { formatTelemetryTime } from "../format";
import { IconSync } from "../ui/icons";
import { McText } from "../ui/McText";
import { LogDetailsModal } from "./LogDetails";

const labels: Record<string, string> = {
  external_mods: "Сторонние моды",
  external_mods_allowed: "Разрешенные сторонние моды",
  join: "Вход на сервер",
  quit: "Выход с сервера",
  client_crash: "Краш клиента",
  server_crash: "Краш сервера",
};

/** Вкладки-фильтры по eventType (план 3.7): «Все» + известные типы. */
const FILTER_TABS: Array<{ value: string; label: string }> = [
  { value: "all", label: "Все события" },
  ...Object.entries(labels).map(([value, label]) => ({ value, label })),
];

export function LogsView({ mobile = false }: { mobile?: boolean }) {
  const [logs, setLogs] = useState<ServerLogSummary[]>([]);
  const [averageOnline, setAverageOnline] = useState<number | null>(null);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [loading, setLoading] = useState(true);
  // Любой запрос списка в полёте: первый, ручной или фоновый.
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inFlight = useRef(false);

  // Глубокая ссылка ?type=external_mods (план 3.7): фильтр живёт в query,
  // поэтому ссылкой можно поделиться и она переживает перезагрузку.
  // Мобильный шелл — вне data-роутера: useSearchParams там недоступен,
  // поэтому на mobile читаем window.location.search напрямую.
  const [searchParams, setSearchParams] = useSearchParams();
  const [mobileType, setMobileType] = useState<string>(() =>
    new URLSearchParams(window.location.search).get("type") ?? "all",
  );
  const typeFilter = mobile
    ? mobileType
    : searchParams.get("type") ?? "all";

  const setTypeFilter = useCallback((value: string) => {
    if (mobile) {
      setMobileType(value);
      return;
    }
    setSearchParams((params) => {
      if (value === "all") params.delete("type");
      else params.set("type", value);
      return params;
    });
  }, [mobile, setSearchParams]);

  // Фильтрация локальная: журнал уже загружен целиком, вкладка меняет
  // только видимый срез — без повторного запроса.
  const visibleLogs = typeFilter === "all"
    ? logs
    : logs.filter((log) => log.eventType === typeFilter);

  const load = useCallback(async () => {
    // Защита от наложения запросов: интервал, возврат на вкладку и ручное
    // «Обновить» могут сработать подряд — второй запрос не стартует, пока
    // идёт первый, иначе поздний ответ перетёр бы свежий.
    if (inFlight.current) return;
    inFlight.current = true;
    setRefreshing(true);
    try {
      const response = await api.getServerLogs();
      setLogs(response.logs);
      setAverageOnline(response.averageOnline);
      // Ошибку сбрасываем только после успеха: иначе при неудачном фоне
      // список успевает мигнуть пустым состоянием между повторами.
      setError(null);
    } catch (reason) {
      setError(reason instanceof ApiError ? reason.message : "Нет соединения с сервером");
    } finally {
      inFlight.current = false;
      setLoading(false);
      setRefreshing(false);
    }
  }, []);

  useEffect(() => { void load(); }, [load]);

  // Автообновление раз в 30 секунд (как в обзорной панели). Скрытая вкладка
  // не опрашивается: таймер останавливается по visibilitychange, а при
  // возвращении журнал подтягивается сразу, чтобы не показывать устаревшее.
  useEffect(() => {
    const period = 30_000;
    let timer: number | undefined;
    const stop = () => {
      if (timer !== undefined) {
        window.clearInterval(timer);
        timer = undefined;
      }
    };
    const start = () => {
      if (timer === undefined) timer = window.setInterval(() => void load(), period);
    };
    function onVisibility() {
      if (document.hidden) {
        stop();
      } else {
        void load();
        start();
      }
    }
    document.addEventListener("visibilitychange", onVisibility);
    if (!document.hidden) start();
    return () => {
      stop();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [load]);

  return (
    <div className={`view logs-view${mobile ? " logs-view--mobile" : ""}`}>
      <header className="view-head page-head">
        <div>
          <span className="eyebrow">Активность сервера</span>
          <h1>Логи</h1>
          <p className="muted">Нажмите на событие, чтобы открыть полные данные и связанные файлы.</p>
        </div>
        <button className="secondary" type="button" onClick={() => void load()} disabled={loading || refreshing}>
          <IconSync size={15} className={refreshing ? "spin" : ""} />
          {refreshing ? "Обновление…" : "Обновить"}
        </button>
      </header>

      {averageOnline !== null && (
        <section className="panel panel-flat logs-average-card">
          <span className="eyebrow">Статистика за всё время</span>
          <strong>{averageOnline.toFixed(1)}</strong>
          <small>средний онлайн за всё время</small>
        </section>
      )}

      {/* Вкладки-фильтры по eventType (план 3.7). На фильтре считаем,
          сколько событий в срезе, чтобы пустая вкладка была предсказуема. */}
      <div className="logs-tabs seg" role="tablist" aria-label="Фильтр по типу события">
        {FILTER_TABS.map((tab) => (
          <button
            key={tab.value}
            type="button"
            role="tab"
            aria-selected={typeFilter === tab.value}
            className={`seg-btn${typeFilter === tab.value ? " active" : ""}`}
            onClick={() => setTypeFilter(tab.value)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {loading ? <p className="muted"><span className="spinner" /> Загрузка…</p> : error && logs.length === 0 ? (
        <section className="panel panel-flat logs-empty" role="alert">
          <strong>{error}</strong>
          <p className="muted">Проверьте соединение с сервером и попробуйте загрузить журнал снова.</p>
          <button className="secondary" type="button" onClick={() => void load()} disabled={refreshing}>Повторить</button>
        </section>
      ) : logs.length === 0 ? (
        <section className="panel panel-flat logs-empty">
          <strong>Журнал пока пуст</strong>
          <p className="muted">События появятся после первого запуска клиента или входа игрока и подтянутся автоматически.</p>
          <button className="secondary" type="button" onClick={() => void load()} disabled={refreshing}>Проверить сейчас</button>
        </section>
      ) : visibleLogs.length === 0 ? (
        <section className="panel panel-flat logs-empty">
          <strong>Событий этого типа пока нет</strong>
          <p className="muted">На вкладке «Все события» видно весь журнал целиком.</p>
          <button className="secondary" type="button" onClick={() => setTypeFilter("all")}>Показать все</button>
        </section>
      ) : (
        <>
          {error && (
            // Фоновое обновление не удалось: показываем причину, не убирая список.
            <div className="logs-stale" role="alert">
              <strong>Не удалось обновить журнал</strong>
              <span className="muted">{error}</span>
              <button className="secondary" type="button" onClick={() => void load()} disabled={refreshing}>Повторить</button>
            </div>
          )}
          <section className="logs-list">
            {visibleLogs.map((log) => (
              <button
                className={`panel panel-flat log-card log-card--${log.eventType}`}
                key={log.id}
                type="button"
                onClick={() => setSelectedId(log.id)}
              >
                <span className="log-card__topline">
                  <span className="log-card__type">{labels[log.eventType] ?? log.eventType}</span>
                  <time>{formatTelemetryTime(log.recordedAt)}</time>
                </span>
                {/* Summary и ник — контент игрока: эмодзи рисуем глифами McEmoji. */}
                <strong className="log-card__summary"><McText text={log.summary} /></strong>
                {log.username && <span className="log-card__user">Игрок: <McText text={log.username} /></span>}
                <span className="log-card__open">Открыть детали →</span>
              </button>
            ))}
          </section>
        </>
      )}

      {selectedId !== null && <LogDetailsModal logId={selectedId} onClose={() => setSelectedId(null)} />}
    </div>
  );
}
