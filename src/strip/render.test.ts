import { STRIP_METRICS, renderTextStrip, stripMarkColor } from "./render";

describe("menu bar strip frames", () => {
  const group = (prefix: string) => ({
    brand: "test-brand", providerId: "test", displayName: "Test",
    metrics: ["week", "5h"].map((period) => ({
      period: prefix + period, value: "50%", id: period, label: period, fraction: 0.5, bounded: true,
    })),
  });
  const content = { groups: [group(""), group("Gemini ")], bars: [] };
  const drawImage = vi.fn();
  const encode = vi.fn((done: BlobCallback) => done({ arrayBuffer: async () => new ArrayBuffer(1) } as Blob));

  beforeEach(() => {
    drawImage.mockClear();
    encode.mockClear();
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
      measureText: (text: string) => ({ width: text.length * 5, alphabeticBaseline: 0 }),
      drawImage, beginPath: vi.fn(), arc: vi.fn(), fill: vi.fn(), fillText: vi.fn(),
    } as unknown as CanvasRenderingContext2D);
    vi.spyOn(HTMLCanvasElement.prototype, "toBlob").mockImplementation(encode);
  });
  afterEach(() => { vi.restoreAllMocks(); });

  it("encodes one PNG with every complete prefix at each spacing, then shortened names", async () => {
    const frame = await renderTextStrip(content, 30, 1, "#ffffff", "taskbar", true);
    expect(frame).toMatchObject({
      width: 183, height: 120,
      menuRows: [[73, 183], [70, 176], [65, 166], [65, 131]],
    });
    expect(drawImage.mock.calls.map(([, x, y]) => [x, y])).toEqual([[0, 0], [0, 30], [0, 60], [0, 90]]);
    expect(encode).toHaveBeenCalledTimes(1);
  });

  it("preserves the ordinary taskbar frame without extra rows", async () => {
    const frame = await renderTextStrip(content, 30, 1, "#ffffff", "taskbar");
    expect(frame).toMatchObject({ width: 183, height: 30 });
    expect(frame).not.toHaveProperty("menuRows");
    expect(encode).toHaveBeenCalledTimes(1);
  });

  it("bounds wide and high DPI frames without splitting the last account", async () => {
    const tall = await renderTextStrip(content, 150, 1, "#000000", "taskbar", true);
    expect(tall?.menuRows).toEqual([[73, 183], [65, 166], [65, 131]]);
    const frame = await renderTextStrip({ groups: Array(100).fill(group("")), bars: [] }, 150, 1.25, "#000000", "taskbar", true);
    expect(frame?.height).toBe(450);
    expect(frame?.width).toBeLessThanOrEqual(4096);
    expect(frame?.menuRows).toHaveLength(3);
    for (const widths of frame!.menuRows!) {
      expect(widths.length).toBeGreaterThan(1);
      expect(widths.length).toBeLessThan(100);
      expect(widths.every((value, index) => Number.isInteger(value) && value > (widths[index - 1] ?? 0) && value <= frame!.width)).toBe(true);
    }
  });
});

describe("strip mark colors", () => {
  it("tints each mark in its brand color for the taskbar's theme", () => {
    expect(stripMarkColor("claude", "#ffffff", "taskbar")).toBe("#DE7356");
    expect(stripMarkColor("codex", "#000000", "taskbar")).toBe("#10A37F");
    expect(stripMarkColor("cursor", "#ffffff", "taskbar")).toBe("#F5F5F7");
    expect(stripMarkColor("cursor", "#000000", "taskbar")).toBe("#13120A");
  });

  it("tints the marks on the Linux panel like the Windows taskbar", () => {
    expect(stripMarkColor("claude", "#ffffff", "panel")).toBe("#DE7356");
    expect(stripMarkColor("codex", "#ffffff", "panel")).toBe(stripMarkColor("codex", "#ffffff", "taskbar"));
  });

  it("keeps an unknown brand in the text color", () => {
    expect(stripMarkColor("no-such-brand", "#ffffff", "taskbar")).toBe("#ffffff");
  });

  it("gives the three systems the same mark colors", () => {
    for (const color of ["#000000", "#ffffff"] as const) {
      for (const brand of ["claude", "codex", "cursor"]) {
        const windows = stripMarkColor(brand, color, "taskbar");
        expect(stripMarkColor(brand, color, "menuBar")).toBe(windows);
        expect(stripMarkColor(brand, color, "panel")).toBe(windows);
      }
    }
  });
});

describe("strip parity across systems", () => {
  it("names the windows (5h, week) on every system's bar", () => {
    for (const metrics of Object.values(STRIP_METRICS)) expect(metrics.labelSize).not.toBeNull();
  });
});

describe("strip sizes per system", () => {
  it("keeps the Windows taskbar and Linux panel styles as they were (Rules.md §0.56)", () => {
    expect(STRIP_METRICS.taskbar).toEqual({
      font: '"Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif',
      singleSize: 14,
      stackedSize: 12,
      stackedLineHeight: 14,
      markSide: 18,
      markGap: 5,
      groupGap: 14,
      sidePadding: 6,
      labelSize: 10,
      labelGap: 3,
    });
    expect(STRIP_METRICS.panel).toEqual({
      font: 'Ubuntu, Cantarell, "Noto Sans", system-ui, sans-serif',
      singleSize: 12,
      stackedSize: 11,
      stackedLineHeight: 12,
      markSide: 18,
      markGap: 4,
      groupGap: 10,
      sidePadding: 1,
      labelSize: 9,
      labelGap: 2,
    });
  });

  it("places the macOS menu bar readings on measured baselines with a stable value column", () => {
    expect(STRIP_METRICS.menuBar.baselines?.minValue).toBe("00%");
    expect(STRIP_METRICS.menuBar.markSide).toBe(16);
    expect(STRIP_METRICS.taskbar.baselines).toBeUndefined();
    expect(STRIP_METRICS.panel.baselines).toBeUndefined();
  });
});
