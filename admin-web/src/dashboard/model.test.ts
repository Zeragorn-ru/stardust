import { describe, expect, it } from "vitest";
import {
  describeBackup,
  freshnessMeta,
  integrationRows,
  msptTone,
  summarizeEvents,
  summarizeTelemetry,
  tpsTone,
} from "./model";
import type {
  BackupStatus,
  ServerLogSummary,
  ServerTelemetry,
  Settings,
} from "../types";

const NOW = Date.parse("2026-12-30T12:00:00Z");
const MINUTE = 60_000;
const HOUR = 3_600_000;

function iso(offsetMs: number): string {
  return new Date(NOW - offsetMs).toISOString();
}

function sample(offsetMs: number, onlineCount: number, tps: number, mspt: number, players: string[] = []) {
  return { recordedAt: iso(offsetMs), onlineCount, players, tps, mspt };
}

describe("summarizeTelemetry", () => {
  it("без данных возвращает пустую сводку с freshness=none", () => {
    const summary = summarizeTelemetry(null, NOW);
    expect(summary.latest).toBeNull();
    expect(summary.sampleCount).toBe(0);
    expect(summary.ageSecs).toBeNull();
    expect(summary.freshness).toBe("none");
    expect(summary.tps).toEqual({ now: null, avg5: null, avg10: null });
    expect(summary.peakOnline24h).toBeNull();
    expect(summary.playersSeen24h).toBeNull();
    expect(summary.playersOnline).toEqual([]);
  });

  it("определяет свежесть по возрасту последнего замера", () => {
    const live = summarizeTelemetry({ samples: [sample(10_000, 5, 20, 10)], events: [], averageOnline: 5 }, NOW);
    expect(live.freshness).toBe("live");
    expect(live.ageSecs).toBe(10);

    const stale = summarizeTelemetry({ samples: [sample(120_000, 5, 20, 10)], events: [], averageOnline: 5 }, NOW);
    expect(stale.freshness).toBe("stale");

    const offline = summarizeTelemetry({ samples: [sample(600_000, 5, 20, 10)], events: [], averageOnline: 5 }, NOW);
    expect(offline.freshness).toBe("offline");
  });

  it("берёт последний по времени замер, даже если массив не отсортирован", () => {
    const summary = summarizeTelemetry(
      {
        samples: [
          sample(30_000, 3, 18, 30),
          sample(5_000, 7, 20, 12, ["Alice", "Bob"]),
          sample(15_000, 5, 19, 20),
        ],
        events: [],
        averageOnline: 4.5,
      },
      NOW,
    );
    expect(summary.latest?.onlineCount).toBe(7);
    expect(summary.playersOnline).toEqual(["Alice", "Bob"]);
    expect(summary.tps.now).toBe(20);
    expect(summary.mspt.now).toBe(12);
  });

  it("считает средние TPS/MSPT за 5 и 10 минут от последнего замера", () => {
    const summary = summarizeTelemetry(
      {
        samples: [
          sample(15 * MINUTE, 1, 10, 50),
          sample(8 * MINUTE, 1, 16, 30),
          sample(4 * MINUTE, 1, 19, 20),
          sample(1 * MINUTE, 1, 20, 10),
        ],
        events: [],
        averageOnline: 1,
      },
      NOW,
    );
    // 5 минут: 19 и 20; 10 минут: 16, 19, 20 (замер 15-минутной давности не входит).
    expect(summary.tps.avg5).toBe(19.5);
    expect(summary.tps.avg10).toBeCloseTo(55 / 3);
    expect(summary.mspt.avg5).toBe(15);
    expect(summary.mspt.avg10).toBeCloseTo(20);
  });

  it("игнорирует некорректные значения и записи вне 24 часов для пика", () => {
    const summary = summarizeTelemetry(
      {
        samples: [
          { recordedAt: iso(30 * HOUR), onlineCount: 99, players: [], tps: 20, mspt: 10 },
          { recordedAt: iso(2 * HOUR), onlineCount: 4, players: [], tps: 20, mspt: 10 },
          { recordedAt: iso(1 * HOUR), onlineCount: -1, players: [], tps: Number.NaN, mspt: 10 },
          sample(10_000, 6, 20, 10),
        ],
        events: [],
        averageOnline: 3.2,
      },
      NOW,
    );
    expect(summary.peakOnline24h).toBe(6);
    expect(summary.tps.now).toBe(20);
    expect(summary.mspt.now).toBe(10);
  });

  it("считает уникальных игроков за 24 часа по событиям join", () => {
    const summary = summarizeTelemetry(
      {
        samples: [sample(5_000, 1, 20, 10)],
        events: [
          { recordedAt: iso(25 * HOUR), username: "Old", event: "join" },
          { recordedAt: iso(3 * HOUR), username: "Alice", event: "join" },
          { recordedAt: iso(2 * HOUR), username: "Alice", event: "join" },
          { recordedAt: iso(1 * HOUR), username: "Bob", event: "join" },
          { recordedAt: iso(30 * MINUTE), username: "Bob", event: "quit" },
        ],
        averageOnline: 1,
      },
      NOW,
    );
    expect(summary.playersSeen24h).toBe(2);
  });

  it("учитывает длинные сессии по quit и снимкам внутри суток", () => {
    const summary = summarizeTelemetry({
      samples: [sample(HOUR, 1, 20, 10, ["StillOnline"])],
      events: [
        { recordedAt: iso(25 * HOUR), username: "LeftToday", event: "join" },
        { recordedAt: iso(HOUR), username: "LeftToday", event: "quit" },
      ],
      averageOnline: 1,
    }, NOW);
    expect(summary.playersSeen24h).toBe(2);
  });

  it("берёт средний онлайн из ответа API", () => {
    const summary = summarizeTelemetry(
      { samples: [sample(5_000, 1, 20, 10)], events: [], averageOnline: 2.75 },
      NOW,
    );
    expect(summary.averageOnline24h).toBe(2.75);
  });
});

