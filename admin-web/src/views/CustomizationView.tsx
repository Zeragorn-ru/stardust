// Управление бейджами и градиентами для кастомизации ника.
import { useCallback, useEffect, useRef, useState } from "react";
import type { CSSProperties } from "react";
import { normalizeMinecraftText } from "../minecraftText";
import McEmoji from "../emoji/McEmoji";
import { McText } from "../ui/McText";
import { api, ApiError } from "../api";
import type { Badge, Gradient } from "../types";
import { useToast, useConfirm } from "../ui/feedback";
import { useBodyScrollLock } from "../ui/useBodyScrollLock";
import { useDialogFocus } from "../ui/useDialogFocus";
import { useDirtyGuard } from "../ui/useDirtyGuard";
import { Field, FieldInput } from "../ui/Field";
import { IconPlus, IconTrash, IconPencil } from "../ui/icons";
import { Toggle } from "../ui/kit";

/** Валидный hex-цвет: #rgb или #rrggbb. */
function isHexColor(value: string): boolean {
  return /^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/.test(value.trim());
}

const HEX_ERROR = "Формат: #rgb или #rrggbb";

function BadgeSample({ emoji, label, color, bold }: Pick<Badge, "emoji" | "label" | "color" | "bold">) {
  return (
    <span className="badge-sample" data-bold={bold} style={{ "--badge-color": color } as CSSProperties}>
      <McEmoji char={emoji} />
      <McText text={label} />
    </span>
  );
}

function GradientSample({ label, colorStart, colorEnd, bold }: Pick<Gradient, "label" | "colorStart" | "colorEnd" | "bold">) {
  return (
    <span
      className="gradient-name-preview"
      data-bold={bold}
      style={{ "--grad-start": colorStart, "--grad-end": colorEnd } as CSSProperties}
    >
      {label}
    </span>
  );
}

