// Модалка деталей события журнала — общая для десктопа и мобилки.
//
// Перенесена из LogsView без изменений логики: LogsView продолжает
// работать на мобилке, десктопный журнал (EventsView) открывает те же
// детали по клику на строку таблицы.

import { useEffect, useRef, useState } from "react";
import { api, ApiError } from "../api";
import type { CrashAiAnalysis, ServerLogEntry } from "../types";
import { formatTelemetryTime } from "../format";
import { McText } from "../ui/McText";
import { useToast } from "../ui/feedback";
import { useDialogFocus } from "../ui/useDialogFocus";

export const LOG_EVENT_LABELS: Record<string, string> = {
  external_mods: "Сторонние моды",
  external_mods_allowed: "Разрешенные сторонние моды",
  join: "Вход на сервер",
  quit: "Выход с сервера",
  client_crash: "Краш клиента",
  server_crash: "Краш сервера",
};

export function LogDetailsModal({ logId, onClose }: { logId: number; onClose: () => void }) {
  const [log, setLog] = useState<ServerLogEntry | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const dialogRef = useRef<HTMLElement>(null);
  useDialogFocus(dialogRef, onClose);

  // Детали грузятся при открытии диалога и по кнопке «Повторить».
  // Закрытый диалог не должен записывать состояние после ответа.
  useEffect(() => {
    let cancelled = false;
    setLog(null);
    setError(null);
    api.getServerLog(logId)
      .then((entry) => { if (!cancelled) setLog(entry); })
      .catch((reason) => {
        if (!cancelled) setError(reason instanceof ApiError ? reason.message : "Не удалось загрузить детали");
      });
    return () => { cancelled = true; };
  }, [logId, reload]);

  // Смена состояния (спиннер → ошибка → данные) может убрать из DOM
  // сфокусированную кнопку — фокус падает на body, и Escape с ловушкой Tab
  // из useDialogFocus перестают работать. После каждого рендера возвращаем
  // фокус внутрь диалога, если он сбежал.
  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog || dialog.contains(document.activeElement)) return;
    const firstButton = dialog.querySelector<HTMLButtonElement>("button:not(:disabled)");
    (firstButton ?? dialog).focus();
  });

  return (
    <div className="modal-backdrop" role="presentation" onMouseDown={(event) => { if (event.currentTarget === event.target) onClose(); }}>
      <section ref={dialogRef} className="modal log-details-modal" role="dialog" aria-modal="true" aria-label={log ? log.summary : "Детали события"} tabIndex={-1}>
        <header className="log-details-head">
          <div>
            {log ? (
              <>
                <span className="eyebrow">{LOG_EVENT_LABELS[log.eventType] ?? log.eventType}</span>
                <h2><McText text={log.summary} /></h2>
                <small className="muted">
                  {formatTelemetryTime(log.recordedAt)}
                  {log.username && <> · <McText text={log.username} /></>}
                </small>
              </>
            ) : (
              <span className="eyebrow">Детали события</span>
            )}
          </div>
          <button className="icon-only" type="button" aria-label="Закрыть" onClick={onClose}>×</button>
        </header>

        {!log && !error && <p className="muted log-details-state"><span className="spinner" /> Загружаем детали события…</p>}

        {error && (
          <div className="log-details-state" role="alert">
            <strong>{error}</strong>
            <button className="secondary" type="button" onClick={() => setReload((count) => count + 1)}>Повторить</button>
          </div>
        )}

        {log && <LogDetails log={log} onAnalyzed={() => setReload((n) => n + 1)} />}
      </section>
    </div>
  );
}

function LogDetails({ log, onAnalyzed }: { log: ServerLogEntry; onAnalyzed: () => void }) {
  const isCrash = (log.eventType ?? "").endsWith("crash");
  const files = isCrash ? crashFiles(log.details) : [];
  const mods = Array.isArray(log.details.mods) ? log.details.mods : [];

  return (
    <>
      {isCrash && <CrashAiSection log={log} onAnalyzed={onAnalyzed} />}

      {files.length > 0 && (
        <section className="log-details-section">
          <div className="log-details-section__head"><strong>Связанные файлы</strong><button className="secondary" type="button" onClick={() => downloadBundle(log, files)}>Скачать все</button></div>
          <div className="log-file-list">
            {files.map((file) => <button className="log-file" type="button" key={file.name} onClick={() => downloadText(file.name, file.content)}><span>{file.name}</span><small>Скачать</small></button>)}
          </div>
        </section>
      )}

      {mods.length > 0 && <section className="log-details-section"><strong>Сторонние моды</strong><div className="log-mod-list">{mods.map((mod, index) => <ExternalModRow key={index} mod={mod} />)}</div></section>}

      <section className="log-details-section"><strong>Полные данные события</strong><pre className="log-json">{JSON.stringify(log.details, null, 2)}</pre></section>
    </>
  );
}

/** Русские подписи уровней серьёзности вердикта. */
const SEVERITY_LABELS: Record<string, string> = {
  low: "низкая",
  medium: "средняя",
  high: "высокая",
  critical: "критическая",
};

/**
 * Действия из `suggestion`: сервер кладёт по шагу на строку, старые вердикты
 * могли прийти одной строкой через «; ». Снимаем маркеры списка — нумерацию
 * рисует <ol>.
 */
