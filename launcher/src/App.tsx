import { useCallback, useEffect, useRef, useState } from "react";
import type { DataDirectoryInfo, PlayerProfile, Progress, UpdateInfo } from "./types";
import { checkUpdate, closeWindow, currentProfile, gameRunning, getDataDirectoryInfo, getSettings, logout, onCrashAiVerdict, onLauncherProgress, type CrashAiVerdict } from "./api";
import { animationsEnabled, isOnboarded, setOnboarded } from "./preferences";
import { markEscapeConsumed } from "./escapeGuard";
import { isMac, isModKey } from "./platform";
import { useSkin } from "./skin";
import { useDelayedUnmount } from "./useDelayedUnmount";
import ErrorBoundary from "./components/ErrorBoundary";
import Aurora from "./components/Aurora";
import OnboardingScreen from "./components/OnboardingScreen";
import LoginScreen from "./components/LoginScreen";
import MainScreen from "./components/MainScreen";
import SettingsScreen from "./components/SettingsScreen";
import NewsScreen from "./components/NewsScreen";
import TitleBar from "./components/TitleBar";
import UpdateModal from "./components/UpdateModal";

type View = "onboarding" | "login" | "main" | "news" | "settings";
type SettingsSection = "game" | "account" | "admin" | "logs";

const VIEW_ORDER: View[] = ["onboarding", "login", "main", "news", "settings"];
// Стаггер перехода: вход задерживается на 120 мс (см. .screen-enter-*),
// полный цикл — delay входа (120) + его длительность (380).
const TRANSITION_MS = 500;

/** Открыт ли оверлей/модалка, которой положено самой обработать Escape. */
function hasOpenOverlay(): boolean {
  return Boolean(
    document.querySelector(
      '.modal-overlay, .update-overlay, [aria-modal="true"]',
    ),
  );
}

