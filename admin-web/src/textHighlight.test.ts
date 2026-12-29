import { describe, expect, it } from "vitest";
import { highlightParts, highlightUuidParts } from "./textHighlight";

describe("highlightParts", () => {
  it("подсвечивает совпадение без учёта регистра", () => {
    expect(highlightParts("SteveAlex", "ste")).toEqual([
      { text: "Ste", hit: true },
      { text: "veAlex", hit: false },
    ]);
    expect(highlightParts("Steve", "EVE")).toEqual([
      { text: "St", hit: false },
      { text: "eve", hit: true },
    ]);
  });

  it("находит несколько вхождений", () => {
    expect(highlightParts("ab-ab-ab", "ab")).toEqual([
      { text: "ab", hit: true },
      { text: "-", hit: false },
      { text: "ab", hit: true },
      { text: "-", hit: false },
      { text: "ab", hit: true },
    ]);
  });

  it("экранирует спецсимволы regex", () => {
    expect(highlightParts("a.b[c]", ".[(")).toEqual([{ text: "a.b[c]", hit: false }]);
    expect(highlightParts("a.b[c]", ".b[")).toEqual([
      { text: "a", hit: false },
      { text: ".b[", hit: true },
      { text: "c]", hit: false },
    ]);
  });

  it("пустой запрос и отсутствие совпадений возвращают исходный текст", () => {
    expect(highlightParts("Steve", "  ")).toEqual([{ text: "Steve", hit: false }]);
    expect(highlightParts("Steve", "xyz")).toEqual([{ text: "Steve", hit: false }]);
    expect(highlightParts("", "ste")).toEqual([{ text: "", hit: false }]);
  });
});

describe("highlightUuidParts", () => {
  const uuid = "aaaa1111-bbbb-cccc-dddd-eeee2222ffff";

  it("ищет по UUID без учёта регистра", () => {
    expect(highlightUuidParts(uuid, "BBBB")).toEqual([
      { text: "aaaa1111-", hit: false },
      { text: "bbbb", hit: true },
      { text: "-cccc-dddd-eeee2222ffff", hit: false },
    ]);
  });

  it("совпадение через дефис подсвечивает дефис внутри диапазона", () => {
    expect(highlightUuidParts(uuid, "BB-C")).toEqual([
      { text: "aaaa1111-bb", hit: false },
      { text: "bb-c", hit: true },
      { text: "ccc-dddd-eeee2222ffff", hit: false },
    ]);
  });

  it("несколько вхождений", () => {
    expect(highlightUuidParts("ab-ab", "ab")).toEqual([
      { text: "ab", hit: true },
      { text: "-", hit: false },
      { text: "ab", hit: true },
    ]);
  });

  it("пустой запрос, только дефисы и отсутствие совпадений — без подсветки", () => {
    expect(highlightUuidParts(uuid, "   ")).toEqual([{ text: uuid, hit: false }]);
    expect(highlightUuidParts(uuid, "---")).toEqual([{ text: uuid, hit: false }]);
    expect(highlightUuidParts(uuid, "zz")).toEqual([{ text: uuid, hit: false }]);
  });
});
