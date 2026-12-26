// ClientTelemetryView — витрина клиентской телеметрии.
//
// Один отчёт = один запуск игры: мод пишет внутриигровые метрики (FPS,
// настройки графики, шейдеры), лаунчер добавляет окружение (железо, Java,
// сборку). Данные — GET /api/client-telemetry: список последних отчётов
// (до 200) и агрегат за 7 дней (средний FPS/прорисовка, игроки).
//
// Фильтры — период/игрок/профиль (клиентские, как в журнале событий).
// Клик по строке открывает модалку с деталями запуска: железо, выборы
// модов, настройки графики, шейдеры. Опрос раз в 60 с с паузой на скрытой
// вкладке (useAsyncData) — отчёты приходят редко, 30 с не нужны.

import { useMemo, useState } from "react";
import { api } from "../api";
import type { ClientTelemetryEntry } from "../types";
import { formatDateTime, formatPlaytime, shortSha } from "../format";
import { LogTable, Metric, SectionCard, Segmented, Select } from "../ui/kit";
import type { LogRow } from "../ui/kit";
import { IconSync } from "../ui/icons";
import { useAsyncData } from "../ui/useAsyncData";

type TimeFilter = "24h" | "7d" | "30d" | "all";

const HOUR_MS = 3_600_000;
const DAY_MS = 24 * HOUR_MS;
const REFRESH_MS = 60_000;

// Фетчер уровня модуля: useAsyncData подписан на смену ссылки, новое
// замыкание на каждый рендер перезапускало бы загрузку по кругу.
const fetchClientTelemetry = () => api.getClientTelemetry();

const TIME_OPTIONS: { value: TimeFilter; label: string }[] = [
  { value: "24h", label: "24 часа" },
  { value: "7d", label: "7 дней" },
  { value: "30d", label: "30 дней" },
  { value: "all", label: "Всё" },
];

/** Человекочитаемое имя ОС для карточки окружения. */
const OS_LABELS: Record<string, string> = {
  windows: "Windows",
  macos: "macOS",
  linux: "Linux",
};

/** Ограниченные ресурсы запуска: ключ → русская подпись. */
const VIDEO_LABELS: Record<string, string> = {
  renderDistance: "Дальность прорисовки",
  simulationDistance: "Дальность симуляции",
  maxFps: "Лимит FPS",
  enableVsync: "Вертикальная синхронизация",
  graphicsPreset: "Пресет графики",
  preferredGraphicsBackend: "Графический бэкенд",
  inactivityFpsLimit: "FPS при неактивности",
  cloudStatus: "Облака",
  cloudRange: "Дальность облаков",
  entityDistanceScaling: "Масштаб дистанции сущностей",
  biomeBlendRadius: "Смешивание биомов",
  mipmapLevels: "Mipmap-уровни",
  maxAnisotropyBit: "Анизотропная фильтрация",
  textureFiltering: "Фильтрация текстур",
  ambientOcclusion: "Ambient-окклюзия",
  cutoutLeaves: "Прорезная листва",
  entityShadows: "Тени сущностей",
  improvedTransparency: "Улучшенная прозрачность",
  particles: "Частицы",
  weatherRadius: "Радиус погоды",
  prioritizeChunkUpdates: "Приоритет обновлений чанков",
  fullscreen: "Полный экран",
  exclusiveFullscreen: "Эксклюзивный полный экран",
  guiScale: "Масштаб интерфейса",
  gamma: "Яркость",
};

/** Значение настройки для показа: booleans → вкл/выкл, остальное как есть. */
function videoValue(key: string, value: unknown): string {
  if (typeof value === "boolean") return value ? "вкл" : "выкл";
  if (value == null) return "—";
  if (key === "gamma" && typeof value === "number") {
    // В options.txt гамма хранится как 0..1; игрокам понятны проценты.
    return `${Math.round(value * 100)}%`;
  }
  return String(value);
}

/** «мод: вкл/выкл» из playerChoices, как их пишет лаунчер. */
function choiceOn(choice: string): boolean {
  return /:\s*(вкл|on|true|1)\s*$/i.test(choice);
}

function choiceName(choice: string): string {
  return choice.replace(/:\s*(вкл|выкл|on|off|true|false|1|0)\s*$/i, "").trim();
}