export default function App() {
  const [profile, setProfile] = useState<PlayerProfile | null>(null);
  const [view, setView] = useState<View>("login");
  const [exitView, setExitView] = useState<View | null>(null);
  const [exitClass, setExitClass] = useState("");
  const [enterClass, setEnterClass] = useState("screen-enter");
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("game");
  const [ready, setReady] = useState(false);
  const [dataDirectory, setDataDirectory] = useState<DataDirectoryInfo | null>(null);
  const { reload: reloadSkin } = useSkin();
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  // Копия для exit-анимации: setUpdate(null) в onDismiss размонтирует модалку
  // мгновенно, и useDelayedUnmount не успевает отыграть закрытие. Пока
  // shouldRender=true, продолжаем рендерить последнюю известную версию.
  const updateForExit = useRef<UpdateInfo | null>(null);
  if (update) updateForExit.current = update;
  const [autoInstallUpdate, setAutoInstallUpdate] = useState(false);
  // Версия, обновление до которой пользователь уже отклонил: не навязываем
  // её повторно при следующем плановом опросе.
  const dismissedUpdateVersion = useRef<string | null>(null);
  const updateModal = useDelayedUnmount(update != null);
  const updateModalVisibleRef = useRef(updateModal.visible);
  updateModalVisibleRef.current = updateModal.visible;
  const [progress, setProgress] = useState<Progress | null>(null);
  const [running, setRunning] = useState(false);
  // AI-вердикт по последнему крашу: показываем баннером, пока игрок не
  // закроет или не запустит игру снова.
  const [crashVerdict, setCrashVerdict] = useState<CrashAiVerdict | null>(null);
  const progressRef = useRef(progress);
  progressRef.current = progress;
  const runningRef = useRef(running);
  runningRef.current = running;
  const viewRef = useRef(view);
  viewRef.current = view;
  const navigatingRef = useRef(false);
  const mac = isMac();

  const navigateRef = useRef<((next: View) => void) | null>(null);
  navigateRef.current = navigate;
  const busy =
    running ||
    (progress != null &&
      ["checking", "downloading", "extracting", "launching"].includes(progress.phase));

  function navigate(next: View) {
    if (navigatingRef.current || next === view) return;
    navigatingRef.current = true;

    // Без анимаций — мгновенное переключение без наложения экранов.
    if (!animationsEnabled()) {
      setExitView(null);
      setExitClass("");
      setEnterClass("");
      setView(next);
      navigatingRef.current = false;
      return;
    }

    const fromIdx = VIEW_ORDER.indexOf(view);
    const toIdx = VIEW_ORDER.indexOf(next);
    const forward = toIdx > fromIdx;
    // Горизонтальный слайд для main↔settings, вертикальный для остальных
    const horizontal = ["main", "news", "settings"].includes(view) && ["main", "news", "settings"].includes(next);
    const exitCls = horizontal
      ? (forward ? "screen-exit-left" : "screen-exit-right")
      : (forward ? "screen-exit-up" : "screen-exit-down");
    const enterCls = horizontal
      ? (forward ? "screen-enter-right" : "screen-enter-left")
      : (forward ? "screen-enter-bottom" : "screen-enter-top");
    setExitView(view);
    setExitClass(exitCls);
    setEnterClass(enterCls);
    setView(next);
    setTimeout(() => {
      setExitView(null);
      setExitClass("");
      // Do not retain will-change on the active screen after its entrance animation.
      setEnterClass("");
      navigatingRef.current = false;
    }, TRANSITION_MS);
  }

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    onLauncherProgress((p) => {
      setProgress(p);
      if (p.phase === "error") {
        setRunning(false);
      }
    }).then((fn) => { unlisten = fn; });
    return () => unlisten?.();
  }, []);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    onCrashAiVerdict(setCrashVerdict).then((fn) => { unlisten = fn; });
    return () => unlisten?.();
  }, []);

  useEffect(() => {
    gameRunning().then((alive) => {
      if (alive) {
        setRunning(true);
        setProgress({ phase: "running", label: "Игра запущена", fraction: null });
      }
    });
  }, []);

  useEffect(() => {
    if (!running) return;
    const id = setInterval(async () => {
      if (!(await gameRunning())) {
        setRunning(false);
        if (progressRef.current?.phase !== "error") {
          setProgress(null);
        }
      }
    }, 1500);
    return () => clearInterval(id);
  }, [running]);

  useEffect(() => {
    if (mac) {
      document.documentElement.dataset.platform = "macos";
    }
  }, [mac]);

  const handleCloseSettings = useCallback(() => {
    navigateRef.current?.("main");
  }, []);

  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      // Cmd/Ctrl+W — закрыть окно (нативный жест macOS / Windows).
      // e.code, не e.key: на русской раскладке Cmd+W даёт «ц», а не «w».
      if (isModKey(e) && e.code === "KeyW") {
        e.preventDefault();
        if (!runningRef.current) {
          void closeWindow();
        }
        return;
      }

      if (e.key !== "Escape") return;

      // Модалки / настройки сами обрабатывают Escape.
      if (hasOpenOverlay() || updateModal.visible || viewRef.current === "settings") {
        return;
      }

      // На экране новостей Escape возвращает на главный, а не закрывает окно.
      if (viewRef.current === "news") {
        e.preventDefault();
        // Escape потрачен на выход из новостей — не пусть останавливает сборку.
        markEscapeConsumed();
        navigateRef.current?.("main");
        return;
      }

      // На macOS Escape не закрывает окно — только Cmd+W / меню «Закрыть».
      if (mac) return;

      if (!runningRef.current && !progressRef.current) {
        void closeWindow();
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [mac, updateModal.visible]);

  useEffect(() => {
    getDataDirectoryInfo()
      .then((directory) => {
        setDataDirectory(directory);
        if (!isOnboarded() || directory.selectionRequired) {
          setView("onboarding");
          return;
        }
        return currentProfile().then((p) => {
          if (p) {
            setProfile(p);
            setView("main");
            reloadSkin();
          }
        });
      })
      // Без catch отвергнутый промис уходил в unhandled rejection.
      .catch(() => undefined)
      .finally(() => setReady(true));
  }, []);

  useEffect(() => {
    let cancelled = false;
    let checking = false;
    async function runCheck(manual = false) {
      if (checking) return;
      checking = true;
      try {
        // Настройку перечитываем на каждом опросе: выключение автообновления
        // в настройках должно применяться без перезапуска лаунчера.
        // Ручная проверка (manual) идёт мимо этого гейта.
        if (!manual) {
          try {
            const settings = await getSettings();
            if (!settings.autoUpdate) return;
          } catch {
            // Не прочитали настройки — считаем автообновление включённым,
            // чтобы проблема чтения не отключала проверки молча.
          }
        }
        const info = await checkUpdate();
        // Найдено обновление во время игры/загрузки: автоустановка НЕ включаем —
        // она перезапускает лаунчер поверх Minecraft и рвёт активные загрузки.
        // Показываем модалку с ручной кнопкой; автоустановка произойдёт при
        // следующем спокойном опросе (когда running/busy сбросятся).
        // Ручная проверка (manual) тоже не автоустанавливает: пользователь
        // с выключенным автообновлением запросил именно проверку, а не установку.
        const busyNow =
          runningRef.current ||
          (progressRef.current != null &&
            ["checking", "downloading", "extracting", "launching"].includes(progressRef.current.phase));
        if (!cancelled && info.available && info.version !== dismissedUpdateVersion.current) {
          setAutoInstallUpdate(!manual && !busyNow && !updateModalVisibleRef.current);
          setUpdate(info);
        }
      } catch (err) {
        // Диагностика: иначе ошибки проверки обновлений исчезают молча и
        // «лаунчер не видит релиз» приходится отлаживать вслепую.
        console.error("[update] проверка не удалась:", err);
      } finally { checking = false; }
    }
    runCheck();
    const timer = window.setInterval(() => void runCheck(), 30 * 60 * 1000);
    // Ручная проверка из настроек: форсируем опрос независимо от autoUpdate.
    const onManualCheck = () => void runCheck(true);
    window.addEventListener("launcher://check-update", onManualCheck);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      window.removeEventListener("launcher://check-update", onManualCheck);
    };
  }, []);

  function finishOnboarding() { setOnboarded(); navigate("login"); }

  function handleAuthenticated(p: PlayerProfile) {
    setProfile(p);
    navigate("main");
    reloadSkin();
  }

  async function handleLogout() {
    try {
      await logout();
    } catch (err) {
      // Игра запущена: выход заблокирован на бэкенде — остаёмся на месте,
      // показываем причину в общем прогресс-слое главного экрана.
      setProgress({
        phase: "error",
        label: err instanceof Error ? err.message : String(err),
        fraction: null,
      });
      return;
    }
    setProfile(null);
    setRunning(false);
    setProgress(null);
    navigate("login");
    reloadSkin();
  }

  function handleAccountDeleted() {
    setProfile(null);
    setRunning(false);
    setProgress(null);
    navigate("login");
    reloadSkin();
  }

  const handleOpenSettings = useCallback((section?: SettingsSection) => {
    setSettingsSection(section ?? "game");
    navigateRef.current?.("settings");
  }, []);

  function renderScreen(v: View, cls: string, key: string) {
    return (
      <div
        key={key}
        className={cls}
        // Перетаскивание окна на macOS: контейнер экрана — полноценная
        // drag-зона (клики по пустому фону вокруг центрированных карточек).
        // drag.js пропускает BUTTON/A/INPUT, интерактив не страдает; на
        // Windows это нейтрально (там drag обеспечивает TitleBar).
        data-tauri-drag-region={mac ? "" : undefined}
      >
        {v === "onboarding" && dataDirectory && (
          <OnboardingScreen dataDirectory={dataDirectory} onDone={finishOnboarding} />
        )}
        {v === "login" && <LoginScreen onAuthenticated={handleAuthenticated} />}
        {v === "main" && profile && (
          <MainScreen
            profile={profile}
            progress={progress}
            running={running}
            busy={busy}
            crashVerdict={crashVerdict}
            onDismissCrashVerdict={() => setCrashVerdict(null)}
            onProgressChange={setProgress}
            onRunningChange={setRunning}
            onOpenSettings={handleOpenSettings}
            onOpenNews={() => navigate("news")}
            onLogout={handleLogout}
            onProfileChange={setProfile}
          />
        )}
        {v === "settings" && (
          <SettingsScreen
            profile={profile}
            onProfileChange={setProfile}
            onAccountDeleted={handleAccountDeleted}
            initialSection={settingsSection}
            onClose={handleCloseSettings}
          />
        )}
        {v === "news" && <NewsScreen onClose={() => navigate("main")} />}
      </div>
    );
  }

  return (
    <div className={"app" + (mac ? " app--macos" : "")}>
      <Aurora />
      {/* macOS: невидимая drag-полоса поверх зоны нативной шапки (38px).
          Overlay-режим отдаёт клики по пустой полосе шапки в WKWebView,
          где никто не начинает перетаскивание — контент начинается ниже
          38px и drag.js туда не доходит. Полоса ловит mousedown и зовёт
          нативный start_dragging (см. .macos-drag-strip в styles.css:
          pointer-events только для mac, z-index над затемнением шапки). */}
      {mac && <div className="macos-drag-strip" data-tauri-drag-region />}
      {/* На macOS — нативная шапка (Overlay + нативный заголовок окна
          «StarDust» у traffic lights), кастомный бар не нужен. Перетаскивание
          окна — через data-tauri-drag-region на шапках экранов: drag.js
          автоматически пропускает BUTTON/A/INPUT, интерактив не страдает. */}
      {!mac && <TitleBar />}
      <ErrorBoundary>
        <div className="app__content">
          {!ready ? (
            <div className="app--center">
              <div className="spinner" />
            </div>
          ) : (
            <>
              {exitView && renderScreen(exitView, `screen-transition ${exitClass}`, `exit-${exitView}`)}
              {renderScreen(view, `screen-transition ${enterClass}`, `enter-${view}`)}
            </>
          )}
        </div>
      </ErrorBoundary>
      {updateModal.shouldRender && (update ?? updateForExit.current) && (
        <UpdateModal
          update={update ?? updateForExit.current!}
          autoInstall={autoInstallUpdate}
          onDismiss={() => {
            if (update) dismissedUpdateVersion.current = update.version;
            setUpdate(null);
            setAutoInstallUpdate(false);
            // updateForExit держит «прошлый» апдейт на время exit-анимации:
            // сброс в том же тике размонтировал модалку мгновенно и анимация
            // закрытия никогда не проигрывалась. 200 мс = delay хука.
            setTimeout(() => {
              updateForExit.current = null;
            }, 200);
          }}
          closing={!updateModal.visible}
        />
      )}
    </div>
  );
}
