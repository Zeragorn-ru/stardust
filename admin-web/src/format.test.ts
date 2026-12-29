import { describe, expect, it } from "vitest";
import {
  baseName,
  formatPlaytime,
  formatRelativeTime,
  formatSize,
  normalizeDir,
  parentDir,
  parseDate,
  pluralRu,
  shortSha,
  slugifyModId,
} from "./format";

describe("formatSize", () => {
  it("оставляет байты как есть", () => {
    expect(formatSize(512)).toBe("512 B");
  });

  it("масштабируется в KB/MB", () => {
    expect(formatSize(1536)).toBe("1.5 KB");
    expect(formatSize(1048576)).toBe("1.0 MB");
  });
});

describe("parseDate", () => {
  it("разбирает ISO-дату", () => {
    expect(parseDate("2026-12-23T10:00:00Z")?.toISOString()).toBe("2026-12-23T10:00:00.000Z");
  });

  it("на мусоре возвращает null", () => {
    expect(parseDate("не дата")).toBeNull();
  });
});

describe("formatPlaytime", () => {
  it("секунды — до минуты", () => {
    expect(formatPlaytime(45)).toBe("45 с");
  });

  it("минуты — до часа", () => {
    expect(formatPlaytime(300)).toBe("5 мин");
  });

  it("часы с остатком минут", () => {
    expect(formatPlaytime(3900)).toBe("1 ч 5 мин");
    expect(formatPlaytime(7200)).toBe("2 ч");
  });

  it("без данных — прочерк", () => {
    expect(formatPlaytime()).toBe("—");
  });
});

describe("пути", () => {
  it("baseName отрезает каталог", () => {
    expect(baseName("mods/sodium.jar")).toBe("sodium.jar");
    expect(baseName("sodium.jar")).toBe("sodium.jar");
  });

  it("normalizeDir убирает лишние слэши", () => {
    expect(normalizeDir("/mods//config/")).toBe("mods/config");
    expect(normalizeDir("")).toBe("");
  });

  it("parentDir отдаёт родителя", () => {
    expect(parentDir("config/foo/bar")).toBe("config/foo");
    expect(parentDir("mods")).toBe("");
  });
});

describe("slugifyModId", () => {
  it("срезает версию и суффикс загрузчика", () => {
    expect(slugifyModId("mods/Sodium-fabric-0.5.3+mc1.20.jar")).toBe("sodium");
  });
});

describe("shortSha", () => {
  it("обрезает до 10 символов", () => {
    expect(shortSha("0123456789abcdef")).toBe("0123456789");
  });
});

describe("pluralRu", () => {
  it("выбирает форму по правилам русского склонения", () => {
    expect(pluralRu(1, "минуту", "минуты", "минут")).toBe("минуту");
    expect(pluralRu(2, "минуту", "минуты", "минут")).toBe("минуты");
    expect(pluralRu(5, "минуту", "минуты", "минут")).toBe("минут");
    expect(pluralRu(11, "минуту", "минуты", "минут")).toBe("минут");
    expect(pluralRu(12, "минуту", "минуты", "минут")).toBe("минут");
    expect(pluralRu(21, "минуту", "минуты", "минут")).toBe("минуту");
    expect(pluralRu(22, "минуту", "минуты", "минут")).toBe("минуты");
  });
});

describe("formatRelativeTime", () => {
  const now = Date.parse("2026-12-29T12:00:00Z");

  it("свежие отметки — «только что»", () => {
    expect(formatRelativeTime(new Date(now - 5_000).toISOString(), now)).toBe("только что");
    expect(formatRelativeTime(now + 60_000, now)).toBe("только что");
  });

  it("минуты, часы и дни", () => {
    expect(formatRelativeTime(new Date(now - 60_000).toISOString(), now)).toBe("1 минуту назад");
    expect(formatRelativeTime(new Date(now - 5 * 60_000).toISOString(), now)).toBe("5 минут назад");
    expect(formatRelativeTime(new Date(now - 2 * 3_600_000).toISOString(), now)).toBe("2 часа назад");
    expect(formatRelativeTime(new Date(now - 3 * 86_400_000).toISOString(), now)).toBe("3 дня назад");
  });

  it("месяцы и годы для давних дат", () => {
    expect(formatRelativeTime(new Date(now - 60 * 86_400_000).toISOString(), now)).toBe(
      "2 месяца назад",
    );
    expect(formatRelativeTime(new Date(now - 400 * 86_400_000).toISOString(), now)).toBe(
      "1 год назад",
    );
    expect(formatRelativeTime(new Date(now - 2 * 365 * 86_400_000).toISOString(), now)).toBe(
      "2 года назад",
    );
  });

  it("мусорная дата — прочерк", () => {
    expect(formatRelativeTime("не дата", now)).toBe("—");
    expect(formatRelativeTime(Number.NaN, now)).toBe("—");
  });
});