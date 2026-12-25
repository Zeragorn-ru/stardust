import { useEffect, useId, useMemo, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent } from "react";
import "./chart.css";

export interface ChartPoint {
  t: number;
  v: number;
}

export interface ChartProps {
  points: ChartPoint[];
  start: number;
  end: number;
  maxGapMs: number;
  height?: number;
  ariaLabel: string;
  /**
   * Единица измерения серии (шапка над графиком и текст readout).
   * По умолчанию — «Игроков» (онлайн). Для MSPT/TPS передают своё.
   */
  unit?: string;
  /**
   * Форматтер значения в readout и таблице замеров. По умолчанию
   * целое число (онлайн); для дробных метрик передают .toFixed(1).
   */
  formatValue?: (v: number) => string;
  /**
   * Пороги [warn, bad]: левее warn зона нормы (подкраска сетки не нужна),
   * между warn и bad — warn, выше — bad. Рисует горизонтальные пунктиры
   * на уровнях порогов с подписями справа.
   */
  thresholds?: [number, number];
}

const HOUR_MS = 3_600_000;
const TABLE_PAGE_SIZE = 100;
const tickTime = new Intl.DateTimeFormat("ru-RU", { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
const tickDate = new Intl.DateTimeFormat("ru-RU", { day: "2-digit", month: "2-digit" });
const fullTime = new Intl.DateTimeFormat("ru-RU", {
  day: "numeric", month: "long", hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23",
});

function lowerBound(points: ChartPoint[], time: number) {
  let left = 0;
  let right = points.length;
  while (left < right) {
    const mid = (left + right) >>> 1;
    if (points[mid].t < time) left = mid + 1;
    else right = mid;
  }
  return left;
}

function pointAt(points: ChartPoint[], time: number, maxGapMs: number) {
  const next = lowerBound(points, time);
  const a = points[next - 1];
  const b = points[next];
  const distanceA = a ? time - a.t : Infinity;
  const distanceB = b ? b.t - time : Infinity;
  const distance = Math.min(distanceA, distanceB);
  // Не привязываем курсор через пустой интервал к замеру на другом его конце.
  return distance <= maxGapMs / 2 ? (distanceA < distanceB ? a : b) : undefined;
}

function axisStep(peak: number) {
  const target = peak / 4;
  const scale = 10 ** Math.max(0, Math.floor(Math.log10(target || 1)));
  return ([1, 2, 5, 10].find((step) => step * scale >= target) ?? 10) * scale;
}

export function Chart({ points, start, end, maxGapMs, height = 204, ariaLabel, unit = "Игроков", formatValue = String, thresholds }: ChartProps) {
  const plotRef = useRef<HTMLDivElement>(null);
  const touch = useRef<{ id: number; x: number; y: number; dragging: boolean } | null>(null);
  const hintId = useId();
  const [width, setWidth] = useState(0);
  const [chosen, setChosen] = useState<number | null>(null);
  const [preview, setPreview] = useState<number | null>(null);

  const latest = points[points.length - 1];
  const hasPoints = points.length > 0;
  const time = preview ?? (chosen !== null && chosen >= start && chosen <= end ? chosen : latest?.t);
  const point = time === undefined ? undefined : pointAt(points, time, maxGapMs);
  const selectedTime = point?.t ?? time;

  useEffect(() => {
    const element = plotRef.current;
    if (!element) return;
    const observer = new ResizeObserver(([entry]) => setWidth(Math.floor(entry.contentRect.width)));
    observer.observe(element);
    return () => observer.disconnect();
  }, [hasPoints]);

  const geometry = useMemo(() => {
    if (width <= 0 || !latest) return null;
    const peak = points.reduce((max, { v }) => Math.max(max, v), 0);
    const step = axisStep(peak);
    const top = 16;
    const bottom = height - 43;
    const intervals = Math.max(1, Math.ceil(peak / step));
    const left = Math.max(28, String(step * intervals).length * 9 + 9);
    const right = width - 12;
    const x = (t: number) => left + ((t - start) / (end - start)) * (right - left);
    const y = (v: number) => bottom - (v / (step * intervals)) * (bottom - top);
    const yTicks = Array.from({ length: intervals + 1 }, (_, i) => i * step);

    const xTicks: number[] = [];
    const tickStep = (end - start <= 3 * HOUR_MS ? 1 : right - left < 400 ? 6 : 4) * HOUR_MS;
    // Выравниваем по локальным часам (в том числе в поясах со смещением на полчаса).
    const offset = new Date(start).getTimezoneOffset() * 60_000;
    for (let t = Math.ceil((start - offset) / tickStep) * tickStep + offset; t <= end; t += tickStep) {
      if (x(t) >= 26 && x(t) <= width - 26) xTicks.push(t);
    }

    const segments: ChartPoint[][] = [];
    let segment: ChartPoint[] = [];
    for (const point of points) {
      const previous = segment[segment.length - 1];
      if (previous && point.t - previous.t > maxGapMs) {
        segments.push(segment);
        segment = [];
      }
      segment.push(point);
    }
    if (segment.length > 0) segments.push(segment);
    const lines = segments.map((segment) => ({
      first: segment[0],
      coordinates: segment.length === 1 ? null : segment.map(({ t, v }) => `${x(t).toFixed(2)},${y(v).toFixed(2)}`).join(" "),
    }));
    return { x, y, top, bottom, left, right, xTicks, yTicks, lines };
  }, [end, height, maxGapMs, latest, points, start, width]);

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
    const index = lowerBound(points, selectedTime);
    let next: number;
    switch (event.key) {
      case "ArrowLeft": case "ArrowDown": next = index - 1; break;
      case "ArrowRight": case "ArrowUp": next = index + (point ? 1 : 0); break;
      case "Home": next = 0; break;
      case "End": next = points.length - 1; break;
      case "Escape":
        setPreview(null);
        setChosen(null);
        return;
      default: return;
    }
    event.preventDefault();
    setPreview(null);
    setChosen(points[Math.max(0, Math.min(points.length - 1, next))].t);
  }

  if (!latest) return <p className="kit-chart-empty">Нет замеров за этот период.</p>;

  const readoutTime = selectedTime ?? latest.t;
  return (
    <div className="kit-chart">
      <span className="kit-chart-unit">{unit}</span>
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
        aria-valuetext={`${fullTime.format(readoutTime)}, ${point ? `${unit.toLowerCase()}: ${formatValue(point.v)}` : "нет замера"}`}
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
                  <text x={geometry.left - 7} y={geometry.y(v)} dy=".35em" textAnchor="end">{v}</text>
                </g>
              ))}
              {thresholds?.map((limit, i) => {
                // Порог виден, только если попадает в вертикальный диапазон шкалы.
                const y = geometry.y(limit);
                if (y < geometry.top || y > geometry.bottom) return null;
                return (
                  <g key={limit} className={`kit-chart-threshold${i === 1 ? " kit-chart-threshold--bad" : ""}`}>
                    <line x1={geometry.left} x2={geometry.right} y1={y} y2={y} />
                    <text x={geometry.right - 4} y={y} dy="-3px" textAnchor="end">{formatValue(limit)}</text>
                  </g>
                );
              })}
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
            {geometry.lines.map(({ first, coordinates }) => coordinates === null ? (
              <circle className="kit-chart-dot" key={first.t} data-time={first.t} cx={geometry.x(first.t)} cy={geometry.y(first.v)} r={4} />
            ) : <polyline className="kit-chart-line" key={first.t} points={coordinates} />)}
            <line className="kit-chart-crosshair" x1={geometry.x(readoutTime)} x2={geometry.x(readoutTime)} y1={geometry.top} y2={geometry.bottom} />
            {point && <circle className="kit-chart-marker" cx={geometry.x(point.t)} cy={geometry.y(point.v)} r={5} />}
          </svg>
        )}
      </div>
      <div className="kit-chart-readout">
        <strong>{point ? `${unit}: ${formatValue(point.v)}` : "Нет замера"}</strong>
        <time dateTime={new Date(readoutTime).toISOString()}>{fullTime.format(readoutTime)}</time>
      </div>
      <p className="kit-chart-hint" id={hintId}>Коснитесь графика или используйте стрелки. Разрыв линии означает, что замеров нет.</p>
      <ChartTable points={points} unit={unit} formatValue={formatValue} ariaLabel={ariaLabel} />
    </div>
  );
}

function ChartTable({ points, unit, formatValue, ariaLabel }: { points: ChartPoint[]; unit: string; formatValue: (v: number) => string; ariaLabel: string }) {
  const [open, setOpen] = useState(false);
  const [page, setPage] = useState(0);
  const pageCount = Math.ceil(points.length / TABLE_PAGE_SIZE);
  const currentPage = Math.min(page, pageCount - 1);
  const end = points.length - currentPage * TABLE_PAGE_SIZE;
  const rows = open ? points.slice(Math.max(0, end - TABLE_PAGE_SIZE), end).reverse() : [];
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
            <thead><tr><th scope="col">Время замера</th><th scope="col">{unit}</th></tr></thead>
            <tbody>{rows.map(({ t, v }) => (
              <tr key={t}><td><time dateTime={new Date(t).toISOString()}>{fullTime.format(t)}</time></td><td>{formatValue(v)}</td></tr>
            ))}</tbody>
          </table>
        </>
      )}
    </details>
  );
}
