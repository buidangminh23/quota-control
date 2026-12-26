import { act, cleanup, renderHook } from "@testing-library/react";
import { setBackend } from "@/lib/backend";
import { MockBackend } from "@/lib/mockBackend";
import { fixtureCatalog, fixtureEngineState } from "@/lib/fixtures";
import { reconcileLayout } from "@/model/layout";
import { useApp } from "@/state/store";
import { renderBarsGlyph, renderTextStrip } from "./render";
import { STRIP_FITS } from "./layout";
import { useTaskbarStrip } from "./useTaskbarStrip";

vi.mock("./render", () => ({
  MENU_BAR_GLYPH_SIDE: 18,
  GLYPH_SIDE: 16,
  renderBarsGlyph: vi.fn(async () => new Uint8Array([1])),
  renderTextStrip: vi.fn(async () => ({ png: new Uint8Array([1]), width: 100, height: 42 })),
  stripText: () => "Claude 50%",
}));

vi.mock("./support", () => ({
  watchTaskbarInfo: () => () => {},
  useTaskbarInfo: () => ({ supported: true, height: 42, scale: 1, theme: "dark", edge: "bottom", ...space }),
  pushStripFrame: (frame: unknown) => frames(frame),
}));

let space: { menuBar?: number } = {};
const frames = vi.fn<(frame: unknown) => Promise<void>>();
const fresh = useApp.getState();

beforeEach(() => {
  vi.useFakeTimers();
  space = {};
  frames.mockReset().mockResolvedValue(undefined);
  vi.spyOn(console, "error").mockImplementation(() => {});
  setBackend(new MockBackend());
  const catalog = fixtureCatalog();
  useApp.setState({
    ...fresh,
    ready: true,
    catalog,
    engine: fixtureEngineState(),
    layout: reconcileLayout(null, catalog),
    settings: { ...fresh.settings, showTaskbarStrip: true, iconStyle: "text" },
  }, true);
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  useApp.setState(fresh, true);
});

it("retries a failed frame with unchanged readings and stops after recovery", async () => {
  frames.mockRejectedValueOnce(new Error("tray unavailable"));
  renderHook(useTaskbarStrip);
  await act(async () => {});
  expect(frames).toHaveBeenCalledTimes(1);
  expect(frames.mock.calls[0]?.[0]).toEqual(expect.objectContaining({ width: 100 }));
  await act(async () => { await vi.advanceTimersByTimeAsync(5_000); });
  expect(frames).toHaveBeenCalledTimes(2);
  await act(async () => { await vi.advanceTimersByTimeAsync(20_000); });
  expect(frames).toHaveBeenCalledTimes(2);
});

it("keeps retrying repeated native failures without requiring a quota change", async () => {
  frames.mockRejectedValueOnce(new Error("offline")).mockRejectedValueOnce(new Error("offline"));
  renderHook(useTaskbarStrip);
  await act(async () => {});
  await act(async () => { await vi.advanceTimersByTimeAsync(5_000); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5_000); });
  expect(frames).toHaveBeenCalledTimes(3);
});

it("cancels recovery when the hook unmounts", async () => {
  frames.mockRejectedValueOnce(new Error("offline"));
  const hook = renderHook(useTaskbarStrip);
  await act(async () => {});
  hook.unmount();
  await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
  expect(frames).toHaveBeenCalledTimes(1);
});

it("rerenders a bars glyph after a display scale change with identical readings", async () => {
  vi.stubGlobal("devicePixelRatio", 2);
  useApp.setState({ settings: { ...useApp.getState().settings, iconStyle: "bars" } });
  renderHook(useTaskbarStrip);
  await act(async () => {});
  expect(vi.mocked(renderBarsGlyph).mock.lastCall?.[1]).toBe(2);
  vi.stubGlobal("devicePixelRatio", 3);
  await act(async () => { window.dispatchEvent(new Event("resize")); });
  expect(vi.mocked(renderBarsGlyph).mock.lastCall?.[1]).toBe(3);
});

/** Renders with 100 px per account at full spacing and returns the accounts and fit of the pushed frame. */
async function fitInto(menuBar: number) {
  space = { menuBar };
  vi.mocked(renderTextStrip).mockImplementation(async (content, _height, _scale, _color, _style, fit) => ({
    png: new Uint8Array([1]), width: content.groups.length * (60 + 40 * (fit?.spacing ?? 1) - (fit?.shortNames ? 10 : 0)), height: 30,
  }));
  renderHook(useTaskbarStrip);
  await act(async () => {});
  const calls = vi.mocked(renderTextStrip).mock.calls;
  const last = calls[calls.length - 1]!;
  return { all: calls[0]![0].groups.length, shown: last[0].groups.length, fit: last[5] };
}

it("tightens the strip before leaving an account off it", async () => {
  vi.mocked(renderTextStrip).mockClear();
  const wide = await fitInto(100_000);
  expect(wide.all).toBeGreaterThan(1);
  expect(wide.fit).toEqual(STRIP_FITS[0]);
  cleanup();
  vi.mocked(renderTextStrip).mockClear();
  const short = await fitInto(wide.all * 100 - 1);
  expect(short).toEqual({ all: wide.all, shown: wide.all, fit: STRIP_FITS[1] });
});

it("leaves the last account off only when the tightest strip does not fit", async () => {
  vi.mocked(renderTextStrip).mockClear();
  const probe = await fitInto(100_000);
  cleanup();
  vi.mocked(renderTextStrip).mockClear();
  const short = await fitInto(probe.all * 70 - 1);
  expect(short.shown).toBe(probe.all - 1);
});
