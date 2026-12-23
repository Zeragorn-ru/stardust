import { describe, expect, it } from "vitest";
import { eventTypeMeta } from "./eventTypes";

describe("eventTypeMeta", () => {
  it("знает типы событий и отдаёт метку с состоянием", () => {
    expect(eventTypeMeta("join")).toEqual({ label: "Вход", state: "ok" });
    expect(eventTypeMeta("quit")).toEqual({ label: "Выход", state: "muted" });
    expect(eventTypeMeta("client_crash")).toEqual({ label: "Крах клиента", state: "bad" });
    expect(eventTypeMeta("server_crash")).toEqual({ label: "Крах сервера", state: "bad" });
    expect(eventTypeMeta("external_mods")).toEqual({ label: "Чужие моды", state: "warn" });
  });

  it("неизвестный тип показывается как есть", () => {
    expect(eventTypeMeta("mystery_event")).toEqual({ label: "mystery_event", state: "muted" });
  });
});