export function CustomizationView() {
  const toast = useToast();
  const confirm = useConfirm();
  const [badges, setBadges] = useState<Badge[]>([]);
  const [gradients, setGradients] = useState<Gradient[]>([]);
  const [loading, setLoading] = useState(true);
  const [badgeModal, setBadgeModal] = useState<{ mode: "create" } | { mode: "edit"; badge: Badge } | null>(null);
  const [gradientModal, setGradientModal] = useState<{ mode: "create" } | { mode: "edit"; gradient: Gradient } | null>(null);

  const load = useCallback(async () => {
    try {
      const [b, g] = await Promise.all([api.listBadges(), api.listGradients()]);
      setBadges(b);
      setGradients(g);
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Ошибка загрузки");
    } finally {
      setLoading(false);
    }
  }, [toast]);

  useEffect(() => { load(); }, [load]);

  // ─── Badges CRUD ───

  async function handleSaveBadge(emoji: string, label: string, description: string, color: string, bold: boolean) {
    try {
      if (badgeModal && "badge" in badgeModal) {
        await api.updateBadge(badgeModal.badge.id, emoji, label, description, color, bold);
        toast.success("Бейдж обновлён");
      } else {
        await api.createBadge(emoji, label, description, color, bold);
        toast.success("Бейдж создан");
      }
      await load();
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Ошибка");
      throw err;
    }
  }

  async function handleDeleteBadge(b: Badge) {
    const ok = await confirm({
      title: `Удалить бейдж «${normalizeMinecraftText(b.emoji)} ${b.label}»?`,
      body: "Будет удалён у всех игроков.",
      confirmText: "Удалить",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.deleteBadge(b.id);
      toast.success("Бейдж удалён");
      await load();
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Ошибка");
    }
  }

  // ─── Gradients CRUD ───

  async function handleSaveGradient(label: string, description: string, colorStart: string, colorEnd: string, bold: boolean) {
    try {
      if (gradientModal && "gradient" in gradientModal) {
        await api.updateGradient(gradientModal.gradient.id, label, description, colorStart, colorEnd, bold);
        toast.success("Градиент обновлён");
      } else {
        await api.createGradient(label, description, colorStart, colorEnd, bold);
        toast.success("Градиент создан");
      }
      await load();
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Ошибка");
      throw err;
    }
  }

  async function handleDeleteGradient(g: Gradient) {
    const ok = await confirm({
      title: `Удалить градиент «${g.label}»?`,
      body: "Будет удалён у всех игроков.",
      confirmText: "Удалить",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.deleteGradient(g.id);
      toast.success("Градиент удалён");
      await load();
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Ошибка");
    }
  }

  return (
    <div className="view customization-view">
      <header className="view-head page-head">
        <div>
          <span className="eyebrow">Игроки</span>
          <h1>Кастомизация</h1>
          <p className="muted">Бейджи и градиенты, которые увидят игроки в TAB и лаунчере.</p>
        </div>
      </header>

      <section className="cosmetics-preview panel panel-flat">
        <div>
          <span className="eyebrow">Предпросмотр</span>
          <h2>Как это выглядит</h2>
        </div>
        <div className="nickname-preview-row">
          <BadgeSample {...(badges[0] ?? { emoji: "✦", label: "VIP", color: "#7dd3fc", bold: false })} />
          <GradientSample
            {...(gradients[0] ?? { colorStart: "#7dd3fc", colorEnd: "#a78bfa", bold: false })}
            label="StardustPlayer"
          />
        </div>
      </section>

      <div className="cosmetics-grid">
        <section className="panel panel-flat cosmetics-section">
          <div className="section-head">
            <div>
              <span className="eyebrow">Бейджи</span>
              <h2>Бейджи</h2>
            </div>
            <button className="primary" onClick={() => setBadgeModal({ mode: "create" })}>
              <IconPlus size={15} /> Создать
            </button>
          </div>
          {loading ? (
            <p className="muted"><span className="spinner" /> Загрузка…</p>
          ) : badges.length === 0 ? (
            <p className="muted">Бейджей пока нет.</p>
          ) : (
            <div className="cosmetic-card-grid">
              {badges.map((b) => (
                <article className="cosmetic-card" key={b.id}>
                  <BadgeSample {...b} />
                   <div className="cosmetic-meta">
                    <span className="color-swatch" style={{ background: b.color }} />
                     <span className="mono muted">{b.color}</span>
                   </div>
                   <p className="muted"><McText text={b.description} fallback="Без описания" /></p>
                  <div className="cosmetic-actions">
                    <button className="secondary icon-btn" onClick={() => setBadgeModal({ mode: "edit", badge: b })}>
                      <IconPencil size={14} /> Редактировать
                    </button>
                    <button className="danger icon-btn" onClick={() => handleDeleteBadge(b)}>
                      <IconTrash size={14} /> Удалить
                    </button>
                  </div>
                </article>
              ))}
            </div>
          )}
        </section>

        <section className="panel panel-flat cosmetics-section">
          <div className="section-head">
            <div>
              <span className="eyebrow">Градиенты</span>
              <h2>Градиенты</h2>
            </div>
            <button className="primary" onClick={() => setGradientModal({ mode: "create" })}>
              <IconPlus size={15} /> Создать
            </button>
          </div>
          {loading ? (
            <p className="muted"><span className="spinner" /> Загрузка…</p>
          ) : gradients.length === 0 ? (
            <p className="muted">Градиентов пока нет.</p>
          ) : (
            <div className="cosmetic-card-grid">
              {gradients.map((g) => (
                <article className="cosmetic-card" key={g.id}>
                  <GradientSample {...g} />
                   <div className="gradient-strip" style={{ background: `linear-gradient(90deg, ${g.colorStart}, ${g.colorEnd})` }} />
                   <p className="muted">{g.description || "Без описания"}</p>
                  <div className="cosmetic-meta cosmetic-meta--split">
                    <span className="mono muted">{g.colorStart}</span>
                    <span className="mono muted">{g.colorEnd}</span>
                  </div>
                  <div className="cosmetic-actions">
                    <button className="secondary icon-btn" onClick={() => setGradientModal({ mode: "edit", gradient: g })}>
                      <IconPencil size={14} /> Редактировать
                    </button>
                    <button className="danger icon-btn" onClick={() => handleDeleteGradient(g)}>
                      <IconTrash size={14} /> Удалить
                    </button>
                  </div>
                </article>
              ))}
            </div>
          )}
        </section>
      </div>

      {badgeModal && (
        <BadgeModal
          initial={badgeModal.mode === "edit" ? badgeModal.badge : undefined}
          onSave={handleSaveBadge}
          onClose={() => setBadgeModal(null)}
        />
      )}

      {gradientModal && (
        <GradientModal
          initial={gradientModal.mode === "edit" ? gradientModal.gradient : undefined}
          onSave={handleSaveGradient}
          onClose={() => setGradientModal(null)}
        />
      )}
    </div>
  );
}

function BadgeModal({
  initial,
  onSave,
  onClose,
}: {
  initial?: Badge;
  onSave: (emoji: string, label: string, description: string, color: string, bold: boolean) => Promise<void>;
  onClose: () => void;
}) {
  useBodyScrollLock();
  const [emoji, setEmoji] = useState(initial?.emoji ?? "");
  const [label, setLabel] = useState(initial?.label ?? "");
  const [description, setDescription] = useState(initial?.description ?? "");
  const [color, setColor] = useState(initial?.color ?? "#ffffff");
  const [bold, setBold] = useState(initial?.bold ?? false);
  const [busy, setBusy] = useState(false);
  const dialogRef = useRef<HTMLFormElement>(null);

  // Мягкая валидация hex: подсказка после выхода из поля, не сразу.
  const [colorTouched, setColorTouched] = useState(false);
  const colorValid = isHexColor(color);
  const colorError = colorTouched && !colorValid ? HEX_ERROR : undefined;

  // Dirty-guard: правки бейджа не теряются от Escape/подложки (план 3.5/4.4).
  const dirty =
    emoji !== (initial?.emoji ?? "") ||
    label !== (initial?.label ?? "") ||
    description !== (initial?.description ?? "") ||
    color.trim() !== (initial?.color ?? "#ffffff") ||
    bold !== (initial?.bold ?? false);

  const tryClose = useDirtyGuard({ isDirty: dirty, isBusy: busy, onClose });
  useDialogFocus(dialogRef, () => void tryClose());

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!emoji.trim() || !label.trim() || !description.trim() || !colorValid) return;
    setBusy(true);
    try {
      await onSave(emoji.trim(), label.trim(), description.trim(), color.trim(), bold);
      onClose();
    } catch {
      // toast is handled in parent
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="modal-backdrop" onClick={() => void tryClose()}>
      <form ref={dialogRef} className="modal cosmetic-modal" role="dialog" aria-modal="true" aria-labelledby="badge-dialog-title" tabIndex={-1} onSubmit={submit} onClick={(e) => e.stopPropagation()}>
        <h3 id="badge-dialog-title">{initial ? "Редактировать бейдж" : "Создать бейдж"}</h3>
        <Field label="Эмодзи">
          {(control) => (
            <FieldInput
              control={control}
              value={emoji}
              onChange={(e) => setEmoji(e.target.value)}
              placeholder="напр. ⭐"
              autoFocus
              required
            />
          )}
        </Field>
        <Field label="Название">
          {(control) => (
            <FieldInput
              control={control}
              value={label}
              onChange={(e) => setLabel(e.target.value)}
              placeholder="напр. VIP"
              required
            />
          )}
        </Field>
        <Field label="Цвет (hex)" error={colorError}>
          {(control) => (
            <FieldInput
              control={control}
              value={color}
              onChange={(e) => setColor(e.target.value)}
              onBlur={() => setColorTouched(true)}
              placeholder="#ffffff"
              required
            />
          )}
        </Field>
        <Field label="Описание">
          {(control) => (
            <textarea
              id={control.id}
              aria-describedby={control.describedBy}
              aria-invalid={control.invalid || undefined}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder="Что означает этот бейдж"
              required
            />
          )}
        </Field>
        <div className="cosmetic-form-preview">
          <Toggle checked={bold} onChange={setBold} label="Жирное начертание" disabled={busy} />
          <BadgeSample
            emoji={emoji.trim() || "✦"}
            label={label.trim() || "VIP"}
            color={colorValid ? color.trim() : "#ffffff"}
            bold={bold}
          />
        </div>
        <div className="modal-actions">
          <button type="button" onClick={() => void tryClose()} disabled={busy}>
            Отмена
          </button>
          <button className="primary" type="submit" disabled={busy || !emoji.trim() || !label.trim() || !description.trim() || !colorValid}>
            {busy ? "Сохранение…" : "Сохранить"}
          </button>
        </div>
      </form>
    </div>
  );
}

function GradientModal({
  initial,
  onSave,
  onClose,
}: {
  initial?: Gradient;
  onSave: (label: string, description: string, colorStart: string, colorEnd: string, bold: boolean) => Promise<void>;
  onClose: () => void;
}) {
  useBodyScrollLock();
  const [label, setLabel] = useState(initial?.label ?? "");
  const [description, setDescription] = useState(initial?.description ?? "");
  const [colorStart, setColorStart] = useState(initial?.colorStart ?? "#ff0000");
  const [colorEnd, setColorEnd] = useState(initial?.colorEnd ?? "#ff8800");
  const [bold, setBold] = useState(initial?.bold ?? false);
  const [busy, setBusy] = useState(false);
  const dialogRef = useRef<HTMLFormElement>(null);

  // Мягкая валидация hex: подсказка после выхода из поля, не сразу.
  const [colorsTouched, setColorsTouched] = useState(false);
  const startValid = isHexColor(colorStart);
  const endValid = isHexColor(colorEnd);
  const startError = colorsTouched && !startValid ? HEX_ERROR : undefined;
  const endError = colorsTouched && !endValid ? HEX_ERROR : undefined;

  // Dirty-guard: правки градиента не теряются от Escape/подложки (план 3.5/4.4).
  const dirty =
    label !== (initial?.label ?? "") ||
    description !== (initial?.description ?? "") ||
    colorStart.trim() !== (initial?.colorStart ?? "#ff0000") ||
    colorEnd.trim() !== (initial?.colorEnd ?? "#ff8800") ||
    bold !== (initial?.bold ?? false);

  const tryClose = useDirtyGuard({ isDirty: dirty, isBusy: busy, onClose });
  useDialogFocus(dialogRef, () => void tryClose());

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!label.trim() || !description.trim() || !startValid || !endValid) return;
    setBusy(true);
    try {
      await onSave(label.trim(), description.trim(), colorStart.trim(), colorEnd.trim(), bold);
      onClose();
    } catch {
      // toast is handled in parent
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="modal-backdrop" onClick={() => void tryClose()}>
      <form ref={dialogRef} className="modal cosmetic-modal" role="dialog" aria-modal="true" aria-labelledby="gradient-dialog-title" tabIndex={-1} onSubmit={submit} onClick={(e) => e.stopPropagation()}>
        <h3 id="gradient-dialog-title">{initial ? "Редактировать градиент" : "Создать градиент"}</h3>
        <Field label="Название">
          {(control) => (
            <FieldInput
              control={control}
              value={label}
              onChange={(e) => setLabel(e.target.value)}
              placeholder="напр. Огненный"
              autoFocus
              required
            />
          )}
        </Field>
        <Field label="Цвет начала (hex)" error={startError}>
          {(control) => (
            <FieldInput
              control={control}
              value={colorStart}
              onChange={(e) => setColorStart(e.target.value)}
              onBlur={() => setColorsTouched(true)}
              placeholder="#ff0000"
              required
            />
          )}
        </Field>
        <Field label="Описание">
          {(control) => (
            <textarea
              id={control.id}
              aria-describedby={control.describedBy}
              aria-invalid={control.invalid || undefined}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder="Как выглядит эта покраска"
              required
            />
          )}
        </Field>
        <Field label="Цвет конца (hex)" error={endError}>
          {(control) => (
            <FieldInput
              control={control}
              value={colorEnd}
              onChange={(e) => setColorEnd(e.target.value)}
              onBlur={() => setColorsTouched(true)}
              placeholder="#ff8800"
              required
            />
          )}
        </Field>
        <div className="cosmetic-form-preview">
          <Toggle checked={bold} onChange={setBold} label="Жирное начертание" disabled={busy} />
          <GradientSample
            label="StardustPlayer"
            colorStart={startValid ? colorStart.trim() : "#ff0000"}
            colorEnd={endValid ? colorEnd.trim() : "#ff8800"}
            bold={bold}
          />
        </div>
        <div className="modal-actions">
          <button type="button" onClick={() => void tryClose()} disabled={busy}>
            Отмена
          </button>
          <button className="primary" type="submit" disabled={busy || !label.trim() || !description.trim() || !startValid || !endValid}>
            {busy ? "Сохранение…" : "Сохранить"}
          </button>
        </div>
      </form>
    </div>
  );
}
