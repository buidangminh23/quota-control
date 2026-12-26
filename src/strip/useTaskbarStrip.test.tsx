import { act, cleanup, renderHook } from "@testing-library/react";
import { setBackend } from "@/lib/backend";
import { MockBackend } from "@/lib/mockBackend";
import { fixtureCatalog, fixtureEngineState } from "@/lib/fixtures";
import { reconcileLayout } from "@/model/layout";
import { useApp } from "@/state/store";
import { renderBarsGlyph, renderTextStrip } from "./render";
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

let space: { menuBar?: number; scale?: number; theme?: string } = {};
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

it("keeps the same frame across island animations and clears it only on explicit disable", async () => {
  space = { menuBar: 560 };
  const hook = renderHook(useTaskbarStrip);
  await act(async () => {});
  for (const menuBar of [485, 0, 481, 560]) {
    space = { menuBar };
    hook.rerender();
    await act(async () => {});
  }
  expect(frames).toHaveBeenCalledTimes(1);
  expect(frames).not.toHaveBeenCalledWith(null);
  await act(async () => {
    useApp.setState({ settings: { ...useApp.getState().settings, showTaskbarStrip: false } });
  });
  expect(frames).toHaveBeenCalledTimes(2);
  expect(frames).toHaveBeenLastCalledWith(null);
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

it("sends the complete menu bar layout even at zero width and replaces it for a normal taskbar", async () => {
  space = { menuBar: 0 };
  const menuRows = [[100, 200], [85, 170]];
  vi.mocked(renderTextStrip).mockResolvedValueOnce({ png: new Uint8Array([1]), width: 200, height: 84, menuRows });
  const hook = renderHook(useTaskbarStrip);
  await act(async () => {});
  expect(vi.mocked(renderTextStrip).mock.lastCall?.[5]).toBe(true);
  expect(frames).toHaveBeenCalledWith(expect.objectContaining({ menuRows, height: 84 }));
  space = {};
  hook.rerender();
  await act(async () => {});
  expect(vi.mocked(renderTextStrip).mock.lastCall?.[5]).toBe(false);
  expect(frames).toHaveBeenCalledTimes(2);
  expect(frames.mock.lastCall?.[0]).not.toHaveProperty("menuRows");
});

it("refreshes the menu bar image when the scale or theme changes", async () => {
  space = { menuBar: 560 };
  const hook = renderHook(useTaskbarStrip);
  await act(async () => {});
  space = { menuBar: 485, scale: 1.25 };
  hook.rerender();
  await act(async () => {});
  expect(vi.mocked(renderTextStrip).mock.lastCall?.[2]).toBe(1.25);
  space = { ...space, theme: "light" };
  hook.rerender();
  await act(async () => {});
  expect(vi.mocked(renderTextStrip).mock.lastCall?.[3]).toBe("#000000");
  expect(frames).toHaveBeenCalledTimes(3);
});
