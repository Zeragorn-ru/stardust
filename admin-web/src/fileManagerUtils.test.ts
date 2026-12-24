import { describe, expect, it } from "vitest";
import { validateMinecraftPath } from "./fileManagerUtils";

describe("validateMinecraftPath", () => {
  it("accepts a normal relative path", () => {
    expect(validateMinecraftPath("config/sub/options.txt")).toBeNull();
  });

  it("rejects traversal, absolute paths and backslashes", () => {
    expect(validateMinecraftPath("../secret")).not.toBeNull();
    expect(validateMinecraftPath("/etc/passwd")).not.toBeNull();
    expect(validateMinecraftPath("config\\options.txt")).not.toBeNull();
  });

  it("rejects empty paths", () => {
    expect(validateMinecraftPath("   ")).not.toBeNull();
  });
});
