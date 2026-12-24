import { lazy, Suspense, useEffect, useRef, useState } from "react";
import type { BanInfo, MaintenanceStatus, PlayerProfile, PlayerStats, Progress, Settings } from "../types";
import { accountInfo, abortBuild, currentProfile, getBuildSummary, getMaintenanceStatus, getNewsHighlight, getSettings, getStats, getPlayerSkin, onStatsUpdated, openExternal, playGame, markNewsSeen, type BuildSummary, type CrashAiVerdict } from "../api";
import { formatBytes } from "../format";
import { escapeRecentlyConsumed } from "../escapeGuard";
import { useDelayedUnmount } from "../useDelayedUnmount";
import { hasUnviewedNew } from "../whatsNew";
import { useSkin } from "../skin";
import FaceAvatar from "./FaceAvatar";
import type { BuildTab } from "./BuildModal";
import CrashVerdictBody, { SEVERITY_LABELS } from "./CrashVerdictBody";
import MinecraftNickname from "./MinecraftNickname";
import McText from "./McText";
import { SvgIcon, ICONS } from "./SvgIcon";

const SkinViewer3D = lazy(() => import("./SkinViewer3D"));
const CustomizeModal = lazy(() => import("./CustomizeModal"));
const BuildModal = lazy(() => import("./BuildModal"));

// Сохраняем ID запуска и статус техработ между переходами на экран настроек и обратно.
let activeLaunchId: string | null = null;
let lastMaintenanceStatus: MaintenanceStatus | null = null;
const SERVER_HOST = "play.stardust-mc.xyz";
const SERVER_STATUS_INTERVAL = 60_000;
const ACCOUNT_STATUS_INTERVAL = 60_000;

type ServerSamplePlayer = { name: string; id: string };

/** Не опрашиваем сервер в скрытом окне; при возвращении обновляем данные сразу. */
function pollWhileVisible(task: () => Promise<void>, interval: number): () => void {
  let timer: ReturnType<typeof setInterval> | undefined;
  let inFlight = false;
  let refreshPending = false;
  let stopped = false;

  async function refresh() {
    if (stopped || document.hidden) return;
    if (inFlight) {
      refreshPending = true;
      return;
    }
    refreshPending = false;
    inFlight = true;
    try {
      await task();
    } finally {
      inFlight = false;
      if (refreshPending && !stopped && !document.hidden) {
        refreshPending = false;
        void refresh();
      }
    }
  }

  function onVisibilityChange() {
    if (timer !== undefined) clearInterval(timer);
    timer = undefined;
    if (!document.hidden) {
      void refresh();
      timer = setInterval(() => void refresh(), interval);
    }
  }

  document.addEventListener("visibilitychange", onVisibilityChange);
  onVisibilityChange();
  return () => {
    stopped = true;
    if (timer !== undefined) clearInterval(timer);
    document.removeEventListener("visibilitychange", onVisibilityChange);
  };
}

/** Цвет индикатора пинга: изумруд <80мс, amber <200мс, coral иначе. */
function pingColor(ping: number | null): string {
  if (ping == null) return "var(--muted)";
  if (ping < 80) return "var(--emerald)";
  if (ping < 200) return "var(--amber)";
  return "var(--coral)";
}

interface Props {
  profile: PlayerProfile;
  progress: Progress | null;
  running: boolean;
  busy: boolean;
  /** AI-вердикт по последнему крашу (null — краша не было/разбор выключен). */
  crashVerdict: CrashAiVerdict | null;
  onDismissCrashVerdict: () => void;
  onProgressChange: (p: Progress | null) => void;
  onRunningChange: (r: boolean) => void;
  onOpenSettings: (section?: "game" | "account" | "logs") => void;
  onOpenNews: () => void;
  onLogout: () => void;
  onProfileChange?: (profile: PlayerProfile) => void;
}