export function ClientTelemetryView() {
  const { data, loading, refreshing, error, reload } = useAsyncData(fetchClientTelemetry, { pollMs: REFRESH_MS });
  const entries = useMemo(() => data?.entries ?? [], [data]);
  const aggregate = data?.aggregate ?? null;

  const [timeFilter, setTimeFilter] = useState<TimeFilter>("7d");
  const [playerFilter, setPlayerFilter] = useState("");
  const [profileFilter, setProfileFilter] = useState("all");

  // Варианты профилей — из данных (админка не знает список заранее).
  const profileOptions = useMemo(() => {
    const names = new Set<string>();
    for (const entry of entries) {
      if (entry.selectedProfile) names.add(entry.selectedProfile);
    }
    return [
      { value: "all", label: "Все профили" },
      ...[...names].sort().map((name) => ({ value: name, label: name })),
    ];
  }, [entries]);

  const filtered = useMemo(() => {
    const since = timeFilter === "all" ? 0 : Date.now() - (timeFilter === "24h" ? DAY_MS : timeFilter === "7d" ? 7 * DAY_MS : 30 * DAY_MS);
    const player = playerFilter.trim().toLowerCase();
    return entries.filter((entry) => {
      if (Date.parse(entry.recordedAt) < since) return false;
      if (player && !(entry.username ?? "").toLowerCase().includes(player)) return false;
      if (profileFilter !== "all" && entry.selectedProfile !== profileFilter) return false;
      return true;
    });
  }, [entries, timeFilter, playerFilter, profileFilter]);

  // Детали запуска: клик по строке открывает модалку.
  const [selected, setSelected] = useState<ClientTelemetryEntry | null>(null);

  const rows: LogRow[] = filtered.map((entry) => {
    const fps = entry.fps?.samplesCount ? entry.fps.avgFps : null;
    return {
      id: entry.id,
      time: entry.recordedAt,
      type: entry.selectedProfile ?? "—",
      player: entry.username,
      state: "muted",
      summary: (
        <span className="ct-row-summary">
          {fps != null ? (
            <>
              <strong>{Math.round(fps)}</strong> FPS ср.
              <span className="ct-row-meta">
                {" "}
                мин {entry.fps?.minFps ?? "—"} · макс {entry.fps?.maxFps ?? "—"}
              </span>
            </>
          ) : (
            <span className="ct-row-meta">без метрик FPS</span>
          )}
          {entry.durationSeconds != null && (
            <span className="ct-row-meta"> · {formatPlaytime(entry.durationSeconds)}</span>
          )}
        </span>
      ),
    };
  });

  return (
    <div className="kit-events">
      <SectionCard
        title="Клиентская телеметрия"
        subtitle={aggregate ? `Отчётов за 7 дней: ${aggregate.reportsCount} · игроков: ${aggregate.distinctPlayers}` : undefined}
        loading={loading}
        error={Boolean(error) && entries.length === 0 ? error : null}
        actions={
          <button type="button" className="kit-button" onClick={reload} disabled={loading || refreshing}>
            <IconSync size={14} className={refreshing ? "spin" : ""} />
            {refreshing ? "Обновление…" : "Обновить"}
          </button>
        }
      >
        <div className="kit-metric-row">
          <Metric value={aggregate ? Math.round(aggregate.avgFps ?? 0) || "—" : "—"} label="Средний FPS (7 дней)" />
          <Metric value={aggregate?.avgRenderDistance?.toFixed(1) ?? "—"} label="Средняя прорисовка (7 дней)" />
          <Metric value={aggregate?.distinctPlayers ?? "—"} label="Игроков с отчётами" state="ok" />
          <Metric value={entries.length} label="Отчётов в списке" state="neutral" />
        </div>
        {/* Фоновое обновление не удалось: показываем причину, не убирая список. */}
        {error && entries.length > 0 && <div className="kit-card-error">Не удалось обновить: {error}</div>}
        <div className="kit-events-filters">
          <label className="kit-input">
            <span className="kit-input-label">Игрок</span>
            <input
              type="text"
              value={playerFilter}
              placeholder="ник или часть ника"
              onChange={(event) => setPlayerFilter(event.target.value)}
            />
          </label>
          <Select
            value={profileFilter}
            onChange={setProfileFilter}
            options={profileOptions}
            ariaLabel="Профиль модов"
            label="Профиль"
          />
          <div className="kit-input">
            <span className="kit-input-label">Период</span>
            <Segmented<TimeFilter> value={timeFilter} onChange={setTimeFilter} options={TIME_OPTIONS} ariaLabel="Период" />
          </div>
        </div>
        <LogTable
          rows={rows}
          onRowClick={(row) => {
            const entry = filtered.find((item) => item.id === row.id);
            if (entry) setSelected(entry);
          }}
        />
      </SectionCard>
      {selected && <TelemetryDetailsModal entry={selected} onClose={() => setSelected(null)} />}
    </div>
  );
}

