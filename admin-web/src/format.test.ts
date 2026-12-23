import { describe, expect, it } from "vitest";
import {
  baseName,
  formatPlaytime,
  formatSize,
  normalizeDir,
  parentDir,
  parseDate,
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