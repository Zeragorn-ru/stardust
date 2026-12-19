import { useMemo } from "react";
import type { ServerTelemetrySample } from "../types";
import { Chart } from "./kit/Chart";

const HOUR_MS = 3_600_000;
// Мод отправляет замер раз в 300 тиков (15 с при 20 TPS). Даём запас
// на просадки TPS и доставку, но не соединяем замеры через долгую паузу.
const MAX_SAMPLE_GAP_MS = 60_000;

export function OnlineChart({ samples, hours }: { samples: ServerTelemetrySample[]; hours: 3 | 24 }) {
  const { start, end, points } = useMemo(() => {
    const end = Date.now();
    const start = end - hours * HOUR_MS;
    const values = new Map<number, number>();
    for (const sample of samples) {
      const t = Date.parse(sample.recordedAt);
      if (t >= start && t <= end && Number.isInteger(sample.onlineCount) && sample.onlineCount >= 0) {
        values.set(t, sample.onlineCount);
      }
    }
    const points = Array.from(values, ([t, v]) => ({ t, v })).sort((a, b) => a.t - b.t);
    return { start, end, points };
  }, [hours, samples]);

  return <Chart points={points} start={start} end={end} maxGapMs={MAX_SAMPLE_GAP_MS} height={hours === 3 ? 184 : 220}
    ariaLabel={`Онлайн на сервере за последние ${hours === 3 ? "3 часа" : "24 часа"}`} />;
}
