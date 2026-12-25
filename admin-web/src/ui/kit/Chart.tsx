import { useEffect, useId, useMemo, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent } from "react";
import "./chart.css";

export interface ChartSample {
  t: number;
  values: Partial<Record<string, number>>;
}

export interface ChartSeries {
  key: string;
  label: string;
  /** Положительное значение, соответствующее 100% на общей шкале. */
  reference: number;
  tone: "primary" | "blue";
  formatValue: (v: number) => string;
  smooth?: boolean;
}

export interface ChartProps {
  series: ChartSeries[];
  /** Замеры в порядке возрастания времени, без повторов. */
  samples: ChartSample[];
  start: number;
  end: number;
  maxGapMs: number;
  height?: number;
  ariaLabel: string;
  thresholds?: { value: number; level: "warn" | "bad"; label: string }[];
}

const HOUR_MS = 3_600_000;
const TABLE_PAGE_SIZE = 100;
const tickTime = new Intl.DateTimeFormat("ru-RU", { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
const tickDate = new Intl.DateTimeFormat("ru-RU", { day: "2-digit", month: "2-digit" });
const fullTime = new Intl.DateTimeFormat("ru-RU", {
  day: "numeric", month: "long", hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23",
});

function lowerBound(samples: ChartSample[], time: number) {
  let left = 0;
  let right = samples.length;
  while (left < right) {
    const mid = (left + right) >>> 1;
    if (samples[mid].t < time) left = mid + 1;
    else right = mid;
  }
  return left;
}

function sampleAt(samples: ChartSample[], time: number, maxGapMs: number) {
  const next = lowerBound(samples, time);
  const a = samples[next - 1];
  const b = samples[next];
  const distanceA = a ? time - a.t : Infinity;
  const distanceB = b ? b.t - time : Infinity;
  // Не привязываем курсор через пустой интервал к замеру на другом его конце.
  return Math.min(distanceA, distanceB) <= maxGapMs / 2 ? (distanceA < distanceB ? a : b) : undefined;
}

function axisStep(peak: number) {
  const target = peak / 4;
  const scale = 10 ** Math.floor(Math.log10(target));
  return ([1, 2, 2.5, 5, 10].find((step) => step * scale >= target) ?? 10) * scale;
}

type PlotPoint = { t: number; x: number; y: number };

function linePath(points: PlotPoint[], smooth?: boolean) {
  const xy = (x: number, y: number) => `${x.toFixed(2)},${y.toFixed(2)}`;
  if (!smooth) return `M${points.map(({ x, y }) => xy(x, y)).join("L")}`;

  const slopes = points.slice(1).map((b, i) => (b.y - points[i].y) / (b.x - points[i].x));
  const tangent = (i: number) => {
    const a = slopes[i - 1] ?? slopes[i];
    const b = slopes[i] ?? a;
    // Сглаживание не добавляет пиков между реальными замерами.
    return a * b > 0 ? Math.sign(a) * Math.min(Math.abs(a), Math.abs(b)) : 0;
  };
  return `M${xy(points[0].x, points[0].y)}` + points.slice(1).map((b, i) => {
    const a = points[i];
    const dx = (b.x - a.x) / 3;
    return `C${xy(a.x + dx, a.y + dx * tangent(i))} ${xy(b.x - dx, b.y - dx * tangent(i + 1))} ${xy(b.x, b.y)}`;
  }).join("");
}

const percent = (v: number, reference: number) => (v / reference) * 100;

export function Chart({ samples, series, start, end, maxGapMs, height = 204, ariaLabel, thresholds }: ChartProps) {
  const plotRef = useRef<HTMLDivElement>(null);
  const touch = useRef<{ id: number; x: number; y: number; dragging: boolean } | null>(null);
  const hintId = useId();
  const [width, setWidth] = useState(0);
  const [chosen, setChosen] = useState<number | null>(null);
  const [preview, setPreview] = useState<number | null>(null);

  const latest = samples[samples.length - 1];
  const hasSamples = samples.length > 0;
  const time = preview ?? (chosen !== null && chosen >= start && chosen <= end ? chosen : latest?.t);
  const sample = time === undefined ? undefined : sampleAt(samples, time, maxGapMs);
  const selectedTime = sample?.t ?? time;
  const values = series.map(({ key, label, formatValue }) => {
    const value = sample?.values[key];
    return value === undefined ? `${label}: нет замера` : `${label}: ${formatValue(value)}`;
  });

  useEffect(() => {
    const element = plotRef.current;
    if (!element) return;
    const observer = new ResizeObserver(([entry]) => setWidth(Math.floor(entry.contentRect.width)));
    observer.observe(element);
    return () => observer.disconnect();
  }, [hasSamples]);

  const geometry = useMemo(() => {
    if (width <= 0 || !hasSamples) return null;
    let peak = 100;
    for (const { values } of samples) {
      for (const { key, reference } of series) {
        peak = Math.max(peak, percent(values[key] ?? 0, reference));
      }
    }
    for (const { value } of thresholds ?? []) peak = Math.max(peak, value);
    const step = axisStep(peak);
    const top = 16;
    const bottom = height - 43;
    const intervals = Math.ceil(peak / step);
    const ceiling = step * intervals;
    const left = String(ceiling).length * 9 + 21;
    const right = width - 12;
    if (right <= left) return null;
    const x = (t: number) => left + ((t - start) / (end - start)) * (right - left);
    const y = (v: number) => bottom - (v / ceiling) * (bottom - top);
    const yTicks = Array.from({ length: intervals + 1 }, (_, i) => i * step);

    const xTicks: number[] = [];
    const tickStep = (end - start <= 3 * HOUR_MS ? 1 : right - left < 400 ? 6 : 4) * HOUR_MS;
    // Выравниваем по локальным часам (в том числе в поясах со смещением на полчаса).
    const offset = new Date(start).getTimezoneOffset() * 60_000;
    for (let t = Math.ceil((start - offset) / tickStep) * tickStep + offset; t <= end; t += tickStep) {
      if (x(t) >= 26 && x(t) <= width - 26) xTicks.push(t);
    }

    const lines = series.map(({ key, reference, tone, smooth }) => {
      const segments: PlotPoint[][] = [];
      let segment: PlotPoint[] = [];
      for (const { t, values } of samples) {
        const value = values[key];
        const previous = segment[segment.length - 1];
        if (previous && (value === undefined || t - previous.t > maxGapMs)) {
          segments.push(segment);
          segment = [];
        }
        if (value !== undefined) segment.push({ t, x: x(t), y: y(percent(value, reference)) });
      }
      if (segment.length > 0) segments.push(segment);
      return { key, tone, segments: segments.map((points) => ({
        first: points[0],
        path: points.length > 1 ? linePath(points, smooth) : null,
      })) };
    });
    return { x, y, top, bottom, left, right, xTicks, yTicks, lines };
  }, [end, height, maxGapMs, hasSamples, samples, series, start, thresholds, width]);

  function pointerTime(event: PointerEvent<HTMLDivElement>) {
    if (!geometry) return null;
    // На суточной шкале один пиксель может быть шире допуска по времени.
    if (event.target instanceof SVGCircleElement && event.target.dataset.time) {
      return Number(event.target.dataset.time);
    }
    const rect = event.currentTarget.getBoundingClientRect();
    const x = (event.clientX - rect.left) * width / rect.width;
    const fraction = (x - geometry.left) / (geometry.right - geometry.left);
    return Math.round(start + Math.max(0, Math.min(1, fraction)) * (end - start));
  }

  function onPointerMove(event: PointerEvent<HTMLDivElement>) {
    if (event.pointerType === "mouse") {
      setPreview(pointerTime(event));
    } else if (touch.current?.id === event.pointerId) {
      const gesture = touch.current;
      if (Math.abs(event.clientX - gesture.x) > Math.max(6, Math.abs(event.clientY - gesture.y))) gesture.dragging = true;
      if (gesture.dragging) setChosen(pointerTime(event));
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (selectedTime === undefined) return;
    const index = lowerBound(samples, selectedTime);
    let next: number;
    switch (event.key) {
      case "ArrowLeft": case "ArrowDown": next = index - 1; break;
      case "ArrowRight": case "ArrowUp": next = index + (sample ? 1 : 0); break;
      case "Home": next = 0; break;
      case "End": next = samples.length - 1; break;
      case "Escape":
        setPreview(null);
        setChosen(null);
        return;
      default: return;
    }
    event.preventDefault();
    setPreview(null);
    setChosen(samples[Math.max(0, Math.min(samples.length - 1, next))].t);
  }

  if (!latest) return <p className="kit-chart-empty">Нет замеров за этот период.</p>;

  const readoutTime = selectedTime ?? latest.t;
  return (
    <div className="kit-chart">
      <ul className="kit-chart-legend" aria-label="Легенда графика">
        {series.map(({ key, label, reference, tone, formatValue }) => (
          <li key={key} className={`kit-chart-series--${tone}`}>
            <span className="kit-chart-swatch" aria-hidden="true" />
            <span>{label} <span className="kit-chart-reference">(100% = {formatValue(reference)})</span></span>
          </li>
        ))}
      </ul>
      <div
        ref={plotRef}
        className="kit-chart-plot"
        style={{ height }}
        tabIndex={0}
        role="slider"
        aria-label={ariaLabel}
        aria-describedby={hintId}
        aria-valuemin={0}
        aria-valuemax={Math.ceil((end - start) / 1000)}
        aria-valuenow={Math.round((readoutTime - start) / 1000)}
        aria-valuetext={[fullTime.format(readoutTime), ...values].join("; ")}
        onKeyDown={onKeyDown}
        onPointerMove={onPointerMove}
        onPointerLeave={() => setPreview(null)}
        onPointerDown={(event) => {
          if (!event.isPrimary || event.button !== 0) return;
          touch.current = { id: event.pointerId, x: event.clientX, y: event.clientY, dragging: false };
        }}
        onPointerUp={(event) => {
          if (touch.current?.id !== event.pointerId) return;
          if (touch.current.dragging || Math.abs(event.clientY - touch.current.y) < 8) {
            setPreview(null);
            setChosen(pointerTime(event));
          }
          touch.current = null;
        }}
        onPointerCancel={() => { touch.current = null; }}
      >
        {geometry && (
          <svg viewBox={`0 0 ${width} ${height}`} aria-hidden="true">
            <g className="kit-chart-grid">
              {geometry.yTicks.map((v) => (
                <g key={v}>
                  <line x1={geometry.left} x2={geometry.right} y1={geometry.y(v)} y2={geometry.y(v)} />
                  <text x={geometry.left - 7} y={geometry.y(v)} dy=".35em" textAnchor="end">{v}%</text>
                </g>
              ))}
              {thresholds?.map(({ value, level }) => (
                <line key={value} className={`kit-chart-threshold kit-chart-threshold--${level}`}
                  x1={geometry.left} x2={geometry.right} y1={geometry.y(value)} y2={geometry.y(value)} />
              ))}
              {geometry.xTicks.map((t, i) => {
                const date = tickDate.format(t);
                return (
                  <g key={t}>
                    <line x1={geometry.x(t)} x2={geometry.x(t)} y1={geometry.bottom} y2={geometry.bottom + 4} />
                    <text x={geometry.x(t)} y={geometry.bottom + 19} textAnchor="middle">{tickTime.format(t)}</text>
                    {(i === 0 || date !== tickDate.format(geometry.xTicks[i - 1])) && (
                      <text x={geometry.x(t)} y={geometry.bottom + 36} textAnchor="middle">{date}</text>
                    )}
                  </g>
                );
              })}
            </g>
            {geometry.lines.map(({ key, tone, segments }) => (
              <g key={key} className={`kit-chart-series--${tone}`}>
                {segments.map(({ first, path }) => path === null ? (
                  <circle className="kit-chart-dot" key={first.t} data-time={first.t} cx={first.x} cy={first.y} r={4} />
                ) : <path className="kit-chart-line" key={first.t} d={path} />)}
              </g>
            ))}
            <line className="kit-chart-crosshair" x1={geometry.x(readoutTime)} x2={geometry.x(readoutTime)} y1={geometry.top} y2={geometry.bottom} />
            {sample && series.map(({ key, reference, tone }) => {
              const value = sample.values[key];
              return value === undefined ? null : (
                <circle key={key} className={`kit-chart-marker kit-chart-series--${tone}`}
                  cx={geometry.x(sample.t)} cy={geometry.y(percent(value, reference))} r={5} />
              );
            })}
          </svg>
        )}
      </div>
      <div className="kit-chart-readout">
        <div className="kit-chart-values">
          {sample ? values.map((value, i) => <strong key={series[i].key}>{value}</strong>) : <strong>Нет замера</strong>}
        </div>
        <time dateTime={new Date(readoutTime).toISOString()}>{fullTime.format(readoutTime)}</time>
      </div>
      {thresholds && thresholds.length > 0 && (
        <p className="kit-chart-hint">Пунктиры: {thresholds.map(({ label }) => label).join(" · ")}.</p>
      )}
      <p className="kit-chart-hint" id={hintId}>Коснитесь графика или используйте стрелки. Разрыв линии означает, что замеров нет.</p>
      <ChartTable samples={samples} series={series} ariaLabel={ariaLabel} />
    </div>
  );
}

function ChartTable({ samples, series, ariaLabel }: Pick<ChartProps, "samples" | "series" | "ariaLabel">) {
  const [open, setOpen] = useState(false);
  const [page, setPage] = useState(0);
  const pageCount = Math.ceil(samples.length / TABLE_PAGE_SIZE);
  const currentPage = Math.min(page, pageCount - 1);
  const end = samples.length - currentPage * TABLE_PAGE_SIZE;
  const rows = open ? samples.slice(Math.max(0, end - TABLE_PAGE_SIZE), end).reverse() : [];
  return (
    <details className="kit-chart-table" onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary>Таблица замеров</summary>
      {open && (
        <>
          {pageCount > 1 && <div className="kit-chart-pages">
            <button type="button" disabled={currentPage === 0} onClick={() => setPage(currentPage - 1)}>Новее</button>
            <span aria-live="polite">{currentPage + 1} из {pageCount}</span>
            <button type="button" disabled={currentPage === pageCount - 1} onClick={() => setPage(currentPage + 1)}>Старее</button>
          </div>}
          <table aria-label={ariaLabel}>
            <thead><tr>
              <th scope="col">Время замера</th>
              {series.map(({ key, label }) => <th key={key} scope="col">{label}</th>)}
            </tr></thead>
            <tbody>{rows.map(({ t, values }) => (
              <tr key={t}>
                <td><time dateTime={new Date(t).toISOString()}>{fullTime.format(t)}</time></td>
                {series.map(({ key, formatValue }) => {
                  const value = values[key];
                  return <td key={key}>{value === undefined ? "—" : formatValue(value)}</td>;
                })}
              </tr>
            ))}</tbody>
          </table>
        </>
      )}
    </details>
  );
}
