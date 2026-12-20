import { describe, expect, it } from "vitest";
import { announcement, project } from "../android-widget/snapshot.mjs";
import { deliver } from "../android-widget/transport.mjs";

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

describe("Tablet delivery", () => {
  const config = { serial: "tablet", address: "local:5555", tailscale: { ip: "100.64.0.1", nodeId: "tablet-node" } };
  const endpoint = config.tailscale.ip + ":5555";
  const whois = () => ({ StableID: "tablet-node", Addresses: ["100.64.0.1/32"], Online: true });
  const data = { at: 12345, accounts: [] };

  function transport({ local = false, remote, serial = "tablet", ack = "accepted=12345, widgets=1", fail = false } = {}) {
    const calls = [];
    const adb = (...args) => {
      calls.push(args);
      if (args[0] === "devices") return [local && "local:5555\tdevice", remote && endpoint + "\t" + remote].filter(Boolean).join("\r\n");
      if (args[2] === "connect") {
        if (fail) throw Error("timeout");
        remote = "device";
        return "connected to " + args[1];
      }
      if (args[2] === "disconnect") remote = null;
      if (args[3] === "getprop") return args[1] === endpoint ? serial : config.serial;
      if (args[3] === "content") return ack;
      return "";
    };
    return { adb, calls, sent: () => calls.filter(args => args[3] === "content").map(args => args[1]) };
  }

  it("reconnects outside the LAN on every tick and closes only its own transport", () => {
    const t = transport();
    for (let i = 0; i < 2; i++) expect(deliver(config, data, t.adb, whois)).toEqual({ route: "tailscale", accepted: data.at, widgets: 1 });
    expect(t.sent()).toEqual([endpoint, endpoint]);
    expect(t.calls.filter(args => args[2] === "disconnect")).toHaveLength(2);
  });

  it("leaves existing Tailscale connections intact", () => {
    const t = transport({ remote: "device", local: true });
    expect(deliver(config, data, t.adb, whois).route).toBe("tailscale");
    expect(t.calls.some(args => args[2]?.includes("connect"))).toBe(false);
  });

  it("never publishes to a mismatched, unauthorized or reassigned tablet", () => {
    for (const opts of [{ serial: "other" }, { remote: "unauthorized" }]) {
      const t = transport(opts);
      expect(() => deliver(config, data, t.adb, whois)).toThrow();
      expect(t.sent()).toEqual([]);
    }
    const t = transport();
    expect(() => deliver(config, data, t.adb, () => ({ ...whois(), StableID: "changed" }))).toThrow();
    expect(t.calls).toEqual([["devices"]]);
  });

  it("falls back to a paired local device except in Tailscale-only mode", () => {
    const t = transport({ local: true, fail: true });
    expect(() => deliver(config, data, t.adb, whois, true)).toThrow();
    expect(deliver(config, data, t.adb, whois).route).toBe("local");
    expect(deliver({ ...config, tailscale: undefined }, data, t.adb, whois).route).toBe("local");
    expect(t.sent()).toEqual([config.address, config.address]);
  });

  it("rejects stale acknowledgements and unpinned widgets", () => {
    for (const ack of ["accepted=123456, widgets=1", "accepted=12345, widgets=0"]) {
      const t = transport({ ack });
      expect(() => deliver(config, data, t.adb, whois)).toThrow();
      expect(t.calls.at(-1)[2]).toBe("disconnect");
    }
  });
});
