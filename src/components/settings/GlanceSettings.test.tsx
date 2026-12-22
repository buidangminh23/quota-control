import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { messagesFor } from "@/i18n";
import { setBackend } from "@/lib/backend";
import { MockBackend } from "@/lib/mockBackend";
import type { Platform } from "@/lib/types";
import { setProviderOpen } from "@/model/layout";
import { updateLayout, updateSettings, useApp } from "@/state/store";
import { App } from "../../App";
import { closeDialog } from "../ui/dialog";
import { closeMenu } from "../ui/menu";

vi.mock("@/strip/useTaskbarStrip", () => ({ useTaskbarStrip: () => {} }));

const CODEX_OFF = "Chưa có số liệu: bật tab Reset hoặc thông báo khi Codex reset.";
const CLAUDE_OFF = "Chưa có số liệu: bật tab Reset hoặc thông báo khi Claude reset.";
const RESETS_SCOPE =
  "Áp dụng cho các widget về reset đang để Như trong Quota Control. Muốn một widget hiện riêng Codex, Claude hoặc Cả hai thì bấm chuột phải vào widget đó rồi chọn sửa widget.";
const RESETS_SCOPE_EN =
  "Applies to the reset widgets left on As in Quota Control. To have one widget show Codex, Claude or Both on its own, right-click it and choose to edit the widget.";
const CLAUDE_WINGS = [
  "Reset Claude · Hạn dùng lượt để dành",
  "Reset Claude · Khả năng 24 giờ tới",
  "Reset Claude · Khả năng 3 ngày tới",
  "Reset Claude · Khả năng 7 ngày tới",
  "Reset Claude · Thời gian chưa reset",
];
const FOLLOWING_WINGS = [
  "Như tab Reset · Reset free sắp tới hoặc hạn dùng lượt để dành",
  "Như tab Reset · Khả năng 24 giờ tới",
  "Như tab Reset · Khả năng 3 ngày tới",
  "Như tab Reset · Khả năng 7 ngày tới",
  "Như tab Reset · Thời gian chưa reset",
];

async function openSettings(platform: Platform = "macos") {
  const api = new MockBackend();
  setBackend(api);
  render(<App />);
  await screen.findByText("Claude · Công ty");
  act(() => useApp.setState({ screen: "settings", info: { name: "Quota Control", version: "0.3.16", platform } }));
  await screen.findByRole("heading", { name: "Cài đặt" });
  return api;
}

/** A Settings card by its title. */
function section(title: string): HTMLElement {
  const element = screen.getByRole("heading", { name: title }).closest("section");
  if (!element) throw new Error(`No section titled ${title}`);
  return element;
}

afterEach(async () => {
  closeMenu();
  closeDialog();
  cleanup();
  await act(() => new Promise((resolve) => setTimeout(resolve, 5)));
  act(() => useApp.setState({ screen: "dashboard", previousScreen: "dashboard", customizeProviderId: null, notice: null }));
});

describe("the limits the island and the widgets list", () => {
  const FOLLOW_CARDS =
    "Đang theo tab Hạn mức: tài khoản hay chỉ số bật thêm ở đó cũng tự hiện ở đây; chỉ số nằm sau nút Xem thêm của thẻ chỉ hiện khi thẻ đang mở. Bấm một chỉ số bên dưới để tự chọn.";
  const FOLLOW = "Đang theo tab Hạn mức: tài khoản hay chỉ số bật thêm ở đó cũng tự hiện ở đây. Bấm một chỉ số bên dưới để tự chọn.";

  it("follow the Limits tab's cards as the tab shows them, a card's show-more rows only while it is open", async () => {
    await openSettings();
    for (const title of ["Dynamic Island", "Widget màn hình"]) {
      const surface = section(title);
      const editor = within(surface).getByRole("button", { name: /^Hạn mức/ });
      const count = () => Number(/(\d+) chỉ số/.exec(editor.textContent ?? "")?.[1]);
      expect(within(surface).getByText(FOLLOW_CARDS)).toBeInTheDocument();
      const collapsed = count();
      act(() => void updateLayout((layout) => setProviderOpen(layout, "codex@52d0", true), { undoable: false }));
      expect(count(), title).toBe(collapsed + 3);
      act(() => void updateLayout((layout) => setProviderOpen(layout, "codex@52d0", false), { undoable: false }));
      expect(count(), title).toBe(collapsed);
    }
  });

  it("keeps the menu bar strip on every row the tab's cards hold", async () => {
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: /^Nội dung/ }));
    expect(screen.getByText(FOLLOW)).toBeInTheDocument();
    expect(screen.queryAllByText(FOLLOW_CARDS)).toHaveLength(2);
  });
});