/** Модалка деталей одного запуска: окружение, моды, настройки, шейдеры. */
function TelemetryDetailsModal({ entry, onClose }: { entry: ClientTelemetryEntry; onClose: () => void }) {
  return (
    <div className="modal-backdrop" role="presentation" onMouseDown={(event) => { if (event.currentTarget === event.target) onClose(); }}>
      <section className="modal ct-details-modal" role="dialog" aria-modal="true" aria-label={`Запуск ${entry.username ?? ""}`} tabIndex={-1}>
        <header className="log-details-head">
          <div>
            <span className="eyebrow">Запуск игры</span>
            <h2>{entry.username ?? "Неизвестный игрок"}</h2>
            <small className="muted">
              {formatDateTime(entry.recordedAt)}
              {entry.durationSeconds != null && <> · в игре {formatPlaytime(entry.durationSeconds)}</>}
            </small>
          </div>
          <button className="icon-only" type="button" aria-label="Закрыть" onClick={onClose}>×</button>
        </header>

        <div className="log-details-section">
          <strong>Окружение</strong>
          <EnvironmentGrid entry={entry} />
        </div>

        <ChoicesSection choices={entry.playerChoices ?? []} />
        <VideoSettingsSection settings={entry.videoSettings} />
        <ShadersSection shaders={entry.shaders} />
      </section>
    </div>
  );
}

function EnvironmentGrid({ entry }: { entry: ClientTelemetryEntry }) {
  const hw = entry.hardware;
  const rows: [string, string][] = [
    ["Сборка", entry.manifestSha ? `манифест ${shortSha(entry.manifestSha)}` : "—"],
    ["Профиль модов", entry.selectedProfile ?? "—"],
    ["Лаунчер", entry.launcherVersion ?? "—"],
    ["Minecraft", hw?.minecraftVersion ?? "—"],
    ["Java", hw?.javaVersion ?? "—"],
    ["ОС", hw?.os ? `${OS_LABELS[hw.os] ?? hw.os}${hw.arch ? ` · ${hw.arch}` : ""}` : "—"],
    ["Процессор", hw?.cpuBrand ?? "—"],
    ["Ядра CPU", hw?.cpuCores != null ? String(hw.cpuCores) : "—"],
    ["Память", hw?.totalRamMb != null ? `${(hw.totalRamMb / 1024).toFixed(1)} ГБ` : "—"],
    ["Выделено игре", hw?.allocatedRamMb != null ? `${(hw.allocatedRamMb / 1024).toFixed(1)} ГБ` : "—"],
    ["GPU", hw?.gpuInfo ?? "—"],
  ];
  return (
    <div className="ct-env-grid">
      {rows.map(([label, value]) => (
        <div key={label} className="ct-env-row">
          <span className="ct-env-label">{label}</span>
          <span className="ct-env-value">{value}</span>
        </div>
      ))}
    </div>
  );
}

function ChoicesSection({ choices }: { choices: string[] }) {
  if (choices.length === 0) return null;
  return (
    <div className="log-details-section">
      <strong>Опциональные моды</strong>
      <div className="ct-choices">
        {choices.map((choice) => {
          const on = choiceOn(choice);
          return (
            <span key={choice} className={`kit-badge ${on ? "kit-badge--ok" : ""}`}>
              {choiceName(choice)}: {on ? "вкл" : "выкл"}
            </span>
          );
        })}
      </div>
    </div>
  );
}

function VideoSettingsSection({ settings }: { settings?: Record<string, unknown> }) {
  const keys = settings ? Object.keys(settings).filter((key) => settings[key] != null) : [];
  if (keys.length === 0) return null;
  return (
    <div className="log-details-section">
      <strong>Настройки графики</strong>
      <div className="ct-env-grid">
        {keys.map((key) => (
          <div key={key} className="ct-env-row">
            <span className="ct-env-label">{VIDEO_LABELS[key] ?? key}</span>
            <span className="ct-env-value">{videoValue(key, settings?.[key])}</span>
          </div>
        ))}
      </div>
    </div>
  );
}

function ShadersSection({ shaders }: { shaders?: ClientTelemetryEntry["shaders"] }) {
  if (!shaders) return null;
  const options = shaders.packOptions ? Object.entries(shaders.packOptions) : [];
  return (
    <div className="log-details-section">
      <strong>Шейдеры</strong>
      <div className="ct-choices">
        <span className={`kit-badge ${shaders.enabled ? "kit-badge--ok" : ""}`}>
          {shaders.enabled ? `включены${shaders.activePack ? `: ${shaders.activePack}` : ""}` : "выключены"}
        </span>
        {(shaders.installedPacks ?? []).map((pack) => (
          <span key={pack} className="kit-badge">{pack}</span>
        ))}
      </div>
      {options.length > 0 && (
        <div className="ct-env-grid">
          {options.map(([key, value]) => (
            <div key={key} className="ct-env-row">
              <span className="ct-env-label">{key}</span>
              <span className="ct-env-value">{videoValue(key, value)}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
