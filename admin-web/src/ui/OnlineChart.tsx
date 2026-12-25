import { useMemo } from "react";
import type { ServerTelemetrySample } from "../types";
import { Chart } from "./kit/Chart";

const HOUR_MS = 3_600_000;
// Мод отправляет замер раз в 300 тиков (15 с при 20 TPS). Даём запас
// на просадки TPS и доставку, но не соединяем замеры через долгую паузу.
const MAX_SAMPLE_GAP_MS = 60_000;

/** Пороги MSPT: 50 тиков/с = 20 мс на тик; 40 мс — просадка, 50 — шторм. */
export const MSPT_WARN = 40;
export const MSPT_BAD = 50;

type TelemetryField = "onlineCount" | "tps" | "mspt";

function useTelemetryPoints(samples: ServerTelemetrySample[], hours: 3 | 24, field: TelemetryField) {
  return useMemo(() => {
    const end = Date.now();
    const start = end - hours * HOUR_MS;
    const values = new Map<number, number>();
    for (const sample of samples) {
      const t = Date.parse(sample.recordedAt);
      const v = sample[field];
      if (t >= start && t <= end && typeof v === "number" && Number.isFinite(v) && v >= 0) {
        values.set(t, v);
      }
    }
    return { start, end, points: Array.from(values, ([t, v]) => ({ t, v })).sort((a, b) => a.t - b.t) };
  }, [field, hours, samples]);
}

const fmt1 = (v: number) => v.toFixed(1);

/** Онлайн (количество игроков) — целые значения. */
export function OnlineChart({ samples, hours }: { samples: ServerTelemetrySample[]; hours: 3 | 24 }) {
  const { start, end, points } = useTelemetryPoints(samples, hours, "onlineCount");
  return <Chart points={points} start={start} end={end} maxGapMs={MAX_SAMPLE_GAP_MS} height={hours === 3 ? 184 : 220}
    ariaLabel={`Онлайн на сервере за последние ${hours === 3 ? "3 часа" : "24 часа"}`} />;
}

/** MSPT (мс на тик): пороги 40 (просадка) и 50 (шторм) на графике. */
export function MsptChart({ samples, hours }: { samples: ServerTelemetrySample[]; hours: 3 | 24 }) {
  const { start, end, points } = useTelemetryPoints(samples, hours, "mspt");
  return <Chart points={points} start={start} end={end} maxGapMs={MAX_SAMPLE_GAP_MS} height={hours === 3 ? 184 : 220}
    unit="MSPT" formatValue={fmt1} thresholds={[MSPT_WARN, MSPT_BAD]}
    ariaLabel={`MSPT сервера за последние ${hours === 3 ? "3 часа" : "24 часа"}`} />;
}