export default function MainScreen({
  profile,
  progress,
  running,
  busy,
  crashVerdict,
  onDismissCrashVerdict,
  onProgressChange,
  onRunningChange,
  onOpenSettings,
  onOpenNews,
  onLogout,
  onProfileChange,
}: Props) {
  const { skin } = useSkin();
  // Кружок «новое» на кнопке «Кастомизация»: гаснет, когда просмотрены
  // все новинки (открыты все вкладки из списка whatsNew).
  const [customNew, setCustomNew] = useState(hasUnviewedNew());
  const [skinOpen, setSkinOpen] = useState(false);
  // Exit-анимация кастомизации: DOM удерживается на время закрытия,
  // классы --closing (см. модальный блок styles.css) успевают отыграть.
  const customizeModal = useDelayedUnmount(skinOpen);

  // Перечитываем отметки просмотра при открытии/закрытии модалки:
  // вкладки внутри могли закрыть свои кружки.
  useEffect(() => {
    setCustomNew(hasUnviewedNew());
  }, [skinOpen]);
  const [stats, setStats] = useState<PlayerStats | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [serverOnline, setServerOnline] = useState<boolean | null>(null);
  const [serverPlayers, setServerPlayers] = useState<number | null>(null);
  const [serverMax, setServerMax] = useState<number | null>(null);
  const [serverPing, setServerPing] = useState<number | null>(null);
  const [serverSample, setServerSample] = useState<ServerSamplePlayer[]>([]);
  const [maintenance, setMaintenance] = useState(lastMaintenanceStatus);
  const maintenanceEnabled = maintenance?.enabled === true;
  const [playersOpen, setPlayersOpen] = useState(false);
  const [windowFocused, setWindowFocused] = useState(true);
  const [ban, setBan] = useState<BanInfo | null>(profile.ban ?? null);
  const [news, setNews] = useState<import("../types").NewsHighlight | null>(null);
  const [newsUnread, setNewsUnread] = useState(false);
  // Экран «Сборка»: вкладки моды/краши/шейдеры (открывается с карточки).
  const [buildOpen, setBuildOpen] = useState(false);
  const [buildTab, setBuildTab] = useState<BuildTab>("mods");
  // Exit-анимация экрана сборки: DOM удерживается на время закрытия,
  // класс --closing успевает отыграть (тот же паттерн, что у кастомизации).
  const buildModal = useDelayedUnmount(buildOpen);
  const [buildSummary, setBuildSummary] = useState<BuildSummary | null>(null);

  const playLockRef = useRef(false);

  // Не перехватываем клавиши полей, кнопок или открытых модальных окон.
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (e.defaultPrevented || e.repeat || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
      const target = e.target as HTMLElement | null;
      if (target?.closest('input, textarea, select, button, a, [contenteditable="true"]')) return;
      if (document.querySelector('.modal-overlay, .update-overlay, .crash-verdict-overlay, [aria-modal="true"]')) return;
      // При анимированном переходе старый экран остаётся смонтированным.
      if (document.querySelector('.screen-exit-left .main, .screen-exit-right .main, .screen-exit-up .main, .screen-exit-down .main')) return;
      if (e.key === "Enter" && !busy && !ban) {
        e.preventDefault();
        void handlePlay();
      } else if (e.key === "Escape" && busy && activeLaunchId) {
        // «esc-esc»: если только что закрыли экран-настройки (настройки,
        // «Сборка», новости) по Escape — это нажатие на главный экран
        // ещё «догоняет» выход, сборку не трогаем. Осознанный повторный
        // Escape на главном останавливает сборку как раньше.
        if (escapeRecentlyConsumed()) return;
        e.preventDefault();
        void abortBuild(activeLaunchId).catch((err) => {
          onProgressChange({ phase: "error", label: String(err), fraction: null });
        });
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  });

  // Загружаем статистику, настройки и число модов сборки при монтировании.
  useEffect(() => {
    getStats().then(setStats).catch(() => undefined);
    getSettings().then(setSettings).catch(() => undefined);
    getNewsHighlight().then((highlight) => {
      setNews(highlight);
      const seen = profile.newsSeenAt || localStorage.getItem("launcher.news.seen");
      setNewsUnread(Boolean(highlight.latestUpdatedAt && seen !== highlight.latestUpdatedAt));
    }).catch(() => undefined);
  }, []);

  // При входе и после закрытия сборки обновляем только счётчики карточки.
  useEffect(() => {
    if (buildOpen) return;
    let active = true;
    getBuildSummary().then((summary) => {
      if (active) setBuildSummary(summary);
    }).catch(() => undefined);
    return () => { active = false; };
  }, [buildOpen]);

  useEffect(() => {
    if (news?.latestUpdatedAt) {
      const seen = profile.newsSeenAt || localStorage.getItem("launcher.news.seen");
      setNewsUnread(Boolean(seen !== news.latestUpdatedAt));
    }
  }, [profile.newsSeenAt, news]);

  useEffect(() => {
    setBan(profile.ban ?? null);
  }, [profile.ban]);

  useEffect(() => {
    async function refreshAccountStatus() {
      try {
        const info = await accountInfo();
        setBan(info.ban ?? info.profile.ban ?? null);
      } catch {
        // Не мешаем запуску лаунчера, если статус временно недоступен.
      }
    }
    return pollWhileVisible(refreshAccountStatus, ACCOUNT_STATUS_INTERVAL);
  }, []);

  // Обновляем статистику только при переходе от запущенной игры к остановленной.
  const wasRunningRef = useRef(running);
  useEffect(() => {
    const wasRunning = wasRunningRef.current;
    wasRunningRef.current = running;
    if (wasRunning && !running) {
      playLockRef.current = false;
      getStats().then(setStats).catch(() => undefined);
    }
  }, [running]);

  // Слушаем фокус окна Tauri — скрываем модель при сворачивании.
  useEffect(() => {
    let unlistenFn: (() => void) | null = null;
    async function setup() {
      try {
        const { getCurrentWindow } = await import("@tauri-apps/api/window");
        const win = getCurrentWindow();
        const unlisten = await win.onFocusChanged(({ payload: focused }) => {
          setWindowFocused(focused);
        });
        unlistenFn = unlisten;
      } catch {
        // Не Tauri — пропускаем.
      }
    }
    void setup();
    return () => unlistenFn?.();
  }, []);

  // Слушаем фоновое обновление статистики с бэкенда (каждые 15 мин).
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    onStatsUpdated((s) => setStats(s)).then((fn) => { unlisten = fn; });
    return () => unlisten?.();
  }, []);

  // Статус техработ имеет приоритет над TCP-пингом в том же цикле опроса.
  useEffect(() => {
    let active = true;

    async function checkServer() {
      // 404 от старого бэкенда и временные ошибки не сбрасывают известный статус.
      const status = await getMaintenanceStatus().catch(() => null);
      if (!active) return;
      if (status !== null) lastMaintenanceStatus = status;
      setMaintenance(lastMaintenanceStatus);
      if (lastMaintenanceStatus?.enabled) {
        // После техработ показываем свежий результат пинга, а не старый онлайн.
        setServerOnline(null);
        setServerPlayers(null);
        setServerMax(null);
        setServerPing(null);
        setServerSample((sample) => sample.length ? [] : sample);
        return;
      }

      try {
        const mod = await import("@tauri-apps/api/core");
        const result = await (mod.invoke as (cmd: string, args?: Record<string, unknown>) => Promise<{ online: boolean; players: number | null; max: number | null; ping: number | null; sample: ServerSamplePlayer[] }>)(
          "ping_minecraft_server",
          { host: SERVER_HOST },
        );
        if (!active) return;
        setServerOnline(result.online);
        setServerPlayers(result.players);
        setServerMax(result.max);
        setServerPing(result.ping ?? null);
        setServerSample(result.sample || []);
      } catch {
        if (!active) return;
        setServerOnline(null);
        setServerPlayers(null);
        setServerSample([]);
      }
    }
    const stopPolling = pollWhileVisible(checkServer, SERVER_STATUS_INTERVAL);
    return () => {
      active = false;
      stopPolling();
    };
  }, []);

  useEffect(() => {
    if (!playersOpen) return;

    function handleKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape") setPlayersOpen(false);
    }

    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [playersOpen]);

  useEffect(() => {
    if (!serverOnline || maintenanceEnabled) setPlayersOpen(false);
  }, [serverOnline, maintenanceEnabled]);

  async function handlePlay() {
    if (playLockRef.current || busy || ban) {
      if (ban && !busy) {
        onProgressChange({ phase: "error", label: banPlayMessage(ban), fraction: null });
      }
      return;
    }
    playLockRef.current = true;
    const launchId = `${Date.now()}-${Math.random().toString(36).slice(2)}`;
    activeLaunchId = launchId;
    // Новый запуск — прошлый вердикт больше не актуален.
    onDismissCrashVerdict();
    onProgressChange({ phase: "checking", label: "Готовим игру…", fraction: null });
    try {
      await playGame(launchId);
      onRunningChange(true);
      onProgressChange({ phase: "running", label: "Игра запущена", fraction: null });
    } catch (err) {
      playLockRef.current = false;
      onProgressChange({
        phase: "error",
        label: err instanceof Error ? err.message : String(err),
        fraction: null,
      });
    }
  }

  return (
    <div className="main">
      <header
        className="main__header"
        data-tauri-drag-region="deep"
      >
        <button
          type="button"
          className="account account--link"
          onClick={() => onOpenSettings("account")}
          title="Настройки аккаунта"
        >
          <div className="account__avatar account__avatar--skin">
            <FaceAvatar dataUrl={skin.dataUrl} size={42} />
          </div>
          <div className="account__info">
            <div className="account__name nick-display">
              <MinecraftNickname
                name={profile.name}
                badge={profile.activeBadge}
                gradient={profile.activeGradient}
              />
            </div>
            <div className="account__id muted">{shortId(profile.id)}</div>
          </div>
        </button>
        <div className="main__actions">
          <button className="btn btn--ghost" onClick={() => onOpenSettings()}>
            Настройки
          </button>
          <button className="btn btn--ghost" onClick={onLogout}>
            Выйти
          </button>
        </div>
      </header>

      <section className="main__hero stagger">
        <div className="hero__skin stagger-item">
          {settings?.show3dModel !== false ? (
            running || customizeModal.shouldRender ? (
              // Во время игры или кастомизации освобождаем буферы и текстуры hero.
              <div style={{ width: 240, height: 340 }} aria-hidden="true" />
            ) : (
              <Suspense fallback={<div style={{ width: 240, height: 340 }} />}>
                <SkinViewer3D
                  dataUrl={skin.dataUrl}
                  model={skin.model}
                  capeUrl={skin.capeUrl}
                  width={240}
                  height={340}
                  visible={windowFocused}
                />
              </Suspense>
            )
          ) : (
            <FaceAvatar dataUrl={skin.dataUrl} size={240} />
          )}
          <button
            type="button"
            className="btn btn--ghost hero__skin-btn"
            aria-label="Кастомизация"
            onClick={() => setSkinOpen(true)}
          >
            Кастомизация
            {customNew && <span className="hero__skin-new-dot" aria-label="Есть новинки в кастомизации" />}
          </button>
        </div>
          <div className="hero__launch-card stagger stagger-item">
            <div className="hero__card stagger-item">
              <h2>Всё готово к приключению</h2>
            <p className="muted">
              Нажми «Играть» — мы всё подготовим сами и запустим игру под твоим
              именем. Ничего настраивать не нужно.
              </p>
            </div>
          {ban && (
            <div className="ban-banner stagger-item" role="status">
              <div className="ban-banner__eyebrow">Доступ к серверу ограничен</div>
              <strong>{banUntilLabel(ban)}</strong>
              <p>{ban.reason?.trim() ? ban.reason : "Причина не указана."}</p>
            </div>
          )}
          <button
            type="button"
            className="hero__news-banner stagger-item"
            onClick={() => {
              if (news?.latestUpdatedAt) {
                localStorage.setItem("launcher.news.seen", news.latestUpdatedAt);
                markNewsSeen(news.latestUpdatedAt).then((updatedProfile) => {
                  onProfileChange?.(updatedProfile);
                }).catch(() => {});
                setNewsUnread(false);
              }
              onOpenNews();
            }}
          >
            {news?.featured ? (
              <span className="hero__news-banner-copy">
                <strong><McText text={news.featured.title} /></strong>
                <span><McText text={news.featured.excerpt || "Открыть ленту новостей"} /></span>
              </span>
            ) : (
              <span className="hero__news-banner-copy"><span className="hero__news-banner-label">Новости сервера</span><strong>Все новости сервера</strong><span>События, обновления и объявления</span></span>
            )}
            <span className="hero__news-banner-action" aria-hidden="true">→</span>
            {newsUnread && <span className="hero__news-dot" aria-label="Есть новые новости" />}
          </button>
          <div className="hero__info-row stagger-item">
              <div className="hero__stats">
                <div className="hero__stats-title">Статистика</div>
                {stats != null ? (
                  <>
                    <div className="hero__stat">
                      <span className="hero__stat-value">{formatPlaytime(stats.playtimeSeconds)}</span>
                      <span className="hero__stat-label">в игре</span>
                    </div>
                    {stats.lastJoinedAt != null && (
                      <div className="hero__stat">
                        <span className="hero__stat-value">{formatLastJoin(stats.lastJoinedAt)}</span>
                        <span className="hero__stat-label">последний заход</span>
                      </div>
                    )}
                  </>
                ) : (
                  <div className="hero__stat">
                    <span className="hero__stat-value skeleton-text" />
                    <span className="hero__stat-label skeleton-text" />
                  </div>
                )}
              </div>
              <div className="hero__stats">
                <div className="hero__card-actions">
                  <button
                    type="button"
                    className="hero__icon-btn"
                    onClick={() => void openExternal("https://map.stardust-mc.xyz")}
                    aria-label="Открыть карту"
                  >
                    <SvgIcon src={ICONS.map} alt="" />
                  </button>
                  {!maintenanceEnabled && (
                    <button
                      type="button"
                      className="hero__icon-btn"
                      aria-haspopup="dialog"
                      aria-expanded={playersOpen}
                      aria-label="Игроки онлайн"
                      onClick={() => setPlayersOpen((open) => !open)}
                    >
                      <SvgIcon src={ICONS.members} alt="" />
                    </button>
                  )}
                </div>
                <div className="hero__stats-title">Сервер</div>
                {maintenance?.enabled ? (
                  <div className="hero__stat hero__stat--maintenance">
                    <span className="hero__stat-value hero__stat-value--maintenance">Тех-работы</span>
                    {maintenance.comment && <span className="hero__stat-comment">{maintenance.comment}</span>}
                  </div>
                ) : serverOnline === null ? (
                  <div className="hero__stat">
                    <span className="hero__stat-value hero__stat-value--muted">—</span>
                    <span className="hero__stat-label">проверяем…</span>
                  </div>
                ) : serverOnline ? (
                  <>
                    <div className="hero__stat">
                      <span className="hero__stat-value hero__stat-value--online">
                        Онлайн {serverPing != null && (
                          <span style={{ color: pingColor(serverPing) }}>
                            · {serverPing}мс
                          </span>
                        )}
                      </span>
                      <span className="hero__stat-label">статус</span>
                    </div>
                    <div className="hero__stat hero__stat--players">
                      <div className="server-players-line">
                        <span className="hero__stat-value">
                          {serverPlayers != null ? serverPlayers : "—"}
                          {serverMax != null ? <span className="hero__stat-max">/{serverMax}</span> : null}
                        </span>
                      </div>
                      <span className="hero__stat-label">игроков</span>
                    </div>
                  </>
                ) : (
                  <div className="hero__stat">
                    <span className="hero__stat-value hero__stat-value--offline">Офлайн</span>
                    <span className="hero__stat-label">статус</span>
                  </div>
                )}
              </div>
              <div className="hero__stats hero__stats--build">
                <div className="hero__card-actions">
                  <button
                    type="button"
                    className="hero__icon-btn"
                    onClick={() => {
                      setBuildTab("mods");
                      setBuildOpen(true);
                    }}
                    aria-haspopup="dialog"
                    aria-label="Редактировать сборку"
                  >
                    <SvgIcon src={ICONS.settings} alt="" />
                  </button>
                </div>
                <span className="hero__stats-title">Сборка</span>
                {buildSummary == null ? (
                  <span className="hero__stat">
                    <span className="hero__stat-value skeleton-text" />
                    <span className="hero__stat-label skeleton-text" />
                  </span>
                ) : (
                  <>
                    <span className="hero__stat">
                      <span className="hero__stat-value">Всего модов: {buildSummary.totalMods}</span>
                    </span>
                    <span className="hero__stat">
                      <span className="hero__stat-build-sub">
                        Опциональных: {buildSummary.enabledOptional} из {buildSummary.optional}
                      </span>
                    </span>
                  </>
                )}
              </div>
            </div>
          <button
            className="btn btn--play stagger-item"
            onClick={handlePlay}
            disabled={busy || !!ban}
          >
            <span className="play-button__top">
              <span>
                {ban
                  ? "Доступ к серверу ограничен"
                  : running
                    ? "Игра запущена"
                    : busy
                      ? "Подготовка…"
                      : progress?.phase === "error"
                        ? "Повторить запуск"
                        : "Играть"}
              </span>
              {progress && progress.phase !== "error" && (
                <span className="play-button__percent">
                  {progress.fraction != null
                    ? `${Math.round(progress.fraction * 100)}%`
                    : progress.phase === "running"
                      ? "готово"
                      : "…"}
                </span>
              )}
            </span>
            {progress && progress.phase !== "error" && (
              <span className="play-button__details">
                <span>{progress.label}</span>
                {hasDownloadMeta(progress) && (
                  <span>
                    {formatBytes(progress.downloadedBytes ?? 0)} /{" "}
                    {formatBytes(progress.totalBytes ?? 0)} ·{" "}
                    {formatBytes(progress.speedBytesPerSec ?? 0)}/с
                    {progress.etaSeconds != null
                      ? ` · осталось ${formatEta(progress.etaSeconds)}`
                      : ""}
                  </span>
                )}
              </span>
            )}
            {progress && progress.phase !== "error" && (
              <span className="play-button__track" aria-hidden="true">
                <span
                  className={
                    "play-button__bar" +
                    (progress.fraction == null
                      ? " play-button__bar--indeterminate"
                      : "")
                  }
                  style={
                    progress.fraction != null
                      ? { width: `${progress.fraction * 100}%` }
                      : undefined
                  }
                />
              </span>
            )}
          </button>
        </div>
      </section>

      {/* Пока открыта сборка, тост прячем: иначе Escape закрыл бы оба
          окна разом, а вердикт никуда не денется — он в состоянии App. */}
      {crashVerdict && !buildOpen && (
        <CrashVerdictToast
          verdict={crashVerdict}
          onDismiss={onDismissCrashVerdict}
          onOpenHistory={() => {
            setBuildTab("crashes");
            setBuildOpen(true);
          }}
        />
      )}
      {buildModal.shouldRender && (
        <Suspense fallback={null}>
          <BuildModal
            initialTab={buildTab}
            closing={!buildModal.visible}
            onClose={() => setBuildOpen(false)}
          />
        </Suspense>
      )}

      {playersOpen && !maintenanceEnabled && (
        <div className="modal-overlay" onClick={(e) => { if (e.target === e.currentTarget) setPlayersOpen(false); }}>
          <div
            className="modal players-modal"
            role="dialog"
            aria-modal="true"
            aria-label="Игроки онлайн"
            onClick={(e) => e.stopPropagation()}
          >
            <header className="modal__header players-modal__header">
              <div>
                <h2>Игроки онлайн</h2>
              </div>
              <span className="players-modal__count">
                {serverPlayers ?? serverSample.length}
                {serverMax != null ? `/${serverMax}` : ""}
              </span>
              <button
                type="button"
                className="btn btn--icon"
                onClick={() => setPlayersOpen(false)}
                aria-label="Закрыть"
              >
                ✕
              </button>
            </header>
            {serverSample.length > 0 ? (
              <div className="players-modal__grid">
                {serverSample.map((player, i) => (
                  <div className="server-player" key={player.id || `${player.name}-${i}`}>
                    <PlayerAvatar uuid={player.id} name={player.name} />
                    <span className="server-player__name">{player.name}</span>
                  </div>
                ))}
              </div>
            ) : (
              <div className="players-modal__empty">
                Сервер показывает онлайн, но пока не отдаёт список игроков.
              </div>
            )}
          </div>
        </div>
      )}

      {customizeModal.shouldRender && (
        <Suspense fallback={null}>
          <CustomizeModal
            playerName={profile.name}
            closing={!customizeModal.visible}
            onClose={() => setSkinOpen(false)}
            onNewTabViewed={() => {
              // Если это была последняя новинка, гасим кружок сразу.
              setCustomNew(hasUnviewedNew());
            }}
            onNickSaved={() => {
              // Подтягиваем свежий профиль после смены бейджа или градиента.
              currentProfile()
                .then((p) => {
                  if (p) onProfileChange?.(p);
                })
                .catch(() => undefined);
            }}
          />
        </Suspense>
      )}
    </div>
  );
}

