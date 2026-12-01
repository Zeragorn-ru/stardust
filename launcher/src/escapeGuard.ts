/**
 * Гард от «esc-esc»: Escape, потраченный на закрытие экрана-настроек
 * (настройки, экран «Сборка», новости), не должен в то же нажатие или
 * следующим быстрым нажатием останавливать сборку на главном экране.
 *
 * Экран, закрывшийся по Escape, ставит штамп (markEscapeConsumed),
 * а abort-ветка на главном экране игнорирует Escape, потраченный
 * недавно (escapeRecentlyConsumed). Окно 500 мс: повторное нажатие
 * после закрытия экрана — уже осознанный Escape на главном.
 */

const CONSUME_WINDOW_MS = 500;

let lastConsumedAt = 0;

export function markEscapeConsumed(): void {
  lastConsumedAt = Date.now();
}

export function escapeRecentlyConsumed(): boolean {
  return Date.now() - lastConsumedAt < CONSUME_WINDOW_MS;
}
