import { useCallback, useEffect, useRef, useState } from "react";
import { api, ApiError } from "../api";
import type { MaintenanceStatus } from "../types";
import { Field } from "./Field";
import { SectionCard, Toggle } from "./kit";
import { Button } from "./shadcn";

const MAINTENANCE_COMMENT_MAX_CHARS = 280;
const COMMENT_SAVE_DELAY_MS = 600;

export function MaintenanceCard() {
  const [status, setStatus] = useState<MaintenanceStatus | null>(null);
  const [draft, setDraft] = useState("");
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);

  const load = useCallback(async () => {
    setLoadError(null);
    try {
      const next = await api.getMaintenance();
      setStatus(next);
      setDraft(next.comment ?? "");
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
  const comment = draft.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
  const commentLength = Array.from(comment).length;
  const commentTooLong = commentLength > MAINTENANCE_COMMENT_MAX_CHARS;
  const commentChanged = status !== null && comment !== status.comment;

  const save = useCallback(async (next: MaintenanceStatus) => {
    if (savingRef.current) return;
    savingRef.current = true;
    setSaving(true);
    setSaveError(null);
    try {
      setStatus(await api.saveMaintenance(next));
    } catch (err) {
      setSaveError(err instanceof ApiError ? err.message : "Не удалось сохранить изменения техработ.");
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }, []);

  useEffect(() => {
    if (!status || !commentChanged || commentTooLong || saving || saveError) return;
    const timer = window.setTimeout(() => void save({ ...status, comment }), COMMENT_SAVE_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [status, comment, commentChanged, commentTooLong, saving, saveError, save]);

  return (
    <SectionCard
      title="Тех-работы"
      subtitle="При включении мод отключит обычных игроков и оставит вход только администраторам StarDust."
    >
      {status ? (
        <div className="maintenance-form">
          <Toggle
            checked={status.enabled}
            onChange={(enabled) => void save({ enabled, comment: commentTooLong ? status.comment : comment })}
            label="Режим техработ"
            disabled={saving}
          />
          <Field
            label="Комментарий для игроков (необязательно)"
            hint={`Сохраняется автоматически · ${commentLength} / ${MAINTENANCE_COMMENT_MAX_CHARS} символов`}
            error={commentTooLong ? `Сократите комментарий до ${MAINTENANCE_COMMENT_MAX_CHARS} символов` : undefined}
          >
            {({ id, invalid, describedBy }) => (
              <textarea
                id={id}
                aria-invalid={invalid || undefined}
                aria-describedby={describedBy}
                rows={3}
                value={draft}
                onChange={(event) => {
                  setDraft(event.target.value);
                  setSaveError(null);
                }}
              />
            )}
          </Field>
          {saving && <p className="muted" role="status">Применяем изменения…</p>}
          {saveError && <p className="error" role="alert">{saveError}</p>}
        </div>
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
