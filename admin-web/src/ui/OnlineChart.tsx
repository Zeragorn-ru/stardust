import { useMemo } from "react";
import type { ServerTelemetrySample } from "../types";
import { Chart } from "./kit/Chart";
import type { ChartProps, ChartSample, ChartSeries } from "./kit/Chart";

const HOUR_MS = 3_600_000;
// Мод отправляет замер раз в 300 тиков (15 с при 20 TPS). Даём запас
// на просадки TPS и доставку, но не соединяем замеры через долгую паузу.
const MAX_SAMPLE_GAP_MS = 60_000;

/** При 20 TPS на тик отведено 50 мс; 40 мс — предупредительный порог. */
export const MSPT_WARN = 40;
export const MSPT_BAD = 50;

const msptFormat = new Intl.NumberFormat("ru-RU", { minimumFractionDigits: 1, maximumFractionDigits: 1 });
const msptThresholds: ChartProps["thresholds"] = [
  { value: MSPT_WARN / MSPT_BAD * 100, level: "warn", label: `${MSPT_WARN} мс — предупреждение` },
  { value: 100, level: "bad", label: `${MSPT_BAD} мс — лимит на тик` },
];

function validValue(value: number) {
  return Number.isFinite(value) && value >= 0;
}

export function OnlineChart({ samples, hours }: { samples: ServerTelemetrySample[]; hours: 3 | 24 }) {
  const { start, end, rows, series, hasMspt } = useMemo(() => {
    const end = Date.now();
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
    // Лимита игроков в телеметрии нет: берём пик за выбранный период,
    // а при нулевом онлайне оставляем ненулевую базу для шкалы.
    const peakOnline = rows.reduce((peak, { values }) => Math.max(peak, values.online ?? 0), 1);
    const series: ChartSeries[] = [
      { key: "online", label: "Онлайн", reference: peakOnline, tone: "primary", formatValue: (v) => `${v} чел.` },
      { key: "mspt", label: "MSPT", reference: MSPT_BAD, tone: "blue", formatValue: (v) => `${msptFormat.format(v)} мс`, smooth: true },
    ];
    return { start, end, rows, series, hasMspt: rows.some(({ values }) => values.mspt !== undefined) };
  }, [hours, samples]);

  return <Chart samples={rows} series={series} start={start} end={end} maxGapMs={MAX_SAMPLE_GAP_MS}
    height={hours === 3 ? 184 : 220} thresholds={hasMspt ? msptThresholds : undefined}
    ariaLabel={`Онлайн и MSPT за последние ${hours === 3 ? "3 часа" : "24 часа"}`} />;
}
