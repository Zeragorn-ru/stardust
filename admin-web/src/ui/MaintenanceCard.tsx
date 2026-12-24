import { useCallback, useEffect, useState } from "react";
import { api, ApiError } from "../api";
import type { MaintenanceStatus } from "../types";
import { useConfirm, useToast } from "./feedback";
import { Field } from "./Field";
import { SectionCard, Toggle } from "./kit";
import { Button } from "./shadcn";

const MAINTENANCE_COMMENT_MAX_CHARS = 280;

export function MaintenanceCard() {
  const toast = useToast();
  const confirm = useConfirm();
  const [status, setStatus] = useState<MaintenanceStatus | null>(null);
  const [savedEnabled, setSavedEnabled] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const load = useCallback(async () => {
    setLoadError(null);
    try {
      const next = await api.getMaintenance();
      setStatus(next);
      setSavedEnabled(next.enabled);
    } catch (err) {
      setLoadError(err instanceof ApiError
        ? `Не удалось загрузить режим техработ: ${err.message}`
        : "Не удалось загрузить режим техработ.");
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // Как в API: внешние пробелы не учитываются, суррогатная пара — один символ.
  const comment = status?.comment.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "") ?? "";
  const commentLength = Array.from(comment).length;
  const commentTooLong = commentLength > MAINTENANCE_COMMENT_MAX_CHARS;

  async function save() {
    if (!status || saving || commentTooLong) return;
    setSaving(true);
    try {
      if (status.enabled && !savedEnabled) {
        const ok = await confirm({
          title: "Включить режим техработ?",
          body: "Мод отключит обычных игроков. Пока режим включён, на сервер смогут зайти только администраторы StarDust.",
          confirmText: "Включить техработы",
          danger: true,
        });
        if (!ok) return;
      }
      const next = await api.saveMaintenance({ ...status, comment });
      setStatus(next);
      setSavedEnabled(next.enabled);
      toast.success("Настройки техработ сохранены");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось сохранить настройки техработ");
    } finally {
      setSaving(false);
    }
  }

  return (
    <SectionCard
      title="Тех-работы"
      subtitle="После включения и сохранения мод отключит обычных игроков и будет пускать только администраторов StarDust. Комментарий будет виден на сайте и в лаунчере."
    >
      {status ? (
        <form className="maintenance-form" onSubmit={(event) => { event.preventDefault(); void save(); }}>
          <Toggle
            checked={status.enabled}
            onChange={(enabled) => setStatus({ ...status, enabled })}
            label="Включить режим техработ"
            disabled={saving}
          />
          <Field
            label="Комментарий для игроков (необязательно)"
            hint={`${commentLength} / ${MAINTENANCE_COMMENT_MAX_CHARS} символов`}
            error={commentTooLong ? `Сократите комментарий до ${MAINTENANCE_COMMENT_MAX_CHARS} символов` : undefined}
          >
            {({ id, invalid, describedBy }) => (
              <textarea
                id={id}
                aria-invalid={invalid || undefined}
                aria-describedby={describedBy}
                rows={3}
                value={status.comment}
                onChange={(event) => setStatus({ ...status, comment: event.target.value })}
                disabled={saving}
              />
            )}
          </Field>
          <div className="modal-actions">
            <Button type="submit" disabled={saving || commentTooLong}>
              {saving ? "Сохранение…" : "Сохранить настройки техработ"}
            </Button>
          </div>
        </form>
      ) : loadError ? (
        <>
          <p className="error" role="alert">{loadError}</p>
          <Button type="button" variant="secondary" onClick={load}>Повторить загрузку</Button>
        </>
      ) : (
        <p className="muted" role="status">Загрузка…</p>
      )}
    </SectionCard>
  );
}
