// PlayerTelemetryTab — вкладка «Телеметрия» в карточке игрока.
//
// Показывает отчёты запусков игры этого игрока: FPS, железо, настройки
// графики и шейдеры. Данные — GET /api/accounts/:uuid/client-telemetry
// (свежие сверху, до 50 отчётов). Последний отчёт раскрыт по умолчанию,
// остальные — по клику на <details>.

import { useCallback, useEffect, useState } from "react";
import { api, ApiError } from "../api";
import type { ClientTelemetryEntry } from "../types";
import { formatDateTime, formatPlaytime, shortSha } from "../format";
import { Button } from "./shadcn";

/** Человекочитаемое имя ОС для карточки окружения. */
const OS_LABELS: Record<string, string> = {
  windows: "Windows",
  macos: "macOS",
  linux: "Linux",
};

/** Настройки графики: ключ → русская подпись. */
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

export function PlayerTelemetryTab({ uuid }: { uuid: string }) {
  const [entries, setEntries] = useState<ClientTelemetryEntry[] | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      setEntries(await api.getAccountClientTelemetry(uuid));
    } catch (err) {
      setError(err instanceof ApiError ? err.message : "Не удалось загрузить телеметрию");
    } finally {
      setLoading(false);
    }
  }, [uuid]);

  useEffect(() => { void load(); }, [load]);

  if (loading && entries === null) {
    return <div className="muted pc-telemetry__state"><span className="spinner" /> Загрузка…</div>;
  }
  if (error && entries === null) {
    return (
      <div className="pc-telemetry__state">
        <p className="muted" role="alert">{error}</p>
        <Button type="button" variant="outline" size="sm" onClick={() => void load()}>Повторить</Button>
      </div>
    );
  }
  if (!entries || entries.length === 0) {
    return (
      <p className="muted pc-telemetry__state">
        Отчётов телеметрии пока нет. Они появятся после запуска игры с обновлённым модом и лаунчером.
      </p>
    );
  }

  return (
    <div className="pc-telemetry">
      {error && <div className="pc-telemetry__error" role="alert">Не удалось обновить: {error}</div>}
      {entries.map((entry, index) => (
        <details key={entry.id} className="pc-telemetry__report" open={index === 0}>
          <summary className="pc-telemetry__summary">
            <span className="pc-telemetry__time">{formatDateTime(entry.recordedAt)}</span>
            <span className="pc-telemetry__fps">
              {entry.fps?.samplesCount && entry.fps.avgFps != null
                ? `${Math.round(entry.fps.avgFps)} FPS`
                : "без FPS"}
            </span>
            <span className="pc-telemetry__meta">
              {entry.selectedProfile ?? "—"}
              {entry.durationSeconds != null && <> · {formatPlaytime(entry.durationSeconds)}</>}
            </span>
          </summary>
          <div className="pc-telemetry__body">
            <TelemetryDetails entry={entry} />
          </div>
        </details>
      ))}
    </div>
  );
}

function TelemetryDetails({ entry }: { entry: ClientTelemetryEntry }) {
  const hw = entry.hardware;
  const fps = entry.fps;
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
  if (fps?.samplesCount) {
    rows.push([
      "FPS",
      `ср. ${fps.avgFps != null ? Math.round(fps.avgFps) : "—"} · мин ${fps.minFps ?? "—"} · макс ${fps.maxFps ?? "—"}`,
    ]);
  }

  const choices = entry.playerChoices ?? [];
  const videoKeys = entry.videoSettings
    ? Object.keys(entry.videoSettings).filter((key) => entry.videoSettings?.[key] != null)
    : [];
  const shaders = entry.shaders;
  const shaderOptions = shaders?.packOptions ? Object.entries(shaders.packOptions) : [];

  return (
    <>
      <dl className="pc-facts pc-telemetry__facts">
        {rows.map(([label, value]) => (
          <div key={label}>
            <dt>{label}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>

      {choices.length > 0 && (
        <div className="pc-telemetry__section">
          <div className="pc-telemetry__section-title">Опциональные моды</div>
          <div className="pc-telemetry__badges">
            {choices.map((choice) => {
              const on = choiceOn(choice);
              return (
                <span key={choice} className={`pc-telemetry__badge${on ? " pc-telemetry__badge--on" : ""}`}>
                  {choiceName(choice)}: {on ? "вкл" : "выкл"}
                </span>
              );
            })}
          </div>
        </div>
      )}

      {videoKeys.length > 0 && (
        <div className="pc-telemetry__section">
          <div className="pc-telemetry__section-title">Настройки графики</div>
          <dl className="pc-facts pc-telemetry__facts">
            {videoKeys.map((key) => (
              <div key={key}>
                <dt>{VIDEO_LABELS[key] ?? key}</dt>
                <dd>{videoValue(key, entry.videoSettings?.[key])}</dd>
              </div>
            ))}
          </dl>
        </div>
      )}

      {shaders && (
        <div className="pc-telemetry__section">
          <div className="pc-telemetry__section-title">Шейдеры</div>
          <div className="pc-telemetry__badges">
            <span className={`pc-telemetry__badge${shaders.enabled ? " pc-telemetry__badge--on" : ""}`}>
              {shaders.enabled ? `включены${shaders.activePack ? `: ${shaders.activePack}` : ""}` : "выключены"}
            </span>
            {(shaders.installedPacks ?? []).map((pack) => (
              <span key={pack} className="pc-telemetry__badge">{pack}</span>
            ))}
          </div>
          {shaderOptions.length > 0 && (
            <dl className="pc-facts pc-telemetry__facts">
              {shaderOptions.map(([key, value]) => (
                <div key={key}>
                  <dt>{key}</dt>
                  <dd>{videoValue(key, value)}</dd>
                </div>
              ))}
            </dl>
          )}
        </div>
      )}
    </>
  );
}
