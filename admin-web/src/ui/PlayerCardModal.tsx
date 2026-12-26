// Модальное окно карточки игрока: Общее, Скин, Бейджи, Действия.
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api, ApiError } from "../api";
import type { Account, Badge, Gradient, PlayerStats } from "../types";
import { useBodyScrollLock } from "../ui/useBodyScrollLock";
import { SkinHead } from "../ui/SkinHead";
import { useConfirm, useToast } from "./feedback";
import { Button } from "./shadcn";
import { useDirtyGuard } from "./useDirtyGuard";
import { PlayerSkinTab } from "./PlayerSkinTab";
import { PlayerUsernameHistory } from "./PlayerUsernameHistory";
import { PlayerTelemetryTab } from "./PlayerTelemetryTab";
import { formatDateTime, formatPlaytime } from "../format";
import McEmoji from "../emoji/McEmoji";
import { McText, splitMcText } from "./McText";
import { IconClose } from "./icons";
import "./PlayerCardModal.css";

type Tab = "info" | "skin" | "badges" | "telemetry" | "actions";

// Порядок вкладок — единственный источник для tablist и стрелочной
// навигации (Left/Right/Home/End, план 9).
const TAB_ENTRIES = [
  ["info", "Общее"],
  ["skin", "Скин"],
  ["badges", "Бейджи"],
  ["telemetry", "Телеметрия"],
  ["actions", "Действия"],
] as const satisfies readonly [Tab, string][];
const TAB_KEYS = TAB_ENTRIES.map(([key]) => key) as readonly Tab[];

interface Props {
  account: Account;
  /** true, если карточка открыта на самом себе — блокируем снятие прав. */
  isSelf?: boolean;
  /** Уже загруженная статистика игрока (план 3.3: не рефетчить в InfoTab). */
  stats?: PlayerStats;
  onClose: () => void;
  onUpdated: (account: Account) => void;
  onDeleted: (uuid: string) => void;
}