function splitAiActions(suggestion: string | null | undefined): string[] {
  return (suggestion ?? "")
    .split(/\n|;\s*/)
    .map((line) => line.replace(/^\s*(?:[-*•–]|\d+[.)])\s+/, "").trim())
    .filter(Boolean);
}

/**
 * AI-разбор краша: показывает вердикт (done), ошибку (failed), спиннер
 * (pending) или кнопку запуска. `onAnalyzed` перезагружает запись после
 * ручного анализа, чтобы подтянуть свежий вердикт с бэкенда.
 */
function CrashAiSection({ log, onAnalyzed }: { log: ServerLogEntry; onAnalyzed: () => void }) {
  const [busy, setBusy] = useState(false);
  const toast = useToast();
  const verdict: CrashAiAnalysis | undefined = log.aiAnalysis;

  async function analyze() {
    setBusy(true);
    try {
      await api.analyzeServerLog(log.id);
      onAnalyzed();
      toast.success("AI-разбор готов");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось проанализировать краш");
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="log-details-section">
      <div className="log-details-section__head">
        <strong>AI-разбор краша</strong>
        <button
          className="secondary"
          type="button"
          disabled={busy}
          onClick={() => void analyze()}
        >
          {busy ? "Анализ…" : verdict ? "Пересчитать" : "Проанализировать"}
        </button>
      </div>

      {verdict && verdict.error && (
        <div className="log-details-state" role="alert">
          <strong>Анализ не удался</strong>
          <span className="muted">{verdict.error}</span>
        </div>
      )}

      {verdict && !verdict.error && (() => {
        // «Что сделать» идёт первым — с него админ начинает разбор; причина
        // и модель ниже. Тексты уже ограничены сервером, но старые записи
        // могут быть длинными — dl с pre-wrap их не растягивает.
        const actions = splitAiActions(verdict.suggestion);
        return (
          <div className="crash-ai">
            <span className={`crash-ai__sev crash-ai__sev--${verdict.severity ?? "medium"}`}>
              {SEVERITY_LABELS[verdict.severity ?? ""] ?? "средняя"}
            </span>
            <p className="crash-ai__summary">{verdict.summary}</p>
            {actions.length > 0 && (
              <div className="crash-ai__steps">
                <strong>Что сделать</strong>
                <ol>
                  {actions.map((action, index) => (
                    <li key={index}>{action}</li>
                  ))}
                </ol>
              </div>
            )}
            <dl className="crash-ai__grid">
              <div><dt>Причина</dt><dd>{verdict.cause || "—"}</dd></div>
            </dl>
            <small className="muted">
              {verdict.model ? `Модель: ${verdict.model}` : "AI"}
              {verdict.analyzedAt ? ` · ${formatTelemetryTime(verdict.analyzedAt)}` : ""}
            </small>
          </div>
        );
      })()}

      {!verdict && (
        <p className="muted">
          Автоматический разбор ещё не обработал запись (или выключен в настройках).
          Нажмите «Проанализировать», чтобы отправить краш в настроенный AI-провайдер.
        </p>
      )}
    </section>
  );
}

function ExternalModRow({ mod }: { mod: unknown }) {
  const value = mod && typeof mod === "object" ? mod as Record<string, unknown> : {};
  const modId = typeof value.modId === "string" ? value.modId : typeof value.jarName === "string" ? value.jarName : "unknown";
  const jarName = typeof value.jarName === "string" ? value.jarName : modId;
  const sha256 = typeof value.sha256 === "string" ? value.sha256 : "";
  const [allowed, setAllowed] = useState(false);
  const [busy, setBusy] = useState(false);
  const toast = useToast();

  async function allow() {
    if (!sha256) return;
    setBusy(true);
    try {
      await api.allowExternalMod({ modId, jarName, sha256 });
      setAllowed(true);
      toast.success(`${jarName} разрешён`);
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось разрешить мод");
    } finally {
      setBusy(false);
    }
  }

  return <div className="log-mod-row"><div><strong>{jarName}</strong><small>{modId} · <code>{sha256 || "hash отсутствует"}</code></small></div>{sha256 && <button className="secondary" type="button" disabled={busy || allowed} onClick={() => void allow()}>{allowed ? "Разрешен" : "Разрешить hash"}</button>}</div>;
}

function crashFiles(details: Record<string, unknown>): Array<{ name: string; content: string }> {
  const names: Array<[string, string]> = [["latest.log", "latestLog"], ["crash-report.txt", "crashReport"], ["debug.log", "debugLog"], ["launcher.log", "launcherLog"], ["gc-client-zgc.log", "gcLog"], ["stardust-mod.txt", "modReport"]];
  return names.flatMap(([name, key]) => typeof details[key] === "string" && details[key] ? [{ name, content: details[key] as string }] : []);
}

function downloadText(name: string, content: string) {
  const url = URL.createObjectURL(new Blob([content], { type: "text/plain;charset=utf-8" }));
  const anchor = document.createElement("a");
  anchor.href = url; anchor.download = name; anchor.click(); URL.revokeObjectURL(url);
}

function downloadBundle(log: ServerLogEntry, files: Array<{ name: string; content: string }>) {
  const content = [`Stardust crash bundle`, `Event: ${log.eventType}`, `Recorded: ${log.recordedAt}`, `Player: ${log.username ?? "unknown"}`, "", ...files.flatMap((file) => [`===== ${file.name} =====`, file.content, ""])].join("\n");
  downloadText(`stardust-crash-${log.id}.txt`, content);
}
