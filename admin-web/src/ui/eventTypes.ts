// Человекочитаемые имена типов событий сервера и их состояние в таблицах.
// Единый источник для дашборда и журнала событий: раньше switch-карта
// дублировалась в обеих вью и могла разъехаться.

import type { LogRowState } from "./kit/LogTable";

const META: Record<string, { label: string; state: LogRowState }> = {
  join: { label: "Вход", state: "ok" },
  quit: { label: "Выход", state: "muted" },
  client_crash: { label: "Крах клиента", state: "bad" },
  server_crash: { label: "Крах сервера", state: "bad" },
  external_mods: { label: "Чужие моды", state: "warn" },
};

/** Имя типа события для таблицы; неизвестный тип показывается как есть. */
export function eventTypeMeta(eventType: string): { label: string; state: LogRowState } {
  return META[eventType] ?? { label: eventType, state: "muted" };
}