function hasDownloadMeta(progress: Progress): boolean {
  return progress.downloadedBytes != null || progress.totalBytes != null;
}

function playerInitial(name: string): string {
  return name.trim().slice(0, 1).toUpperCase() || "?";
}

// ── Кеш скинов игроков (модульный, общий между рендерами) ────────────
const skinCache = new Map<string, string | null>();
const pendingFetches = new Map<string, Promise<string | null>>();

function fetchPlayerSkin(uuid: string): Promise<string | null> {
  const cached = pendingFetches.get(uuid);
  if (cached) return cached;
  const p = getPlayerSkin(uuid)
    .then((dataUrl) => {
      skinCache.set(uuid, dataUrl);
      return dataUrl;
    })
    .catch(() => {
      skinCache.set(uuid, null);
      return null;
    })
    .finally(() => {
      pendingFetches.delete(uuid);
    });
  pendingFetches.set(uuid, p);
  return p;
}

// Координаты головы в текстуре 64×64: база [8,8,8,8], шляпа [40,8,8,8].
const HEAD_BASE: [number, number, number, number] = [8, 8, 8, 8];
const HEAD_HAT: [number, number, number, number] = [40, 8, 8, 8];

/** Аватарка игрока: голова из скина через Canvas или fallback-буква. */
function PlayerAvatar({ uuid, name }: { uuid: string; name: string }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [src, setSrc] = useState<string | null>(() => skinCache.get(uuid) ?? undefined!);
  const initial = playerInitial(name);

  useEffect(() => {
    if (src !== undefined) return;
    let cancel = false;
    fetchPlayerSkin(uuid).then((dataUrl) => {
      if (!cancel) setSrc(dataUrl ?? null);
    });
    return () => { cancel = true; };
  }, [uuid, src]);

  // Рисуем голову на canvas, когда скин загружен.
  useEffect(() => {
    if (!src) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const size = 48;
    const ratio = window.devicePixelRatio || 1;
    canvas.width = size * ratio;
    canvas.height = size * ratio;

    const img = new Image();
    img.onload = () => {
      ctx.imageSmoothingEnabled = false;
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      const [bx, by, bw, bh] = HEAD_BASE;
      ctx.drawImage(img, bx, by, bw, bh, 0, 0, canvas.width, canvas.height);
      const [hx, hy, hw, hh] = HEAD_HAT;
      ctx.drawImage(img, hx, hy, hw, hh, 0, 0, canvas.width, canvas.height);
    };
    img.src = src;
  }, [src]);

  if (src === undefined) {
    return (
      <span className="server-player__avatar" aria-hidden="true">
        <span className="server-player__loading" />
        {initial}
      </span>
    );
  }

  if (src === null) {
    return (
      <span className="server-player__avatar" aria-hidden="true">
        {initial}
      </span>
    );
  }

  return (
    <span className="server-player__avatar" aria-hidden="true">
      <canvas ref={canvasRef} style={{ width: 48, height: 48 }} />
      {initial}
    </span>
  );
}

