import { describe, expect, it } from "vitest";
import { switchViewHref } from "./viewMode";

describe("Переключение версии админки", () => {
  it("сохраняет раздел и выбранную сборку", () => {
    expect(switchViewHref("mobile", "accounts")).toBe("/m/?view=mobile&tab=accounts");
    expect(switchViewHref("mobile", "builds", 42)).toBe("/m/?view=mobile&tab=builds&build=42");
    expect(switchViewHref("desktop", "builds", 42)).toBe("/builds/42?view=desktop");
  });

  it("сопоставляет мобильные вкладки с маршрутами ПК", () => {
    expect(switchViewHref("desktop", "logs")).toBe("/events?view=desktop");
    expect(switchViewHref("desktop", "overview")).toBe("/dashboard?view=desktop");
  });

  it("не путает редактор новости и создание сборки с деталями сборки", () => {
    expect(switchViewHref("mobile", "news", 7)).toBe("/m/?view=mobile&tab=news");
    expect(switchViewHref("mobile", "builds", NaN)).toBe("/m/?view=mobile&tab=builds");
  });
});
