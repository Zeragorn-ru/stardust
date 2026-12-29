// Подсветка поискового совпадения в нике и UUID. Возвращаем сегменты
// текста, чтобы рендерить <mark> только на совпавших кусках (с сохранением
// McText для ника).

export type HighlightPart = { text: string; hit: boolean };

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/// Сегменты обычного текста (ник) по вхождению поисковой строки без учёта
/// регистра. Спецсимволы regex экранируются — ввод пользователя не является
/// шаблоном.
export function highlightParts(text: string, query: string): HighlightPart[] {
  const needle = query.trim();
  if (!needle || !text) return [{ text, hit: false }];

  const regex = new RegExp(escapeRegExp(needle), "giu");
  const parts: HighlightPart[] = [];
  let last = 0;
  for (const match of text.matchAll(regex)) {
    const index = match.index ?? 0;
    if (match[0].length === 0) continue;
    if (index > last) parts.push({ text: text.slice(last, index), hit: false });
    parts.push({ text: match[0], hit: true });
    last = index + match[0].length;
  }
  if (last < text.length) parts.push({ text: text.slice(last), hit: false });
  return parts.length > 0 ? parts : [{ text, hit: false }];
}

/// Сегменты UUID: поиск идёт по нормализованному виду (без дефисов и без
/// учёта регистра), а подсвечиваются исходные символы вместе с дефисами
/// внутри найденного диапазона.
export function highlightUuidParts(uuid: string, query: string): HighlightPart[] {
  const needle = query.trim().replace(/-/g, "").toLowerCase();
  if (!needle) return [{ text: uuid, hit: false }];

  const normalizedChars: string[] = [];
  const originalIndex: number[] = [];
  for (let i = 0; i < uuid.length; i++) {
    const ch = uuid[i];
    if (ch === "-") continue;
    normalizedChars.push(ch.toLowerCase());
    originalIndex.push(i);
  }
  const normalized = normalizedChars.join("");

  const ranges: Array<[number, number]> = [];
  let from = 0;
  while (from <= normalized.length - needle.length) {
    const found = normalized.indexOf(needle, from);
    if (found === -1) break;
    const start = originalIndex[found];
    const end = originalIndex[found + needle.length - 1] + 1;
    if (start !== undefined && end > start) ranges.push([start, end]);
    from = found + needle.length;
  }
  if (ranges.length === 0) return [{ text: uuid, hit: false }];

  const parts: HighlightPart[] = [];
  let last = 0;
  for (const [start, end] of ranges) {
    if (start > last) parts.push({ text: uuid.slice(last, start), hit: false });
    parts.push({ text: uuid.slice(start, end), hit: true });
    last = end;
  }
  if (last < uuid.length) parts.push({ text: uuid.slice(last), hit: false });
  return parts;
}