export function PlayerCardModal({ account, isSelf = false, stats, onClose, onUpdated, onDeleted }: Props) {
  const [tab, setTab] = useState<Tab>("info");
  const titleId = useId();
  const panelId = useId();
  const tabRefs = useRef<Partial<Record<Tab, HTMLButtonElement | null>>>({});
  const closeRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  useBodyScrollLock();

  useEffect(() => {
    const previous = document.activeElement;
    closeRef.current?.focus({ preventScroll: true });
    return () => {
      if (previous instanceof HTMLElement && previous.isConnected) {
        previous.focus({ preventScroll: true });
      }
    };
  }, []);

  // Правки в вкладках Actions/Badges не должны теряться от случайного
  // Escape/подложки: карточка в целом закрывается через tryClose (план 4.4).
  // Сами вкладки хранят локальные черновики — см. dirty-колбэки ниже.
  const [infoDirty, setInfoDirty] = useState(false);
  const tryClose = useDirtyGuard({
    isDirty: infoDirty,
    onClose,
    body: "Изменения в карточке игрока не сохранены.",
  });

  // Смена вкладки размонтирует редактируемую вкладку: её черновик уже
  // не спасти закрытием карточки, поэтому сигнал dirty сбрасываем.
  function switchTab(next: Tab) {
    if (next === tab) return;
    setInfoDirty(false);
    setTab(next);
    if (panelRef.current) panelRef.current.scrollTop = 0;
  }

  // Автоматическая активация: фокус следует за выбранной вкладкой.
  function onTabsKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
    const keys = TAB_KEYS;
    const idx = keys.indexOf(tab);
    let next: Tab;
    switch (e.key) {
      case "ArrowRight": next = keys[(idx + 1) % keys.length]; break;
      case "ArrowLeft": next = keys[(idx - 1 + keys.length) % keys.length]; break;
      case "Home": next = keys[0]; break;
      case "End": next = keys[keys.length - 1]; break;
      default: return;
    }
    e.preventDefault();
    switchTab(next);
    tabRefs.current[next]?.focus();
  }

  function onDialogKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
    if (e.key === "Escape") {
      e.stopPropagation();
      void tryClose();
    }
    if (e.key !== "Tab" || e.defaultPrevented) return;

    // summary — нативный контрол; скрытые строки закрытой истории и
    // неактивные вкладки не должны попадать в цикл фокуса.
    const focusable = [...e.currentTarget.querySelectorAll<HTMLElement>(
      "button, input:not([type=hidden]), select, textarea, a[href], summary, [tabindex]",
    )].filter((el) => !el.matches(":disabled, [tabindex='-1']") && el.getClientRects().length > 0);
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (e.shiftKey && e.target === first && last) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && e.target === last && first) {
      e.preventDefault();
      first.focus();
    }
  }

  // Подложка привязана к экрану, а не к анимируемому контейнеру страницы.
  return createPortal(
    <div className="player-card-backdrop" onClick={(e) => {
      e.stopPropagation();
      if (e.target === e.currentTarget) void tryClose();
    }}>
      <div
        className="player-card-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        onKeyDown={onDialogKeyDown}
      >
        {/* Шапка */}
        <header className="pc-head">
          <div className="pc-head__avatar">
            <SkinHead uuid={account.uuid} username={account.username} size={48} />
          </div>
          <div className="pc-head__text">
            {/* Ник — контент игрока: эмодзи рисуем пиксель-глифами. */}
            <h2 className="pc-head__name" id={titleId}><McText text={account.username} /></h2>
            <div className="pc-head__uuid">{account.uuid}</div>
          </div>
          <button ref={closeRef} type="button" className="pc-close" onClick={() => void tryClose()} aria-label="Закрыть карточку игрока">
            <IconClose size={20} />
          </button>
        </header>

        {/* Вкладки — tablist: стрелки/Home/End перебирают вкладки,
            неактивные уходят из tab-порядка (классический паттерн ARIA). */}
        <div
          className="pc-tabs"
          role="tablist"
          aria-label="Разделы карточки игрока"
          onKeyDown={onTabsKeyDown}
        >
          {TAB_ENTRIES.map(([key, label]) => {
            const selected = tab === key;
            return (
              <button
                key={key}
                type="button"
                role="tab"
                ref={(el) => { tabRefs.current[key] = el; }}
                id={`${panelId}-${key}`}
                aria-selected={selected}
                aria-controls={panelId}
                tabIndex={selected ? 0 : -1}
                className={"pc-tab" + (selected ? " active" : "")}
                onClick={() => switchTab(key)}
              >
                {label}
              </button>
            );
          })}
        </div>

        {/* Контент — единая панель вкладок (role=tabpanel). */}
        <div
          ref={panelRef}
          className="pc-body"
          role="tabpanel"
          id={panelId}
          aria-labelledby={`${panelId}-${tab}`}
          tabIndex={0}
        >
          {tab === "info" && (
            <InfoTab account={account} stats={stats} />
          )}
          {tab === "skin" && (
            <PlayerSkinTab account={account} onUpdated={onUpdated} />
          )}
          {tab === "badges" && (
            <BadgesTab account={account} onDirtyChange={setInfoDirty} />
          )}
          {tab === "telemetry" && (
            <PlayerTelemetryTab uuid={account.uuid} />
          )}
          {tab === "actions" && (
            <ActionsTab
              account={account}
              isSelf={isSelf}
              onDirtyChange={setInfoDirty}
              onClose={onClose}
              onUpdated={onUpdated}
              onDeleted={onDeleted}
            />
          )}
        </div>
      </div>
    </div>,
    document.body,
  );
}

// ─── Вкладка «Общее» ───

function InfoTab({ account, stats }: { account: Account; stats?: PlayerStats }) {
  return (
    <div className="pc-info">
      <dl className="pc-facts">
        <div>
          <dt>Роль</dt>
          <dd>{account.isAdmin ? "Администратор" : "Игрок"}</dd>
        </div>
        <div>
          <dt>Telegram</dt>
          <dd>{account.telegramLinked ? "Привязан" : "Не привязан"}</dd>
        </div>
        <div>
          <dt>Бан</dt>
          <dd className={account.banned ? "pc-facts__danger" : undefined}>
            {!account.banned ? "Нет" : account.bannedUntil ? (
              <>До <time dateTime={account.bannedUntil}>{formatDateTime(account.bannedUntil)}</time></>
            ) : "Навсегда"}
          </dd>
        </div>
        {account.banned && (
          <div>
            <dt>Причина бана</dt>
            <dd>{account.banReason ?? "Не указана"}</dd>
          </div>
        )}
        {stats ? (
          <>
            <div>
              <dt>Время в игре</dt>
              <dd>{formatPlaytime(stats.playtimeSeconds)}</dd>
            </div>
            <div>
              <dt>Последний заход</dt>
              <dd>{stats.lastJoinedAt ? (
                <time dateTime={stats.lastJoinedAt}>{formatDateTime(stats.lastJoinedAt)}</time>
              ) : "Нет данных"}</dd>
            </div>
          </>
        ) : (
          <div>
            <dt>Статистика</dt>
            <dd>Недоступна</dd>
          </div>
        )}
      </dl>
      <PlayerUsernameHistory key={account.uuid} uuid={account.uuid} />
    </div>
  );
}