describe("whose reset tracker the island and the widgets show", () => {
  it("follows the Reset tab, in Codex's wording, for someone who never picks a tracker", async () => {
    await openSettings();
    const island = section("Dynamic Island");
    const widget = section("Widget màn hình");
    for (const surface of [island, widget]) {
      expect(within(surface).getByRole("button", { name: /^Reset Codex/ })).toBeInTheDocument();
      expect(within(surface).queryByRole("button", { name: /^Reset Claude/ })).not.toBeInTheDocument();
      fireEvent.click(within(surface).getByRole("button", { name: /^Reset Codex/ }));
      expect(within(surface).getByText("Reset của")).toBeInTheDocument();
      expect(within(surface).getByRole("radio", { name: "Như tab Reset" })).toBeChecked();
      expect(within(surface).getByRole("radio", { name: "Codex" })).not.toBeChecked();
      expect(within(surface).getByRole("radio", { name: "Claude" })).not.toBeChecked();
      expect(within(surface).queryByRole("button", { name: /^Reset Claude/ })).not.toBeInTheDocument();
      expect(within(surface).queryByText(/của Claude/)).not.toBeInTheDocument();
      expect(within(surface).queryByText(CODEX_OFF)).not.toBeInTheDocument();
    }
    expect(within(widget).getByText(RESETS_SCOPE)).toBeInTheDocument();
    expect(useApp.getState().settings.island.resetsProvider).toBe("app");
    expect(useApp.getState().settings.widget.resetsProvider).toBe("app");
  });

  it("turns the island and the widgets to Claude when the Reset tab turns to Claude, until a surface picks its own", async () => {
    await openSettings();
    const island = section("Dynamic Island");
    const widget = section("Widget màn hình");
    act(() => updateSettings({ resetsProvider: "claude" }));
    for (const surface of [island, widget]) {
      expect(within(surface).getByRole("button", { name: /^Reset Claude/ })).toBeInTheDocument();
      expect(within(surface).queryByRole("button", { name: /^Reset Codex/ })).not.toBeInTheDocument();
      fireEvent.click(within(surface).getByRole("button", { name: /^Reset Claude/ }));
      expect(within(surface).getByRole("radio", { name: "Như tab Reset" })).toBeChecked();
    }
    expect(within(widget).getByText(RESETS_SCOPE)).toBeInTheDocument();

    fireEvent.click(within(island).getByRole("radio", { name: "Codex" }));
    expect(useApp.getState().settings.island.resetsProvider).toBe("codex");
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).toBeChecked();
    expect(within(widget).getByRole("button", { name: /^Reset Claude/ })).toBeInTheDocument();
    act(() => updateSettings({ resetsProvider: "codex" }));
    expect(within(widget).getByRole("button", { name: /^Reset Codex/ })).toBeInTheDocument();

    fireEvent.click(within(island).getByRole("radio", { name: "Như tab Reset" }));
    expect(useApp.getState().settings.island.resetsProvider).toBe("app");
  });

  it("names the followed tracker Codex while the Reset tab is hidden, and Claude again once it is shown", async () => {
    await openSettings();
    act(() => updateSettings({ resetsProvider: "claude", showResetsTab: false }));
    const island = section("Dynamic Island");
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).toBeChecked();
    act(() => updateSettings({ showResetsTab: true }));
    expect(within(island).getByRole("checkbox", { name: "Reset Claude" })).toBeChecked();
  });

  it("lets the island show Claude's resets and renames its reset view, leaving the widgets on Codex", async () => {
    const api = await openSettings();
    const island = section("Dynamic Island");
    const widget = section("Widget màn hình");
    fireEvent.click(within(island).getByRole("button", { name: /^Reset Codex/ }));
    fireEvent.click(within(island).getByRole("radio", { name: "Claude" }));

    expect(useApp.getState().settings.island.resetsProvider).toBe("claude");
    expect(useApp.getState().settings.widget.resetsProvider).toBe("app");
    expect(within(island).getByRole("radio", { name: "Claude" })).toBeChecked();
    expect(within(island).getByRole("radio", { name: "Codex" })).not.toBeChecked();
    expect(within(island).getByRole("checkbox", { name: "Reset Claude" })).toBeChecked();
    expect(within(island).getByRole("button", { name: /^Reset Claude/ })).toHaveAttribute("aria-expanded", "true");
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).not.toBeChecked();
    expect(within(island).queryByRole("button", { name: /^Reset Codex/ })).not.toBeInTheDocument();
    expect(within(widget).getByRole("button", { name: /^Reset Codex/ })).toBeInTheDocument();
    expect(within(widget).getByRole("button", { name: /^Reset Codex/ })).toBeInTheDocument();
    expect(within(widget).queryByRole("button", { name: /^Reset Claude/ })).not.toBeInTheDocument();
    expect(within(widget).queryByRole("button", { name: /^Reset Claude/ })).not.toBeInTheDocument();

    await act(() => new Promise((resolve) => setTimeout(resolve, 5)));
    const saved = await api.loadDocument<{ island: { resetsProvider?: string }; widget: { resetsProvider?: string } }>("settings");
    expect(saved?.island.resetsProvider).toBe("claude");
    expect(saved?.widget?.resetsProvider ?? "app").toBe("app");

    fireEvent.click(within(island).getByRole("radio", { name: "Codex" }));
    expect(useApp.getState().settings.island.resetsProvider).toBe("codex");
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).toBeChecked();
    expect(within(island).getByRole("button", { name: /^Reset Codex/ })).toBeInTheDocument();
  });

  it("lets the widgets show Claude's resets, naming the reset widgets for either tracker", async () => {
    await openSettings();
    const island = section("Dynamic Island");
    const widget = section("Widget màn hình");
    fireEvent.click(within(widget).getByRole("button", { name: /^Reset Codex/ }));
    fireEvent.click(within(widget).getByRole("radio", { name: "Claude" }));

    expect(useApp.getState().settings.widget.resetsProvider).toBe("claude");
    expect(useApp.getState().settings.island.resetsProvider).toBe("app");
    expect(within(widget).getByRole("button", { name: /^Reset Claude/ })).toBeInTheDocument();
    expect(within(widget).getByRole("button", { name: /^Reset Claude/ })).toHaveAttribute("aria-expanded", "true");
    expect(within(widget).getByText(RESETS_SCOPE)).toBeInTheDocument();
    expect(within(widget).queryByRole("button", { name: /^Reset Codex/ })).not.toBeInTheDocument();
    expect(within(widget).queryByRole("button", { name: /^Reset Codex/ })).not.toBeInTheDocument();
    expect(within(widget).queryByText(/Lịch reset Codex|cả ba/)).not.toBeInTheDocument();
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).toBeChecked();
    expect(within(island).getByRole("checkbox", { name: "Reset Claude" })).not.toBeChecked();
    expect(within(island).queryByRole("button", { name: /^Reset Claude/ })).not.toBeInTheDocument();
  });

  it("lets a surface show both trackers, naming its reset view like the Reset tab, until it picks one again", async () => {
    const api = await openSettings();
    const island = section("Dynamic Island");
    const widget = section("Widget màn hình");
    fireEvent.click(within(widget).getByRole("button", { name: /^Reset Codex/ }));
    const radios = within(widget).getAllByRole("radio").map((radio) => radio.getAttribute("aria-label") ?? radio.textContent);
    expect(radios.slice(0, 4)).toEqual(["Như tab Reset", "Codex", "Claude", "Cả hai"]);
    fireEvent.click(within(widget).getByRole("radio", { name: "Cả hai" }));

    expect(useApp.getState().settings.widget.resetsProvider).toBe("both");
    expect(useApp.getState().settings.island.resetsProvider).toBe("app");
    expect(within(widget).getByRole("radio", { name: "Cả hai" })).toBeChecked();
    expect(within(widget).queryByRole("button", { name: /^Reset Codex/ })).not.toBeInTheDocument();
    expect(within(widget).queryByRole("button", { name: /^Reset Claude/ })).not.toBeInTheDocument();
    expect(within(widget).getByRole("button", { name: /^Reset/ })).toHaveAttribute("aria-expanded", "true");
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).toBeChecked();
    await act(() => new Promise((resolve) => setTimeout(resolve, 5)));
    const saved = await api.loadDocument<{ widget: { resetsProvider?: string } }>("settings");
    expect(saved?.widget.resetsProvider).toBe("both");

    act(() => updateSettings({ showResetsTab: false, notifyCodexResets: false, notifyClaudeResets: true }));
    expect(within(widget).queryByText(/^Chưa có số liệu/)).not.toBeInTheDocument();
    act(() => updateSettings({ notifyClaudeResets: false }));
    expect(within(widget).getByText("Chưa có số liệu: bật tab Reset hoặc thông báo khi Codex hoặc Claude reset.")).toBeInTheDocument();
    expect(within(widget).getByRole("radio", { name: "Cả hai" })).toBeChecked();

    fireEvent.click(within(widget).getByRole("radio", { name: "Claude" }));
    expect(within(widget).getByRole("button", { name: /^Reset Claude/ })).toBeInTheDocument();
    expect(within(widget).queryByRole("button", { name: /^Reset Codex/ })).not.toBeInTheDocument();
  });

  it("turns either tracker on and off from its own chip, both on sharing one reset view", async () => {
    const api = await openSettings();
    const island = section("Dynamic Island");
    fireEvent.click(within(island).getByRole("checkbox", { name: "Reset Claude" }));
    expect(useApp.getState().settings.island.resetsProvider).toBe("both");
    expect(useApp.getState().settings.island.tabs).toEqual(["quota", "resets", "upcoming"]);
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).toBeChecked();
    expect(within(island).getByRole("checkbox", { name: "Reset Claude" })).toBeChecked();
    expect(within(island).getByRole("button", { name: /^Reset\s*Đủ mọi phần/ })).toBeInTheDocument();

    fireEvent.click(within(island).getByRole("checkbox", { name: "Reset Codex" }));
    expect(useApp.getState().settings.island.resetsProvider).toBe("claude");
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).not.toBeChecked();
    expect(within(island).getByRole("button", { name: /^Reset Claude/ })).toBeInTheDocument();

    fireEvent.click(within(island).getByRole("checkbox", { name: "Reset Claude" }));
    expect(useApp.getState().settings.island.tabs).toEqual(["quota", "upcoming"]);
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).not.toBeChecked();
    expect(within(island).getByRole("checkbox", { name: "Reset Claude" })).not.toBeChecked();
    expect(within(island).queryByRole("button", { name: /^Reset/ })).not.toBeInTheDocument();

    fireEvent.click(within(island).getByRole("checkbox", { name: "Reset Codex" }));
    expect(useApp.getState().settings.island.tabs).toEqual(["quota", "resets", "upcoming"]);
    expect(useApp.getState().settings.island.resetsProvider).toBe("codex");
    expect(useApp.getState().settings.widget.resetsProvider).toBe("app");
    await act(() => new Promise((resolve) => setTimeout(resolve, 5)));
    const saved = await api.loadDocument<{ island: { resetsProvider?: string; tabs?: string[] } }>("settings");
    expect(saved?.island).toMatchObject({ resetsProvider: "codex", tabs: ["quota", "resets", "upcoming"] });
  });

  it("keeps the last view on, whichever tracker chips hold it", async () => {
    await openSettings();
    const island = section("Dynamic Island");
    fireEvent.click(within(island).getByRole("checkbox", { name: "Hạn mức" }));
    fireEvent.click(within(island).getByRole("checkbox", { name: "Sắp đặt lại" }));
    expect(useApp.getState().settings.island.tabs).toEqual(["resets"]);
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).toBeDisabled();
    expect(within(island).getByRole("checkbox", { name: "Reset Claude" })).toBeEnabled();

    fireEvent.click(within(island).getByRole("checkbox", { name: "Reset Claude" }));
    expect(useApp.getState().settings.island.resetsProvider).toBe("both");
    expect(within(island).getByRole("checkbox", { name: "Reset Codex" })).toBeEnabled();
    expect(within(island).getByRole("checkbox", { name: "Reset Claude" })).toBeEnabled();

    fireEvent.click(within(island).getByRole("checkbox", { name: "Reset Codex" }));
    expect(useApp.getState().settings.island.resetsProvider).toBe("claude");
    expect(useApp.getState().settings.island.tabs).toEqual(["resets"]);
    expect(within(island).getByRole("checkbox", { name: "Reset Claude" })).toBeDisabled();
  });

  it("says a tracker has no data only while the Reset tab and that tracker's notifications are both off", async () => {
    await openSettings();
    const island = section("Dynamic Island");
    fireEvent.click(within(island).getByRole("button", { name: /^Reset Codex/ }));

    act(() => updateSettings({ showResetsTab: false, notifyCodexResets: true, notifyClaudeResets: false }));
    expect(within(island).queryByText(CODEX_OFF)).not.toBeInTheDocument();
    fireEvent.click(within(island).getByRole("radio", { name: "Claude" }));
    expect(within(island).getByText(CLAUDE_OFF)).toBeInTheDocument();

    act(() => updateSettings({ notifyCodexResets: false, notifyClaudeResets: true }));
    expect(within(island).queryByText(CLAUDE_OFF)).not.toBeInTheDocument();
    fireEvent.click(within(island).getByRole("radio", { name: "Codex" }));
    expect(within(island).getByText(CODEX_OFF)).toBeInTheDocument();

    act(() => updateSettings({ showResetsTab: true }));
    expect(within(island).queryByText(CODEX_OFF)).not.toBeInTheDocument();
  });

  it("offers the Claude reset readings on both sides of the notch", async () => {
    await openSettings();
    const island = section("Dynamic Island");

    fireEvent.click(within(island).getByRole("button", { name: "Bên trái tai thỏ: Tự động" }));
    expect(screen.getByRole("menuitemcheckbox", { name: "Reset Codex · Reset free sắp tới" })).toBeInTheDocument();
    for (const name of CLAUDE_WINGS) expect(screen.getByRole("menuitemcheckbox", { name })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "Reset Claude · Hạn dùng lượt để dành" }));
    expect(useApp.getState().settings.island.wings).toEqual(["claude-resets:next", ""]);
    expect(within(island).getByRole("button", { name: "Bên trái tai thỏ: Reset Claude · Hạn dùng lượt để dành" })).toBeInTheDocument();

    fireEvent.click(within(island).getByRole("button", { name: "Bên phải tai thỏ: Tự động" }));
    for (const name of CLAUDE_WINGS) expect(screen.getByRole("menuitemcheckbox", { name })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "Reset Claude · Thời gian chưa reset" }));
    expect(useApp.getState().settings.island.wings).toEqual(["claude-resets:next", "claude-resets:since"]);
    expect(within(island).getByRole("button", { name: "Bên phải tai thỏ: Reset Claude · Thời gian chưa reset" })).toBeInTheDocument();
  });

  it("offers reset readings beside the notch that follow the Reset tab's tracker", async () => {
    await openSettings();
    const island = section("Dynamic Island");

    fireEvent.click(within(island).getByRole("button", { name: "Bên phải tai thỏ: Tự động" }));
    for (const name of FOLLOWING_WINGS) expect(screen.getByRole("menuitemcheckbox", { name })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "Như tab Reset · Khả năng 24 giờ tới" }));
    expect(useApp.getState().settings.island.wings).toEqual(["", "resets:chance-1"]);
    expect(within(island).getByRole("button", { name: "Bên phải tai thỏ: Như tab Reset · Khả năng 24 giờ tới" })).toBeInTheDocument();
  });

  it("words the choice in English as well", async () => {
    await openSettings();
    act(() => updateSettings({ language: "en" }));
    const island = section("Dynamic Island");
    const widget = section("Desktop Widget");

    expect(within(island).getByRole("checkbox", { name: "Codex Resets" })).toBeChecked();
    fireEvent.click(within(island).getByRole("button", { name: /^Codex Resets/ }));
    expect(within(island).getByText("Resets of")).toBeInTheDocument();
    expect(within(island).getByRole("radio", { name: "As in the Reset tab" })).toBeChecked();
    expect(within(island).getByRole("checkbox", { name: "Claude Resets" })).not.toBeChecked();
    fireEvent.click(within(island).getByRole("radio", { name: "Both" }));
    expect(within(island).getByRole("checkbox", { name: "Codex Resets" })).toBeChecked();
    expect(within(island).getByRole("checkbox", { name: "Claude Resets" })).toBeChecked();
    fireEvent.click(within(island).getByRole("radio", { name: "Claude" }));
    expect(within(island).getByRole("checkbox", { name: "Claude Resets" })).toBeChecked();
    expect(within(island).getByRole("checkbox", { name: "Codex Resets" })).not.toBeChecked();
    expect(within(island).getByRole("button", { name: /^Claude Resets/ })).toBeInTheDocument();
    act(() => updateSettings({ showResetsTab: false, notifyClaudeResets: false }));
    expect(within(island).getByText("No data yet: turn on the Resets tab or Claude reset notifications.")).toBeInTheDocument();

    fireEvent.click(within(widget).getByRole("button", { name: /^Codex Resets/ }));
    expect(within(widget).getByText(RESETS_SCOPE_EN)).toBeInTheDocument();
    fireEvent.click(within(widget).getByRole("radio", { name: "Claude" }));
    expect(within(widget).getByText(RESETS_SCOPE_EN)).toBeInTheDocument();

    fireEvent.click(within(island).getByRole("button", { name: "Left of the Notch: Automatic" }));
    expect(screen.getByRole("menuitemcheckbox", { name: "Codex Resets · Next Free Reset" })).toBeInTheDocument();
    expect(screen.getByRole("menuitemcheckbox", { name: "Claude Resets · Banked Reset Deadline" })).toBeInTheDocument();
    expect(screen.getByRole("menuitemcheckbox", { name: "Claude Resets · Time Since the Last Reset" })).toBeInTheDocument();
    expect(screen.getByRole("menuitemcheckbox", { name: "As in the Reset Tab · Chance in 24 Hours" })).toBeInTheDocument();
    expect(screen.getByRole("menuitemcheckbox", { name: "As in the Reset Tab · Next Free Reset or Banked Reset Deadline" })).toBeInTheDocument();
  });

  it.each<Platform>(["windows", "linux"])("leaves the %s Settings without the island and the widgets", async (platform) => {
    await openSettings(platform);
    expect(screen.queryByRole("heading", { name: "Dynamic Island" })).not.toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Widget màn hình" })).not.toBeInTheDocument();
    expect(screen.queryByText("Reset của")).not.toBeInTheDocument();
  });
});