describe("summarizeEvents", () => {
  const logs: ServerLogSummary[] = [
    { id: 1, recordedAt: iso(30 * HOUR), eventType: "server_crash", summary: "старый краш" },
    { id: 2, recordedAt: iso(2 * HOUR), eventType: "server_crash", summary: "краш сервера" },
    { id: 3, recordedAt: iso(1 * HOUR), eventType: "client_crash", username: "Alice", summary: "краш клиента" },
    { id: 4, recordedAt: iso(30 * MINUTE), eventType: "external_mods", username: "Bob", summary: "чужой мод" },
    { id: 5, recordedAt: iso(20 * MINUTE), eventType: "join", username: "Bob", summary: "вход" },
  ];

  it("считает инциденты за 24 часа и отдаёт последние три", () => {
    const summary = summarizeEvents(null, logs, NOW);
    expect(summary.counts.server_crash).toBe(1);
    expect(summary.counts.client_crash).toBe(1);
    expect(summary.counts.external_mods).toBe(1);
    expect(summary.counts.join).toBeNull();
    expect(summary.counts.quit).toBeNull();
    expect(summary.incidentsTotal).toBe(4);
    expect(summary.incidents.map((entry) => entry.id)).toEqual([4, 3, 2]);
  });

  it("входы и выходы считает по телеметрии за 24 часа", () => {
    const telemetry: ServerTelemetry = {
      samples: [],
      events: [
        { recordedAt: iso(26 * HOUR), username: "Old", event: "join" },
        { recordedAt: iso(3 * HOUR), username: "Alice", event: "join" },
        { recordedAt: iso(2 * HOUR), username: "Alice", event: "quit" },
        { recordedAt: iso(1 * HOUR), username: "Bob", event: "join" },
      ],
      averageOnline: 0,
    };
    const summary = summarizeEvents(telemetry, logs, NOW);
    expect(summary.counts.join).toBe(2);
    expect(summary.counts.quit).toBe(1);
  });

  it("помечает усечённый журнал и неполные суточные счётчики", () => {
    const recent = Array.from({ length: 500 }, (_, id) => ({
      id, recordedAt: iso(MINUTE), eventType: "join", summary: "вход",
    }));
    const truncated = summarizeEvents(null, recent, NOW);
    expect(truncated.logsTruncated).toBe(true);
    expect(truncated.countsIncomplete).toBe(true);
    const coveredDay = summarizeEvents(null, [
      ...recent.slice(1), { ...recent[0], recordedAt: iso(25 * HOUR) },
    ], NOW);
    expect(coveredDay.logsTruncated).toBe(true);
    expect(coveredDay.countsIncomplete).toBe(false);
    expect(summarizeEvents(null, recent.slice(1), NOW).logsTruncated).toBe(false);
  });

  it("без журнала счётчики инцидентов и список пустые", () => {
    const summary = summarizeEvents(null, null, NOW);
    expect(summary.counts.server_crash).toBeNull();
    expect(summary.incidents).toEqual([]);
    expect(summary.incidentsTotal).toBe(0);
  });
});

describe("freshnessMeta", () => {
  it("даёт тон и подпись для каждого состояния", () => {
    expect(freshnessMeta("live", 5)).toEqual({ tone: "ok", label: "на связи" });
    expect(freshnessMeta("stale", 120)).toEqual({ tone: "warn", label: "данные устарели на 2 мин" });
    expect(freshnessMeta("offline", 600)).toEqual({ tone: "bad", label: "нет данных 10 мин" });
    expect(freshnessMeta("none", null)).toEqual({ tone: "neutral", label: "нет данных" });
  });
});

