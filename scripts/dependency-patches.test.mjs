import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const repoFile = (file) => join(root, file);
const read = (file) => readFileSync(repoFile(file), "utf8").replace(/\r\n/g, "\n");

function lockedPackages() {
  const [packages] = read("Cargo.lock").split("\n[[patch.unused]]");
  return packages
    .split("\n[[package]]\n")
    .slice(1)
    .map((block) => ({
      name: block.match(/^name = "(.+)"$/m)?.[1],
      version: block.match(/^version = "(.+)"$/m)?.[1],
      source: block.match(/^source = "(.+)"$/m)?.[1],
    }));
}

function atLeast(version, minimum) {
  const [have, want] = [version, minimum].map((text) => text.split(/[.+-]/).slice(0, 3).map(Number));
  const index = have.findIndex((part, position) => part !== want[position]);
  return index === -1 || have[index] > want[index];
}

describe("glib (GHSA-wrw7-89jp-8q8g)", () => {
  const glib = lockedPackages().filter((pkg) => pkg.name === "glib");

  it("never builds a crates.io glib that still has the unsound VariantStrIter", () => {
    const unsound = glib.filter((pkg) => pkg.source?.startsWith("registry+") && !atLeast(pkg.version, "0.20.0"));
    expect(unsound, "keep [patch.crates-io] glib pointing at third_party/glib while anything needs glib 0.18").toEqual([]);
  });

  it("builds the vendored glib only with the upstream fix and only while something needs it", () => {
    const vendored = glib.filter((pkg) => pkg.source === undefined);
    if (vendored.length === 0) {
      expect(existsSync(repoFile("third_party/glib")), "nothing needs glib 0.18 any more: delete third_party/glib and the [patch.crates-io] entry").toBe(false);
      return;
    }
    const source = read("third_party/glib/src/variant_iter.rs");
    const start = source.indexOf("fn impl_get");
    const body = source.slice(start, source.indexOf("CStr::from_ptr", start));
    expect(start).toBeGreaterThan(-1);
    expect(body).toContain("let mut p: *mut libc::c_char");
    expect(body).toContain("&mut p,");
    expect(body).not.toContain("&p,");
  });
});

describe("tao (closed macOS windows)", () => {
  const tao = lockedPackages().filter((pkg) => pkg.name === "tao");

  it("never builds a crates.io tao that keeps every closed macOS window", () => {
    const leaking = tao.filter((pkg) => pkg.source?.startsWith("registry+") && !atLeast(pkg.version, "0.37.0"));
    expect(leaking, "keep [patch.crates-io] tao pointing at third_party/tao while Tauri needs an older tao").toEqual([]);
  });

  it("builds the vendored tao only with the fix and only while something needs it", () => {
    const vendored = tao.filter((pkg) => pkg.source === undefined);
    if (vendored.length === 0) {
      expect(existsSync(repoFile("third_party/tao")), "nothing needs this tao any more: delete third_party/tao and the [patch.crates-io] entry").toBe(false);
      return;
    }
    const source = read("third_party/tao/src/platform_impl/macos/window.rs");
    expect(source).toContain("Retained::from_raw(ns_window_ptr)");
    expect(source).not.toContain("Retained::retain(ns_window_ptr)");
  });
});

describe("webview2-com (endless wait on the UI thread)", () => {
  it("builds only the vendored copy, which limits the wait", () => {
    const locked = lockedPackages().filter((pkg) => pkg.name === "webview2-com");
    expect(locked.map((pkg) => pkg.source), "keep [patch.crates-io] webview2-com pointing at third_party/webview2-com").toEqual([undefined]);
    const source = read("third_party/webview2-com/src/lib.rs");
    expect(source).toContain("wait_with_pump_for(rx, pump_timeout())");
    expect(source).not.toContain("GetMessageA");
  });
});
