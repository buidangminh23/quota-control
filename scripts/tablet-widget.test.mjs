import { describe, expect, it } from "vitest";
import { announcement, project } from "../android-widget/snapshot.mjs";

const now = new Date("2026-05-01T12:00:00Z");
const scheduled = {
  id: "example", status: "scheduled", reset_type: "regular", source: { type: "x_post" },
  announced_at: now.toISOString(), scheduled_for: "2026-05-01T13:00:00Z"
};
const feed = changes => JSON.stringify({ data: { scheduled_reset: { ...scheduled, ...changes } } });

describe("Tablet quota snapshot", () => {
  it("counts down to a scheduled reset, then waits for confirmation and expires", () => {
    const event = announcement(feed({}), now);
    expect(event.at - now.getTime()).toBe(3600000);
    expect(event.estimated).toBe(false);
    expect(announcement(feed({}), new Date(event.at))).toEqual(event);
    expect(announcement(feed({}), new Date(event.hideAt))).toBeUndefined();
  });

  it("distinguishes approximate, relative and unknown times", () => {
    const posted = text => announcement(feed({ text, scheduled_for: null }), now);
    expect(posted("Tomorrow").estimated).toBe(true);
    expect(posted("In 2 hours").at).toBe(now.getTime() + 7200000);
    expect(posted("Coming soon").at).toBe(0);
  });

  it("excludes forecasts, withdrawn announcements and invalid data", () => {
    const watch = { level: "strong", observed_at: now.toISOString(), expires_at: scheduled.scheduled_for, source: scheduled.source };
    expect(announcement(JSON.stringify({ data: { active_watch: watch } }), now)).toBeUndefined();
    expect(announcement(feed({ status: "cancelled" }), now)).toBeUndefined();
    expect(announcement("invalid", now)).toBeUndefined();
  });

  it("filters by exact alias and enabled provider, strips emails, preserves zeros and omits absent metrics", () => {
    const registry = { accounts: {
      a: { provider: "claude", label: "sample@example.org" },
      b: { provider: "codex", label: "sample2@example.org" },
      c: { provider: "claude", label: "sample@old.example" }
    } };
    const reading = { providerID: "a", refreshedAt: now.toISOString(), lines: [
      { type: "progress", label: "Weekly", used: 100, limit: 100 },
      { type: "progress", label: "Fable", used: 1, limit: 4 }
    ] };
    const cache = { snapshots: { a: reading, b: { ...reading, providerID: "b" }, c: { ...reading, providerID: "c" } } };
    const result = project({ enabledProviders: ["a", "b"] }, registry, cache, ["sample"], null, null, now);
    expect(result.accounts).toHaveLength(1);
    expect(result.accounts[0].limits.map(l => l.left)).toEqual([0, 75]);
    expect(JSON.stringify(result)).not.toContain("@");
    expect(() => project({ enabledProviders: ["a", "c"] }, registry, cache, ["sample"], null, null, now)).toThrow("Ambiguous");
  });
});