describe("the widgets' names in the widget gallery", () => {
  const swift = readFileSync(resolve(process.cwd(), "src-tauri/macos/Widget/QuotaWidget.swift"), "utf8");
  const name = (style: string, language: "vi" | "en") => {
    const match = new RegExp(`case \\.${style}: return vietnamese \\? "([^"]+)" : "([^"]+)"`).exec(swift);
    if (!match) throw new Error(`No gallery name for ${style}`);
    return language === "vi" ? match[1]! : match[2]!;
  };

  const bundled = (bundle: string) => {
    const body = new RegExp(`struct ${bundle}: WidgetBundle \\{[\\s\\S]*?\\n\\}`).exec(swift)?.[0] ?? "";
    return [...body.matchAll(/(\w+Widget)\(\)/g)].map(([, widget]) => {
      const style = new RegExp(`struct ${widget}: Widget \\{[\\s\\S]*?style: \\.(\\w+)\\)`).exec(swift)?.[1];
      if (!style) throw new Error(`No style for ${widget}`);
      return style;
    });
  };

  it("are all named by the Settings note, limits and resets alike", () => {
    const styles = [...bundled("LimitWidgets"), ...bundled("ResetWidgets")];
    expect(styles).toHaveLength(14);
    expect(new Set(styles).size).toBe(styles.length);
    for (const language of ["vi", "en"] as const) {
      const note = messagesFor(language).settings.desktopWidgetKindsNote;
      for (const style of styles) expect(note, language).toContain(name(style, language));
    }
  });

  it("name the reset widgets that follow the chosen tracker for either one", () => {
    for (const language of ["vi", "en"] as const) {
      for (const style of ["codexResets", "resetCalendar", "chance", "rhythm", "news"]) expect(name(style, language), language).not.toMatch(/Codex|Claude/);
    }
  });
});