describe("msptTone / tpsTone", () => {
  it("классифицирует MSPT по порогам", () => {
    expect(msptTone(null)).toBe("neutral");
    expect(msptTone(40)).toBe("ok");
    expect(msptTone(45)).toBe("warn");
    expect(msptTone(50)).toBe("warn");
    expect(msptTone(51)).toBe("bad");
  });

  it("классифицирует TPS по порогам", () => {
    expect(tpsTone(null)).toBe("neutral");
    expect(tpsTone(19)).toBe("ok");
    expect(tpsTone(15)).toBe("warn");
    expect(tpsTone(14.9)).toBe("bad");
  });
});

describe("describeBackup", () => {
  it("распознаёт успешный зашифрованный бэкап", () => {
    const status: BackupStatus = {
      state: "success",
      lastFinishedAt: iso(2 * HOUR),
      lastSizeBytes: 1024 * 1024,
      encrypted: true,
    };
    const display = describeBackup(status);
    expect(display.tone).toBe("ok");
    expect(display.label).toBe("успешно");
    expect(display.value).toContain("1.0 MB");
    expect(display.value).toContain("зашифрован");
  });

  it("распознаёт ошибку и берёт текст ошибки", () => {
    const display = describeBackup({ state: "error", error: "S3 недоступен" });
    expect(display.tone).toBe("bad");
    expect(display.label).toBe("ошибка");
    expect(display.detail).toBe("S3 недоступен");
  });

  it("понимает идущую архивацию и отключённые бэкапы", () => {
    const running = describeBackup({ state: "running", lastStartedAt: iso(5 * MINUTE) });
    expect(running.tone).toBe("warn");
    expect(running.label).toBe("идёт архивация");
    expect(running.detail).toContain("начат");

    const disabled = describeBackup({ state: "disabled" });
    expect(disabled.tone).toBe("neutral");
    expect(disabled.label).toBe("отключены");
  });

  it("не скрывает ошибку автоматического бэкапа в disabled", () => {
    expect(describeBackup({ state: "disabled", error: "S3 недоступен" })).toMatchObject({
      tone: "bad", label: "ошибка автоматического бэкапа", detail: "S3 недоступен",
    });
  });

  it("фоллбэчится на старые поля и пустой статус", () => {
    const legacy = describeBackup({ status: "success", finishedAt: iso(HOUR), lastRunAt: iso(HOUR) });
    expect(legacy.tone).toBe("ok");
    const idle = describeBackup({ state: "idle" });
    expect(idle.label).toBe("ещё не запускались");
    const empty = describeBackup(null);
    expect(empty.tone).toBe("neutral");
  });
});

describe("integrationRows", () => {
  const settings: Settings = {
    telegramTokenSet: true,
    telegramBotUsername: "stardust_bot",
    sftpHost: "sftp.example.com",
    sftpPasswordSet: true,
    serverTelemetryTokenSet: true,
    backupAccessKeySet: false,
    backupSecretKeySet: false,
    backupPasswordSet: false,
    achievementCoinReward: 0,
    crashAiEnabled: true,
    crashAiModel: "gpt-4o-mini",
    crashAiApiKeySet: true,
    githubTokenSet: true,
  };

  it("собирает строки всех интеграций в стабильном порядке", () => {
    const rows = integrationRows(settings, { state: "success", lastFinishedAt: iso(HOUR), encrypted: true });
    expect(rows.map((row) => row.key)).toEqual([
      "backup",
      "telegram",
      "sftp",
      "telemetry",
      "crash_ai",
      "github",
    ]);
    expect(rows.find((row) => row.key === "telegram")?.value).toBe("@stardust_bot");
    expect(rows.find((row) => row.key === "sftp")?.tone).toBe("ok");
    expect(rows.find((row) => row.key === "crash_ai")?.tone).toBe("ok");
    expect(rows.find((row) => row.key === "github")?.tone).toBe("ok");
  });

  it("сохраняет строку бэкапа без настроек", () => {
    expect(integrationRows(null, { state: "error", error: "сбой архивации" }).map((row) => row.key)).toEqual(["backup"]);
  });

  it("помечает ошибку статуса бэкапа и ненастроенные интеграции", () => {
    const rows = integrationRows(
      { ...settings, telegramTokenSet: false, sftpHost: undefined, githubTokenSet: false },
      null,
      "нет ответа",
    );
    expect(rows[0]).toMatchObject({ key: "backup", tone: "bad", value: "статус недоступен" });
    expect(rows.find((row) => row.key === "telegram")).toMatchObject({ tone: "warn", value: "не настроен" });
    expect(rows.find((row) => row.key === "sftp")).toMatchObject({ tone: "warn", value: "не настроен" });
    expect(rows.find((row) => row.key === "github")).toMatchObject({ tone: "warn", value: "не задан" });
  });
});
