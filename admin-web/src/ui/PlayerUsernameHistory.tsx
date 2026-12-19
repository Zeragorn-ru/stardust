import { useState } from "react";
import { api } from "../api";
import { formatDateTime } from "../format";
import type { UsernameHistoryPage } from "../types";
import { McText } from "./McText";
import { Button } from "./shadcn";

export function PlayerUsernameHistory({ uuid }: { uuid: string }) {
  const [history, setHistory] = useState<UsernameHistoryPage | null>(null);
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);

  async function load(before?: number) {
    setLoading(true);
    setFailed(false);
    try {
      const page = await api.getUsernameHistory(uuid, before);
      setHistory((previous) => ({
        ...page,
        entries: [...(previous?.entries ?? []), ...page.entries],
      }));
    } catch {
      setFailed(true);
    } finally {
      setLoading(false);
    }
  }

  const next = history?.nextBefore ?? undefined;
  return (
    <details className="pc-username-history" onToggle={(event) => {
      if (event.currentTarget.open && history == null && !loading && !failed) void load();
    }}>
      <summary>История ников</summary>
      {history && (history.entries.length === 0 ? (
        <p className="muted">Записей пока нет.</p>
      ) : (
        <table className="pc-info-table pc-username-history__table">
          <thead>
            <tr><th scope="col">Ник</th><th scope="col">Когда записан</th></tr>
          </thead>
          <tbody>
            {history.entries.map(({ id, username, recordedAt }) => (
              <tr key={id}>
                <td><McText text={username} /></td>
                <td>
                  <time dateTime={recordedAt}>
                    {formatDateTime(recordedAt, { day: "2-digit", month: "2-digit", year: "numeric" })}
                  </time>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      ))}
      {loading && <p className="muted" role="status">Загружаем историю…</p>}
      {failed && <p role="alert">Не удалось загрузить историю ников.</p>}
      {!loading && (failed || next != null) && (
        <Button type="button" variant="outline" size="sm" onClick={() => void load(next)}>
          {failed ? "Повторить" : "Показать более старые"}
        </Button>
      )}
    </details>
  );
}