function banUntilLabel(ban: BanInfo): string {
  if (!ban.bannedUntil) return "Бан навсегда";
  const date = new Date(ban.bannedUntil);
  if (Number.isNaN(date.getTime())) return `Бан до ${ban.bannedUntil}`;
  return `Бан до ${date.toLocaleString("ru-RU", {
    day: "2-digit",
    month: "2-digit",
    year: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  })}`;
}

function banPlayMessage(ban: BanInfo): string {
  const reason = ban.reason?.trim();
  return reason ? `${banUntilLabel(ban)}: ${reason}` : banUntilLabel(ban);
}

function formatEta(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return "—";
  if (seconds < 60) return `${Math.ceil(seconds)}с`;
  const minutes = Math.floor(seconds / 60);
  const rest = Math.ceil(seconds % 60);
  return `${minutes}м ${rest}с`;
}

function shortId(id: string): string {
  if (id.length <= 12) return id;
  return `${id.slice(0, 8)}…${id.slice(-4)}`;
}

function formatPlaytime(seconds: number): string {
  if (seconds < 60) return `${seconds}с`;
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  if (h === 0) return `${m}м`;
  return `${h}ч ${m}м`;
}

function formatLastJoin(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const day = String(d.getDate()).padStart(2, "0");
  const mon = String(d.getMonth() + 1).padStart(2, "0");
  const time = d.toLocaleTimeString("ru-RU", { hour: "2-digit", minute: "2-digit" });
  const yearPart = d.getFullYear() !== new Date().getFullYear() ? `.${d.getFullYear()}` : "";
  return `${day}.${mon}${yearPart} ${time}`;
}