// ─── Вкладка «Бейджи» ───

function BadgesTab({
  account,
  onDirtyChange,
}: {
  account: Account;
  /** Сообщает карточке, есть ли несохранённые правки (dirty-guard). */
  onDirtyChange: (dirty: boolean) => void;
}) {
  const toast = useToast();
  const [data, setData] = useState<{
    availableBadges: Badge[];
    availableGradients: Gradient[];
    ownedBadgeIds: number[];
    ownedGradientIds: number[];
    activeBadgeId: number | null;
    activeGradientId: number | null;
    pristine: { ownedBadgeIds: number[]; ownedGradientIds: number[]; activeBadgeId: number | null; activeGradientId: number | null };
  } | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const c = await api.getAccountCustomization(account.uuid);
      const pristine = {
        ownedBadgeIds: c.ownedBadgeIds ?? (c.activeBadgeId != null ? [c.activeBadgeId] : []),
        ownedGradientIds: c.ownedGradientIds ?? (c.activeGradientId != null ? [c.activeGradientId] : []),
        activeBadgeId: c.activeBadgeId,
        activeGradientId: c.activeGradientId,
      };
      setData({
        availableBadges: c.availableBadges,
        availableGradients: c.availableGradients,
        ownedBadgeIds: pristine.ownedBadgeIds,
        ownedGradientIds: pristine.ownedGradientIds,
        activeBadgeId: pristine.activeBadgeId,
        activeGradientId: pristine.activeGradientId,
        pristine,
      });
    } catch (err) {
      setError(err instanceof ApiError ? err.message : "Не удалось загрузить кастомизацию");
    } finally {
      setLoading(false);
    }
  }, [account.uuid]);

  useEffect(() => { load(); }, [load]);

  // Dirty для карточки: черновики галочек/активных пунктов против серверных.
  const dirty = useMemo(() => {
    if (!data) return false;
    const same = (a: number[], b: number[]) =>
      a.length === b.length && a.every((x) => b.includes(x));
    return (
      !same(data.ownedBadgeIds, data.pristine.ownedBadgeIds) ||
      !same(data.ownedGradientIds, data.pristine.ownedGradientIds) ||
      data.activeBadgeId !== data.pristine.activeBadgeId ||
      data.activeGradientId !== data.pristine.activeGradientId
    );
  }, [data]);

  useEffect(() => { onDirtyChange(dirty); }, [dirty, onDirtyChange]);

  async function toggleBadge(id: number) {
    if (!data) return;
    const owned = data.ownedBadgeIds.includes(id);
    const next = owned
      ? data.ownedBadgeIds.filter((x) => x !== id)
      : [...data.ownedBadgeIds, id];
    setData({
      ...data,
      ownedBadgeIds: next,
      activeBadgeId: data.activeBadgeId === id && owned ? null : data.activeBadgeId,
    });
  }

  async function toggleGradient(id: number) {
    if (!data) return;
    const owned = data.ownedGradientIds.includes(id);
    const next = owned
      ? data.ownedGradientIds.filter((x) => x !== id)
      : [...data.ownedGradientIds, id];
    setData({
      ...data,
      ownedGradientIds: next,
      activeGradientId: data.activeGradientId === id && owned ? null : data.activeGradientId,
    });
  }

  async function save() {
    if (!data) return;
    setSaving(true);
    try {
      await api.setAccountBadges(account.uuid, data.ownedBadgeIds);
      await api.setAccountGradients(account.uuid, data.ownedGradientIds);
      await api.setAccountActive(account.uuid, data.activeBadgeId, data.activeGradientId);
      // Сдвигаем baseline на только что сохранённые значения: иначе dirty
      // остаётся true и карточка при закрытии спрашивает о «несохранённых»
      // правках. Функциональный setData — чтобы не затереть правки, сделанные
      // во время запроса (тогда разница с baseline честно останется).
      const saved = {
        ownedBadgeIds: data.ownedBadgeIds,
        ownedGradientIds: data.ownedGradientIds,
        activeBadgeId: data.activeBadgeId,
        activeGradientId: data.activeGradientId,
      };
      setData((prev) => (prev ? { ...prev, pristine: saved } : prev));
      toast.success("Бейджи и кастомизация сохранены");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось сохранить бейджи");
    } finally {
      setSaving(false);
    }
  }

  if (loading || !data) {
    if (error) {
      return (
        <div style={{ padding: 16, display: "flex", flexDirection: "column", gap: 10 }}>
          <p className="muted" style={{ margin: 0 }}>{error}</p>
          <button className="secondary" onClick={() => void load()} style={{ alignSelf: "flex-start" }}>
            Повторить
          </button>
        </div>
      );
    }
    return <div className="muted" style={{ padding: 16 }}><span className="spinner" /> Загрузка…</div>;
  }

  const activeBadge = data.availableBadges.find((b) => b.id === data.activeBadgeId);
  const activeGradient = data.availableGradients.find((g) => g.id === data.activeGradientId);

  return (
    <div className="pc-badges">
      {/* Бейджи — чекбоксы + radio для активного */}
      <div className="pc-section">
        <div className="pc-section-title">Бейджи</div>
        {data.availableBadges.length === 0 ? (
          <p className="muted" style={{ fontSize: 13 }}>Бейджей пока нет. Создайте в разделе «Кастомизация».</p>
        ) : (
          <div className="pc-check-grid">
            {data.availableBadges.map((b) => {
              const owned = data.ownedBadgeIds.includes(b.id);
              const active = data.activeBadgeId === b.id;
              return (
                <label key={b.id} className={"pc-check" + (owned ? " checked" : "")}>
                  <input
                    type="checkbox"
                    checked={owned}
                    onChange={() => toggleBadge(b.id)}
                  />
                  <span data-bold={b.bold}><McEmoji char={b.emoji} /></span>
                  <span className="pc-check-label" data-bold={b.bold}><McText text={b.label} /></span>
                  {owned && (
                    <button
                      type="button"
                      className={"pc-active-toggle" + (active ? " active" : "")}
                      aria-pressed={active}
                      aria-label={`Активный бейдж: ${b.label}`}
                      title={active ? "Активный бейдж" : "Сделать активным"}
                      onClick={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        setData({ ...data, activeBadgeId: active ? null : b.id });
                      }}
                    >
                      <span className="pc-active-toggle__dot" aria-hidden="true" />
                    </button>
                  )}
                </label>
              );
            })}
          </div>
        )}
      </div>

      {/* Градиенты — чекбоксы + radio для активного */}
      <div className="pc-section">
        <div className="pc-section-title">Градиенты</div>
        {data.availableGradients.length === 0 ? (
          <p className="muted" style={{ fontSize: 13 }}>Градиентов пока нет. Создайте в разделе «Кастомизация».</p>
        ) : (
          <div className="pc-check-grid">
            {data.availableGradients.map((g) => {
              const owned = data.ownedGradientIds.includes(g.id);
              const active = data.activeGradientId === g.id;
              return (
                <label key={g.id} className={"pc-check" + (owned ? " checked" : "")}>
                  <input
                    type="checkbox"
                    checked={owned}
                    onChange={() => toggleGradient(g.id)}
                  />
                  <span
                    className="pc-check-swatch"
                    style={{ background: `linear-gradient(90deg, ${g.colorStart}, ${g.colorEnd})` }}
                  />
                  <span className="pc-check-label" data-bold={g.bold}><McText text={g.label} /></span>
                  {owned && (
                    <button
                      type="button"
                      className={"pc-active-toggle" + (active ? " active" : "")}
                      aria-pressed={active}
                      aria-label={`Активный градиент: ${g.label}`}
                      title={active ? "Активный градиент" : "Сделать активным"}
                      onClick={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        setData({ ...data, activeGradientId: active ? null : g.id });
                      }}
                    >
                      <span className="pc-active-toggle__dot" aria-hidden="true" />
                    </button>
                  )}
                </label>
              );
            })}
          </div>
        )}
      </div>

      {/* Превью */}
      <div className="pc-preview">
        <span style={{ fontSize: 12, color: "var(--muted)" }}>Превью:</span>
        <span>
          {activeBadge && (
            <span data-bold={activeBadge.bold}>
              <McEmoji char={activeBadge.emoji} style={{ color: activeBadge.color }} />
            </span>
          )}
          <span data-bold={activeGradient?.bold} style={activeGradient ? undefined : { fontWeight: 600 }}>
            {splitMcText(account.username).map((part, index) =>
              typeof part === "string" && activeGradient ? (
                <span
                  key={index}
                  style={{
                    background: `linear-gradient(90deg, ${activeGradient.colorStart}, ${activeGradient.colorEnd})`,
                    WebkitBackgroundClip: "text",
                    WebkitTextFillColor: "transparent",
                  }}
                >
                  {part}
                </span>
              ) : part,
            )}
          </span>
        </span>
      </div>

      <button className="primary" disabled={saving} onClick={save}>
        {saving ? "Сохранение…" : "Сохранить"}
      </button>
    </div>
  );
}

