import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { AccountsSection, EventsSection, IntegrationsSection, PlatformSection, ServerSection } from "./sections";
import { OnlineChart } from "../ui/OnlineChart";
import type { DashboardData } from "./useDashboardData";

// Изолированные данные тестов: в production секции получают только ответ API.
function dataForTest(): DashboardData {
  const state = { data: null, error: null, loading: false, refreshing: false, reload() {} };
  return {
    telemetry: { ...state }, logs: { ...state }, accounts: { ...state },
    backup: { ...state }, settings: { ...state }, channels: { ...state },
    loading: false, refreshing: false, reloadAll() {},
  };
}

describe("общие секции дашборда", () => {
  it.each([false, true])("не скрывает статус бэкапа при сбое настроек, mobile=%s", (mobile) => {
    const data = dataForTest();
    data.settings.error = "Настройки недоступны";
    data.backup.data = { state: "error", error: "сбой архивации" };
    const html = renderToStaticMarkup(<IntegrationsSection data={data} mobile={mobile} />);
    expect(html).toContain("Бэкапы");
    expect(html).toContain("сбой архивации");
    expect(html).toContain("Настройки недоступны");
  });

  it("ссылки на все аккаунты явно сбрасывают сохранённые фильтры", () => {
    const html = renderToStaticMarkup(<AccountsSection data={dataForTest()} />);
    expect(html.match(/href="\/accounts\?sort=username&amp;dir=asc"/g)).toHaveLength(2);
    expect(html).not.toContain('href="/accounts"');
  });

  it("не объявляет отсутствие инцидентов в усечённом журнале", () => {
    const data = dataForTest();
    const now = Date.parse("2026-12-30T12:00:00Z");
    data.logs.data = {
      averageOnline: 0,
      logs: Array.from({ length: 500 }, (_, id) => ({
        id, recordedAt: new Date(now - 60_000).toISOString(), eventType: "join", summary: "вход",
      })),
    };
    const html = renderToStaticMarkup(<EventsSection data={data} now={now} />);
    expect(html).toContain("0+");
    expect(html).toContain("более старые записи не загружены");
    expect(html).not.toContain("За последние 30 дней инцидентов не было");
  });

  it("инцидент открывается отдельной кнопкой, а не ссылкой на фильтр журнала", () => {
    const data = dataForTest();
    data.logs.data = { averageOnline: 0, logs: [{
      id: 123, recordedAt: "2026-12-20T12:00:00Z", eventType: "server_crash", summary: "старый краш",
    }] };
    const html = renderToStaticMarkup(<EventsSection data={data} />);
    expect(html).toContain('<button type="button" class="dash-incident');
    expect(html).toContain("старый краш");
  });

  it("сдвигает окно графика по переданному времени без новых замеров", () => {
    const now = Date.parse("2026-12-30T12:00:00Z");
    const samples = [{ recordedAt: new Date(now).toISOString(), onlineCount: 1, players: [], tps: 20, mspt: 10 }];
    expect(renderToStaticMarkup(<OnlineChart samples={samples} hours={3} now={now} />)).toContain("kit-chart-plot");
    expect(renderToStaticMarkup(<OnlineChart samples={samples} hours={3} now={now + 4 * 3_600_000} />)).toContain("Нет замеров за этот период.");
  });
  it("показывает только beta и stable и не возвращает сводку платформы", () => {
    const data = dataForTest();
    data.channels.data = [];
    const html = renderToStaticMarkup(<PlatformSection data={data} />);
    expect(html).toContain("Канал beta");
    expect(html).toContain("Канал stable");
    expect(html).toContain("не настроен");
    expect(html).not.toContain("Активная сборка");
    expect(html).not.toContain("Последний релиз");
    expect(html).not.toContain("Сезон");
    expect(html).toContain('href="/releases"');
  });

  it.each([false, true])("без телеметрии не подставляет цифры, mobile=%s", (mobile) => {
    const html = renderToStaticMarkup(<ServerSection data={dataForTest()} mobile={mobile} />);
    expect(html).toContain("Нет данных об игроках");
    expect(html).toContain("Замеров пока не было");
    expect(html.match(/>сейчас</g)).toHaveLength(2);
    expect(html.match(/>5 мин</g)).toHaveLength(2);
    expect(html.match(/>10 мин</g)).toHaveLength(2);
    expect(html).not.toContain("Демо");
    expect(html).toContain("Нет замеров за этот период.");
  });
});
