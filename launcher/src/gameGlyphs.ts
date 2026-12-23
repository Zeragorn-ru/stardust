import { minecraftGlyphs, type GameGlyph } from "./api";
import { normalizeMinecraftText } from "./minecraftText";

type CachedGlyph = GameGlyph | null;
const cache = new Map<string, CachedGlyph>();
const pending = new Map<string, (glyph: CachedGlyph) => void>();
const inFlight = new Map<string, Promise<CachedGlyph>>();
let scheduled = false;
let loading = false;
let retryAfter = 0;

export function gameCharacters(text: string): string[] {
  return Array.from(normalizeMinecraftText(text));
}

async function flush() {
  scheduled = false;
  if (loading || !pending.size) return;
  loading = true;
  const batch = Array.from(pending).slice(0, 128);
  for (const [char] of batch) pending.delete(char);
  const glyphs = Date.now() < retryAfter
    ? null
    : await minecraftGlyphs(batch.map(([char]) => char).join("")).catch(() => null);
  if (!glyphs && Date.now() >= retryAfter) retryAfter = Date.now() + 15_000;
  for (const [char, done] of batch) {
    const glyph = glyphs?.[char] ?? null;
    // Не запоминаем отсутствующие символы: ассеты могут ещё скачиваться.
    if (glyph) {
      if (cache.size >= 256) cache.delete(cache.keys().next().value!);
      cache.set(char, glyph);
    }
    inFlight.delete(char);
    done(glyph);
  }
  loading = false;
  schedule();
}

function schedule() {
  if (scheduled || loading || !pending.size) return;
  scheduled = true;
  queueMicrotask(() => void flush());
}

function lookup(char: string): Promise<CachedGlyph> {
  if (cache.has(char)) return Promise.resolve(cache.get(char)!);
  const existing = inFlight.get(char);
  if (existing) return existing;
  const result = new Promise<CachedGlyph>((resolve) => pending.set(char, resolve));
  inFlight.set(char, result);
  schedule();
  return result;
}

export async function gameGlyphRun(chars: readonly string[]): Promise<GameGlyph[] | null> {
  const glyphs = await Promise.all(chars.map(lookup));
  return glyphs.every((glyph): glyph is GameGlyph => glyph !== null) ? glyphs : null;
}