/**
 * Всплывашка AI-разбора краша: центрированное стекло поверх экрана, когда
 * сервер закончил анализ последнего падения игры. Не прижата к низу (там
 * она терялась под кнопкой «Играть») и не блокирует работу: закрывается
 * крестиком, кликом по фону или Escape. Кнопка «История крашей» ведёт к
 * списку всех разборов — вердикт переживает закрытие всплывашки.
 * Ошибка анализа (failed) — та же форма, но без severity.
 */
function CrashVerdictToast({
  verdict,
  onDismiss,
  onOpenHistory,
}: {
  verdict: CrashAiVerdict;
  onDismiss: () => void;
  onOpenHistory: () => void;
}) {
  const failed = verdict.status === "failed";
  const severity = verdict.severity ?? "medium";

  // Escape закрывает всплывашку, как и любую модалку лаунчера.
  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") onDismiss();
    }
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onDismiss]);

  return (
    <div
      className="crash-verdict-overlay"
      onClick={(event) => { if (event.target === event.currentTarget) onDismiss(); }}
    >
      <div
        className={`crash-verdict crash-verdict--${failed ? "failed" : severity}`}
        role="alertdialog"
        aria-modal="false"
        aria-label={failed ? "AI не смог разобрать краш" : "AI-разбор краша готов"}
      >
        <div className="crash-verdict__head">
          <strong>
            <McText text={`🤖 ${failed ? "AI не смог разобрать краш" : "AI-разбор краша готов"}`} />
          </strong>
          {!failed && (
            <span className={`crash-verdict__sev crash-verdict__sev--${severity}`}>
              {SEVERITY_LABELS[severity] ?? severity}
            </span>
          )}
          <button
            type="button"
            className="crash-verdict__close"
            aria-label="Скрыть"
            onClick={onDismiss}
          >
            ×
          </button>
        </div>
        {failed ? (
          <>
            <p className="crash-verdict__summary">
              Этот отчёт не удалось разобрать автоматически. Он остался у администраторов.
            </p>
            {verdict.summary && (
              <details className="crash-verdict__more">
                <summary>Технические подробности</summary>
                <p>{verdict.summary}</p>
              </details>
            )}
          </>
        ) : (
          <CrashVerdictBody
            summary={verdict.summary}
            cause={verdict.cause}
            suggestion={verdict.suggestion}
          />
        )}
        <div className="crash-verdict__actions">
          <button type="button" className="btn btn--ghost" onClick={onOpenHistory}>
            История крашей
          </button>
          <button type="button" className="btn btn--ghost" onClick={onDismiss}>
            Понятно
          </button>
        </div>
      </div>
    </div>
  );
}
