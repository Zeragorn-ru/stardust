import { useEffect, useState } from "react";

/**
 * Текущее время с тиком раз в intervalMs. Нужно, чтобы относительные
 * подписи («данные устарели 2 мин назад») не застывали на экране, пока
 * данные не обновятся.
 */
export function useNow(intervalMs = 15_000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), intervalMs);
    return () => window.clearInterval(timer);
  }, [intervalMs]);
  return now;
}
