// Мелкие утилиты форматирования, общие для всей админки.

/// Человекочитаемый размер: 1536 → "1.5 KB".
export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = bytes / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(1)} ${units[i]}`;
}

export function parseDate(value: string): Date | null {
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? null : date;
}

export function formatTelemetryTime(value: string): string {
  return parseDate(value)?.toLocaleTimeString("ru-RU", {
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
  }) ?? "—";
}

export function formatDateTime(value: string, options: Intl.DateTimeFormatOptions = {}): string {
  const date = parseDate(value);
  if (!date) return "—";
  return date.toLocaleString("ru-RU", {
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
    ...options,
  });
}

/// Время в игре: 45 с / 5 мин / 1 ч 5 мин. Одна реализация для таблицы
/// аккаунтов и карточки игрока — раньше они расходились («45с» vs «45 с»).
export function formatPlaytime(seconds?: number): string {
  if (seconds == null) return "—";
  if (seconds < 60) return `${seconds} с`;
  const m = Math.floor(seconds / 60);
  if (m < 60) return `${m} мин`;
  const h = Math.floor(m / 60);
  const rem = m % 60;
  return rem > 0 ? `${h} ч ${rem} мин` : `${h} ч`;
}


/// Русское склонение числительного: 1 минуту / 2 минуты / 5 минут.
export function pluralRu(count: number, one: string, few: string, many: string): string {
  const abs = Math.abs(count);
  const mod10 = abs % 10;
  const mod100 = abs % 100;
  if (mod10 === 1 && mod100 !== 11) return one;
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return few;
  return many;
}

/// Относительное время для таблицы аккаунтов и отметки обновления
/// статистики: «только что», «5 минут назад», «2 дня назад». Для старых
/// дат — месяцы/годы; точную дату показываем в title.
export function formatRelativeTime(value: string | number, now: number = Date.now()): string {
  const date = typeof value === "number" ? new Date(value) : parseDate(value);
  if (!date || Number.isNaN(date.getTime())) return "—";
  const diffMs = Math.max(0, now - date.getTime());
  const seconds = Math.floor(diffMs / 1000);
  if (seconds < 60) return "только что";
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} ${pluralRu(minutes, "минуту", "минуты", "минут")} назад`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} ${pluralRu(hours, "час", "часа", "часов")} назад`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days} ${pluralRu(days, "день", "дня", "дней")} назад`;
  if (days < 365) {
    const months = Math.floor(days / 30);
    return `${months} ${pluralRu(months, "месяц", "месяца", "месяцев")} назад`;
  }
  const years = Math.floor(days / 365);
  return `${years} ${pluralRu(years, "год", "года", "лет")} назад`;
}

/// Короткий sha1 для отображения (первые 10 символов).
export function shortSha(sha1: string): string {
  return sha1.slice(0, 10);
}

/// Имя файла из пути: "mods/sodium.jar" → "sodium.jar".
export function baseName(path: string): string {
  const i = path.lastIndexOf("/");
  return i >= 0 ? path.slice(i + 1) : path;
}

/// Нормализует путь каталога: убирает ведущие/повторные/висячие слэши.
/// "/mods//" → "mods", "" → "".
export function normalizeDir(dir: string): string {
  return dir
    .split("/")
    .filter((s) => s.length > 0)
    .join("/");
}

/// Родительский каталог: "config/foo/bar" → "config/foo", "mods" → "".
export function parentDir(dir: string): string {
  const norm = normalizeDir(dir);
  const i = norm.lastIndexOf("/");
  return i >= 0 ? norm.slice(0, i) : "";
}

/// Делает стабильный modId из имени файла: убирает каталог, расширение и
/// типичные суффиксы версии, приводит к нижнему регистру и slug-формату.
/// "mods/Sodium-fabric-0.5.3+mc1.20.jar" → "sodium".
export function slugifyModId(path: string): string {
  let name = baseName(path);
  // Убираем расширение (.jar/.zip/.disabled и т.п.).
  name = name.replace(/\.[^.]+$/, "");
  // Отрезаем всё начиная с первого «версионного» сегмента: цифры после
  // дефиса/подчёркивания (напр. "-0.5.3", "_1.20", "-fabric-1.20").
  name = name.replace(/[-_](v?\d.*)$/i, "");
  // Известные суффиксы загрузчиков/сторон без версии.
  name = name.replace(/[-_](fabric|forge|neoforge|quilt|client|server)$/i, "");
  // Приводим к slug: латиница/цифры через дефис.
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}
