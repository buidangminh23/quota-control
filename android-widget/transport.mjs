import { isIPv4 } from "node:net";

function devices(adb) {
  const rows = adb("devices").split(/\r?\n/).map(row => row.trim().split(/\s+/));
  return new Map(rows.filter(([, state]) => ["device", "offline", "unauthorized"].includes(state)));
}

function send(config, data, adb, endpoint) {
  const shell = (...args) => adb("-s", endpoint, "shell", ...args);
  if (shell("getprop", "ro.serialno") !== config.serial) return null;
  const body = Buffer.from(JSON.stringify(data)).toString("base64url");
  const result = shell("content", "call", "--user", "0", "--uri", "content://com.minhspark.quota.snapshot", "--method", "publish", "--arg", body);
  const accepted = Number(result.match(/\baccepted=(\d+)\b/)?.[1]);
  const widgets = Number(result.match(/\bwidgets=(\d+)\b/)?.[1]);
  return accepted === data.at && widgets > 0 ? { accepted, widgets } : null;
}

function remote(config, data, adb, whois, connected) {
  const { ip, nodeId } = config.tailscale;
  if (!isIPv4(ip) || !ip.startsWith("100.") || +ip.split(".")[1] < 64 || +ip.split(".")[1] > 127 || !nodeId) return null;
  const peer = whois(ip);
  if (peer?.StableID !== nodeId || peer.Online === false || !peer.Addresses?.includes(ip + "/32")) return null;
  const endpoint = ip + ":5555";
  const state = connected.get(endpoint);
  if (state === "unauthorized") return null;
  let opened = false;
  try {
    if (state !== "device") {
      const reply = adb("-s", endpoint, "connect", endpoint);
      opened = !state && reply === "connected to " + endpoint;
      if (devices(adb).get(endpoint) !== "device") return null;
    }
    return send(config, data, adb, endpoint);
  } finally {
    if (opened) {
      try { adb("-s", endpoint, "disconnect", endpoint); } catch {}
    }
  }
}

export function deliver(config, data, adb, whois, remoteOnly = false) {
  if (!config.serial || !Number.isSafeInteger(data.at) || data.at <= 0) throw Error("Invalid tablet configuration or snapshot");
  const connected = devices(adb);
  if (config.tailscale) {
    try {
      const result = remote(config, data, adb, whois, connected);
      if (result) return { route: "tailscale", ...result };
    } catch {}
  }
  if (!remoteOnly) {
    for (const [id, state] of connected) {
      if (state !== "device" || !(id === config.serial || id.startsWith("adb-" + config.serial + "-") || id === config.address)) continue;
      try {
        const result = send(config, data, adb, id);
        if (result) return { route: "local", ...result };
      } catch {}
    }
  }
  throw Error("No verified tablet widget acknowledged the snapshot");
}