// ─── Вкладка «Действия» ───

function ActionsTab({
  account,
  isSelf = false,
  onDirtyChange,
  onClose,
  onUpdated,
  onDeleted,
}: {
  account: Account;
  isSelf?: boolean;
  /** Сообщает карточке, есть ли несохранённые правки (dirty-guard). */
  onDirtyChange: (dirty: boolean) => void;
  onClose: () => void;
  onUpdated: (a: Account) => void;
  onDeleted: (uuid: string) => void;
}) {
  const confirm = useConfirm();
  const toast = useToast();
  const fieldId = useId();
  const [busy, setBusy] = useState(false);
  const [username, setUsername] = useState(account.username);
  const [password, setPassword] = useState("");
  const [banReason, setBanReason] = useState("");
  const [banMode, setBanMode] = useState<"forever" | "temporary">("forever");
  const [banDuration, setBanDuration] = useState("1");
  const [banDurationUnit, setBanDurationUnit] = useState<"hours" | "days" | "weeks">("days");
  // Черновики наигранного времени: пустая строка = «убрать» → сервер примет 0 сек.
  const [playtimeDraft, setPlaytimeDraft] = useState("");

  // Черновики полей — сигнал карточке для dirty-guard (план 4.4).
  const dirty =
    username.trim() !== account.username ||
    password.length > 0 ||
    banReason.trim().length > 0 ||
    banMode !== "forever" ||
    banDuration !== "1";
  useEffect(() => { onDirtyChange(dirty); }, [dirty, onDirtyChange]);

  async function handleRename(e: React.FormEvent) {
    e.preventDefault();
    const next = username.trim();
    if (!next || next === account.username) return;
    setBusy(true);
    try {
      onUpdated(await api.renameAccount(account.uuid, next));
      // Черновик синхронизируем с сохранённым ником: хвостовые пробелы
      // иначе оставляли бы dirty=true после успешного сохранения.
      setUsername(next);
      toast.success("Ник изменен");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось выполнить действие");
    } finally {
      setBusy(false);
    }
  }

  async function handleSetPlaytime(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      const val = playtimeDraft.trim();
      if (val === "") {
        // Пустое поле → обнуляем время до нуля
        await api.updatePlaytime(account.uuid, 0);
        toast.success("Наигранное время обнулено");
      } else {
        const seconds = Number.parseInt(val, 10);
        if (!Number.isFinite(seconds) || seconds < 0) return;
        await api.updatePlaytime(account.uuid, seconds);
        toast.success(`Наигранное время установлено: ${seconds} сек`);
      }
      setPlaytimeDraft("");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось применить наигранное время");
    } finally {
      setBusy(false);
    }
  }

  async function handleResetPassword(e: React.FormEvent) {
    e.preventDefault();
    if (password.length < 6) return;
    setBusy(true);
    try {
      await api.setPassword(account.uuid, password);
      toast.success("Пароль сброшен");
      setPassword("");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось выполнить действие");
    } finally {
      setBusy(false);
    }
  }

  async function doSetRole() {
    const makeAdmin = !account.isAdmin;
    const ok = await confirm({
      title: makeAdmin ? "Выдать права администратора?" : "Снять права администратора?",
      body: makeAdmin 
        ? `Вы действительно хотите сделать игрока ${account.username} администратором?` 
        : `Вы действительно хотите снять права администратора с ${account.username}?`,
      confirmText: makeAdmin ? "Сделать админом" : "Снять права",
      danger: !makeAdmin,
    });
    if (!ok) return;
    setBusy(true);
    try {
      onUpdated(await api.setRole(account.uuid, makeAdmin ? "admin" : "user"));
      toast.success(makeAdmin ? "Права администратора выданы" : "Права администратора сняты");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось выполнить действие");
    } finally {
      setBusy(false);
    }
  }

  async function handleBan(e: React.FormEvent) {
    e.preventDefault();
    const durationSecs = banMode === "temporary" ? banDurationSeconds(banDuration, banDurationUnit) : undefined;
    if (banMode === "temporary" && !durationSecs) {
      toast.error("Укажите срок бана больше нуля");
      return;
    }
    const durationText = durationSecs ? `Срок: ${banDuration} ${unitLabel(banDurationUnit)}.` : "Бан навсегда.";
    const ok = await confirm({
      title: `Забанить игрока ${account.username}?`,
      body: `${durationText} ${banReason ? `Причина: ${banReason}` : "Без указания причины."}`,
      confirmText: "Забанить",
      danger: true,
    });
    if (!ok) return;
    setBusy(true);
    try {
      onUpdated(await api.banAccount(account.uuid, { durationSecs, reason: banReason.trim() || undefined }));
      toast.success("Игрок забанен");
      setBanReason("");
      setBanMode("forever");
      setBanDuration("1");
      setBanDurationUnit("days");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось выполнить действие");
    } finally {
      setBusy(false);
    }
  }

  async function handleUnban() {
    const ok = await confirm({
      title: `Разбанить игрока ${account.username}?`,
      body: "Игрок снова сможет заходить на сервер.",
      confirmText: "Разбанить",
    });
    if (!ok) return;
    setBusy(true);
    try {
      onUpdated(await api.unbanAccount(account.uuid));
      toast.success("Бан снят");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось выполнить действие");
    } finally {
      setBusy(false);
    }
  }

  async function doDelete() {
    const ok = await confirm({
      title: `Удалить аккаунт ${account.username}?`,
      body: "Это действие необратимо. Будет удалена вся статистика и настройки игрока.",
      confirmText: "Удалить навсегда",
      danger: true,
    });
    if (!ok) return;
    setBusy(true);
    try {
      await api.deleteAccount(account.uuid);
      onDeleted(account.uuid);
      toast.success("Аккаунт удален");
      onClose();
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось выполнить действие");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="pc-actions-container">
      {/* Смена ника */}
      <form onSubmit={handleRename} className="pc-action-form">
        <div className="pc-action-field">
          <label htmlFor={`${fieldId}-username`}>Сменить ник</label>
          <input
            id={`${fieldId}-username`}
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            placeholder="Новый ник"
            disabled={busy}
          />
        </div>
        <button type="submit" disabled={busy || !username.trim() || username.trim() === account.username} className="primary">
          Изменить
        </button>
      </form>

      {/* Сброс пароля */}
      <form onSubmit={handleResetPassword} className="pc-action-form">
        <div className="pc-action-field">
          <label htmlFor={`${fieldId}-password`}>Сбросить пароль</label>
          <input
            id={`${fieldId}-password`}
            type="password"
            autoComplete="new-password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder="Новый пароль (от 6 символов)"
            disabled={busy}
          />
        </div>
        <button type="submit" disabled={busy || password.length < 6} className="primary">
          Сбросить
        </button>
      </form>

      {/* Управление правами и банами */}
      <div className="pc-role-actions">
        <button
          className="secondary"
          disabled={busy || (isSelf && account.isAdmin)}
          onClick={doSetRole}
          title={isSelf && account.isAdmin ? "Нельзя снять права администратора с самого себя" : undefined}
        >
          {account.isAdmin ? "Снять права админа" : "Сделать админом"}
        </button>

        {account.banned ? (
          <button className="secondary" disabled={busy} onClick={handleUnban}>
            Снять бан
          </button>
        ) : null}
      </div>

      {/* Редактор наигранного времени */}
      <form onSubmit={handleSetPlaytime} className="pc-action-form pc-action-form--stacked">
        <label className="pc-section-title" htmlFor={`${fieldId}-playtime`}>Наигранное время</label>
        <p className="muted pc-action-note" id={`${fieldId}-playtime-note`}>
          Установите абсолютное время в секундах. Пустое значение обнулит счётчик.
          После синхронизации из SFTP время будет перезаписано.
        </p>
        <div className="pc-playtime-inputs">
          <input
            id={`${fieldId}-playtime`}
            aria-describedby={`${fieldId}-playtime-note`}
            type="number"
            min="0"
            step="1"
            value={playtimeDraft}
            onChange={(e) => setPlaytimeDraft(e.target.value)}
            placeholder="секунды"
            disabled={busy}
          />
          <button type="submit" disabled={busy || playtimeDraft === ""} className="primary">
            Применить
          </button>
        </div>
      </form>

      {!account.banned && (
        <form onSubmit={handleBan} className="pc-ban-form">
          {account.isAdmin && (
            <p className="muted pc-action-note">
              Администратора нельзя забанить/удалить — сначала снимите права.
            </p>
          )}
          <div className="pc-ban-radios" role="group" aria-label="Тип бана">
            <label className="checkbox-row">
              <input
                type="radio"
                name={`${fieldId}-ban-mode`}
                checked={banMode === "forever"}
                onChange={() => setBanMode("forever")}
                disabled={busy || account.isAdmin}
              />
              <span>Навсегда</span>
            </label>
            <label className="checkbox-row">
              <input
                type="radio"
                name={`${fieldId}-ban-mode`}
                checked={banMode === "temporary"}
                onChange={() => setBanMode("temporary")}
                disabled={busy || account.isAdmin}
              />
              <span>Временно</span>
            </label>
          </div>

          {banMode === "temporary" && (
            <div className="pc-action-form">
              <div className="pc-action-field">
                <label htmlFor={`${fieldId}-duration`}>Срок</label>
                <input
                  id={`${fieldId}-duration`}
                  type="number"
                  min="1"
                  step="1"
                  value={banDuration}
                  onChange={(e) => setBanDuration(e.target.value)}
                  disabled={busy || account.isAdmin}
                />
              </div>
              <div className="pc-action-field">
                <label htmlFor={`${fieldId}-unit`}>Единицы</label>
                <select
                  id={`${fieldId}-unit`}
                  value={banDurationUnit}
                  onChange={(e) => setBanDurationUnit(e.target.value as "hours" | "days" | "weeks")}
                  disabled={busy || account.isAdmin}
                >
                  <option value="hours">часов</option>
                  <option value="days">дней</option>
                  <option value="weeks">недель</option>
                </select>
              </div>
            </div>
          )}

          <div className="pc-action-form">
          <div className="pc-action-field">
            <label htmlFor={`${fieldId}-ban-reason`}>Забанить игрока</label>
            <input
              id={`${fieldId}-ban-reason`}
              value={banReason}
              onChange={(e) => setBanReason(e.target.value)}
              placeholder="Причина бана (необязательно)"
              disabled={busy || account.isAdmin}
            />
          </div>
          {/* Destructive-словарь — tinted sd-button (план 1.2):
              danger-solid остаётся только внутри ConfirmDialog. */}
          <Button type="submit" variant="destructive" disabled={busy || account.isAdmin} className="pc-ban-submit">
            Забанить
          </Button>
          </div>
        </form>
      )}

      {/* Удаление аккаунта */}
      <div className="pc-danger-zone">
        {account.isAdmin && (
          <p className="muted pc-action-note pc-action-note--block">
            Администратора нельзя забанить/удалить — сначала снимите права.
          </p>
        )}
        <Button
          variant="destructive"
          disabled={busy || account.isAdmin}
          onClick={doDelete}
          className="pc-delete-btn"
        >
          Удалить аккаунт
        </Button>
      </div>
    </div>
  );
}

function banDurationSeconds(value: string, unit: "hours" | "days" | "weeks"): number | undefined {
  const amount = Number.parseInt(value, 10);
  if (!Number.isFinite(amount) || amount <= 0) return undefined;
  const multiplier = unit === "hours" ? 3600 : unit === "days" ? 86_400 : 604_800;
  return amount * multiplier;
}

function unitLabel(unit: "hours" | "days" | "weeks"): string {
  return unit === "hours" ? "час(ов)" : unit === "days" ? "день/дней" : "неделя/недель";
}
