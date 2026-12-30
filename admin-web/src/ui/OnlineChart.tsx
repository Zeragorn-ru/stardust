import { useMemo } from "react";
import type { ServerTelemetrySample } from "../types";
import { Chart } from "./kit/Chart";
import type { ChartProps, ChartSample } from "./kit/Chart";

const HOUR_MS = 3_600_000;
// Мод отправляет замер раз в 300 тиков (15 с при 20 TPS). Даём запас
// на просадки TPS и доставку, но не соединяем замеры через долгую паузу.
const MAX_SAMPLE_GAP_MS = 60_000;

/** При 20 TPS на тик отведено 50 мс; 40 мс — предупредительный порог. */
export const MSPT_WARN = 40;
export const MSPT_BAD = 50;

const msptFormat = new Intl.NumberFormat("ru-RU", { minimumFractionDigits: 1, maximumFractionDigits: 1 });
const series: ChartProps["series"] = [
  { key: "online", label: "Онлайн", unit: "игроки", tone: "primary", formatValue: (v) => `${v} чел.` },
  {
    key: "mspt", label: "MSPT", unit: "мс", tone: "blue", formatValue: (v) => `${msptFormat.format(v)} мс`, smooth: true,
    thresholds: [
      { value: MSPT_WARN, level: "warn", label: `${MSPT_WARN} мс — предупреждение` },
      { value: MSPT_BAD, level: "bad", label: `${MSPT_BAD} мс — лимит на тик` },
    ],
  },
];

function validValue(value: number) {
  return Number.isFinite(value) && value >= 0;
}

export function OnlineChart({ samples, hours, now = Date.now() }: { samples: ServerTelemetrySample[]; hours: 3 | 24; now?: number }) {
  const { start, end, rows } = useMemo(() => {
    const end = now;
    const start = end - hours * HOUR_MS;
    const byTime = new Map<number, ChartSample["values"]>();
    for (const { recordedAt, onlineCount, mspt } of samples) {
      const t = Date.parse(recordedAt);
      if (!(t >= start && t <= end)) continue;
      const values = byTime.get(t) ?? {};
      if (validValue(onlineCount)) values.online = onlineCount;
      if (validValue(mspt)) values.mspt = mspt;
      if (values.online !== undefined || values.mspt !== undefined) byTime.set(t, values);
    }
    const rows = Array.from(byTime, ([t, values]) => ({ t, values })).sort((a, b) => a.t - b.t);
    return { start, end, rows };
  }, [hours, samples, now]);

  return <Chart samples={rows} series={series} start={start} end={end} maxGapMs={MAX_SAMPLE_GAP_MS}
    compact
    height={hours === 3 ? 184 : 220}
    ariaLabel={`Онлайн и MSPT за последние ${hours === 3 ? "3 часа" : "24 часа"}`} />;
}
