import { describe, expect, it } from "vitest";
import {
  ACCOUNTS_PAGE_SIZE,
  DEFAULT_ACCOUNT_FILTERS,
  accountFiltersKey,
  applyAccountFiltersToSearch,
  defaultSortDirection,
  initialAccountFilters,
  parseAccountFiltersFromParams,
  parseStoredAccountFilters,
  serializeAccountFilters,
  type AccountFilters,
} from "./accountFilters";

describe("parseAccountFiltersFromParams", () => {
  it("возвращает null, если параметров экрана нет", () => {
    expect(parseAccountFiltersFromParams(new URLSearchParams("tab=accounts&build=1"))).toBeNull();
    expect(parseAccountFiltersFromParams(new URLSearchParams(""))).toBeNull();
  });

  it("разбирает все параметры", () => {
    const filters = parseAccountFiltersFromParams(
      new URLSearchParams(
        "q=Steve&role=admin&status=banned&telegram=linked&activity=never&sort=playtime&dir=asc&page=3",
      ),
    );
    expect(filters).toEqual({
      query: "Steve",
      roleFilter: "admin",
      statusFilter: "banned",
      telegramFilter: "linked",
      activityFilter: "never",
      sortBy: "playtime",
      sortDir: "asc",
      page: 3,
    });
  });

  it("невалидные значения сбрасывает к дефолтам", () => {
    const filters = parseAccountFiltersFromParams(
      new URLSearchParams("q=%20%20&role=root&status=dead&telegram=x&activity=y&sort=bad&dir=up&page=-2"),
    );
    expect(filters).toEqual(DEFAULT_ACCOUNT_FILTERS);
  });

  it("направление по умолчанию зависит от сортировки", () => {
    const filters = parseAccountFiltersFromParams(new URLSearchParams("sort=lastJoined"));
    expect(filters?.sortDir).toBe("desc");
    expect(parseAccountFiltersFromParams(new URLSearchParams("sort=username"))?.sortDir).toBe("asc");
  });

  it("страница принимает только положительное целое", () => {
    expect(parseAccountFiltersFromParams(new URLSearchParams("page=0"))?.page).toBe(1);
    expect(parseAccountFiltersFromParams(new URLSearchParams("page=1.5"))?.page).toBe(1);
    expect(parseAccountFiltersFromParams(new URLSearchParams("page=abc"))?.page).toBe(1);
    expect(
      parseAccountFiltersFromParams(new URLSearchParams(`page=${"9".repeat(30)}`))?.page,
    ).toBe(1);
    expect(parseAccountFiltersFromParams(new URLSearchParams("page=2"))?.page).toBe(2);
  });
});

describe("serializeAccountFilters", () => {
  it("опускает дефолты — пустая строка для фильтров по умолчанию", () => {
    expect(serializeAccountFilters(DEFAULT_ACCOUNT_FILTERS).toString()).toBe("");
  });

  it("сохраняет только изменённые поля", () => {
    const filters: AccountFilters = {
      query: "  Alex  ",
      roleFilter: "user",
      statusFilter: "all",
      telegramFilter: "unlinked",
      activityFilter: "all",
      sortBy: "playtime",
      sortDir: "desc",
      page: 2,
    };
    expect(serializeAccountFilters(filters).toString()).toBe(
      "q=Alex&role=user&telegram=unlinked&sort=playtime&page=2",
    );
  });

  it("явное направление записывается, если отличается от дефолтного", () => {
    const filters: AccountFilters = {
      ...DEFAULT_ACCOUNT_FILTERS,
      sortBy: "username",
      sortDir: "desc",
    };
    // sortBy=username — значение по умолчанию и опускается; dir всё равно
    // должен пережить сериализацию, иначе направление потеряется.
    expect(serializeAccountFilters(filters).toString()).toBe("dir=desc");
    expect(parseAccountFiltersFromParams(serializeAccountFilters(filters))).toEqual(filters);
  });
});

describe("accountFiltersKey", () => {
  it("одинаков для эквивалентных фильтров и различает страницы", () => {
    const base: AccountFilters = { ...DEFAULT_ACCOUNT_FILTERS, query: "  Steve " };
    expect(accountFiltersKey(base)).toBe(accountFiltersKey({ ...base, query: "Steve" }));
    expect(accountFiltersKey(base)).not.toBe(
      accountFiltersKey({ ...base, page: 2 }),
    );
  });
});

describe("parseStoredAccountFilters", () => {
  it("возвращает пустой объект для пустой строки и мусора", () => {
    expect(parseStoredAccountFilters(null)).toEqual({});
    expect(parseStoredAccountFilters("не json")).toEqual({});
    expect(parseStoredAccountFilters("null")).toEqual({});
  });

  it("валидирует поля по отдельности", () => {
    const parsed = parseStoredAccountFilters(
      JSON.stringify({
        query: "Alex",
        roleFilter: "admin",
        statusFilter: "bad",
        telegramFilter: "linked",
        activityFilter: "never",
        sortBy: "lastJoined",
        sortDir: "asc",
        page: 9,
      }),
    );
    expect(parsed).toEqual({
      query: "Alex",
      roleFilter: "admin",
      statusFilter: undefined,
      telegramFilter: "linked",
      activityFilter: "never",
      sortBy: "lastJoined",
      sortDir: "asc",
    });
  });
});

describe("initialAccountFilters", () => {
  it("URL важнее localStorage", () => {
    const filters = initialAccountFilters("?role=admin&page=2", {
      roleFilter: "user",
      query: "Stored",
    });
    expect(filters.roleFilter).toBe("admin");
    expect(filters.query).toBe("");
    expect(filters.page).toBe(2);
  });

  it("без параметров URL берёт сохранённое, но не страницу", () => {
    const filters = initialAccountFilters("?tab=accounts", {
      query: " Steve ",
      roleFilter: "user",
      sortBy: "playtime",
    });
    expect(filters).toEqual({
      ...DEFAULT_ACCOUNT_FILTERS,
      query: "Steve",
      roleFilter: "user",
      sortBy: "playtime",
      sortDir: defaultSortDirection("playtime"),
      page: 1,
    });
  });

  it("без сохранённых настроек отдаёт дефолты", () => {
    expect(initialAccountFilters("?tab=accounts", {})).toEqual(DEFAULT_ACCOUNT_FILTERS);
  });
});

describe("applyAccountFiltersToSearch", () => {
  it("сохраняет чужие параметры и заменяет параметры экрана", () => {
    const filters: AccountFilters = {
      ...DEFAULT_ACCOUNT_FILTERS,
      roleFilter: "admin",
      sortBy: "lastJoined",
      sortDir: "asc",
      page: 2,
    };
    const result = new URLSearchParams(
      applyAccountFiltersToSearch("?tab=accounts&build=12&q=old&role=user&page=4", filters),
    );
    expect(result.get("tab")).toBe("accounts");
    expect(result.get("build")).toBe("12");
    expect(result.get("q")).toBeNull();
    expect(result.get("role")).toBe("admin");
    expect(result.get("sort")).toBe("lastJoined");
    expect(result.get("dir")).toBe("asc");
    expect(result.get("page")).toBe("2");
  });

  it("сброс к дефолтам убирает параметры экрана", () => {
    expect(applyAccountFiltersToSearch("?tab=accounts&role=admin&q=x&page=3", DEFAULT_ACCOUNT_FILTERS)).toBe(
      "tab=accounts",
    );
  });

  it("размер страницы — положительное число", () => {
    expect(ACCOUNTS_PAGE_SIZE).toBeGreaterThan(0);
  });
});
