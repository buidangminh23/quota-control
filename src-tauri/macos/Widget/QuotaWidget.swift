import SwiftUI
import WidgetKit

/// The desktop and Notification Center widgets. They read `glance.json`, which Quota Control writes
/// next to its settings whenever a reading changes and then asks WidgetKit to reload, so they list
/// the accounts and metrics Settings → Widget chooses, worded exactly like the popup. Each kind
/// answers one question with a drawing of its own and comes only in the sizes that suit it, so no
/// two entries of the gallery read alike. Each widget drawing a reset tracker picks it in its own Edit Widget: Codex's, Claude's,
/// both at once, or the one Settings chose. Countdowns tick on their own; when the app is closed
/// the widgets keep their last readings and say how old they are.
@main
struct QuotaControlWidgets: WidgetBundle {
    var body: some Widget {
        LimitWidgets().body
        ResetWidgets().body
    }
}

/// The widgets that read the accounts' limits.
struct LimitWidgets: WidgetBundle {
    var body: some Widget {
        BestAccountWidget()
        QuotaGaugeWidget()
        QuotaRingsWidget()
        QuotaCountdownWidget()
        QuotaPaceWidget()
        QuotaTimelineWidget()
        QuotaPlansWidget()
        QuotaDetailsWidget()
    }
}

/// The widgets that read the reset trackers.
struct ResetWidgets: WidgetBundle {
    var body: some Widget {
        ResetChanceWidget()
        ResetVersusWidget()
        ResetRhythmWidget()
        ResetNewsWidget()
        ResetCalendarWidget()
        CodexResetsWidget()
    }
}

enum QuotaWidgetStyle {
    /// Each account with its meters, headlines and reset countdowns.
    case details
    /// One round gauge per metric.
    case rings
    /// The tightest limit as a dial.
    case gauge
    /// The time left until the next limits come back, in large figures.
    case countdown
    /// Which account to use now, the others ranked.
    case best
    /// Use against the time gone by.
    case pace
    /// Each account's coming resets along the days.
    case timeline
    /// When each plan's paid period ends.
    case plans
    /// The reset tracker the widget chose: Codex's free-reset tracker, Claude's, or both.
    case codexResets
    /// That tracker's reset calendar and rhythm.
    case resetCalendar
    /// The chance of a reset as a field of a hundred dots.
    case chance
    /// Codex against Claude, month by month.
    case versus
    /// The hours and weekdays announcements land.
    case rhythm
    /// The latest announcement in its author's words.
    case news

    /// The sizes the style offers in the widget gallery.
    var families: [WidgetFamily] {
        switch self {
        case .gauge: return [.systemSmall]
        case .rings, .countdown, .best, .plans, .chance, .rhythm: return [.systemSmall, .systemMedium]
        case .pace, .timeline, .versus, .news, .resetCalendar: return [.systemMedium, .systemLarge]
        case .details, .codexResets: return [.systemMedium, .systemLarge, .systemExtraLarge]
        }
    }
}

/// One widget kind: its style, the kind string WidgetKit stores placed widgets under, and the
/// gallery wording. Kind strings never change, or placed widgets would turn blank.
private func glanceConfiguration(kind: String, style: QuotaWidgetStyle) -> some WidgetConfiguration {
    StaticConfiguration(kind: kind, provider: GlanceTimeline(style: style)) { entry in
        GlanceWidgetEntryView(entry: entry, style: style)
    }
    .configurationDisplayName(WidgetText.name(style))
    .description(WidgetText.description(style))
    .supportedFamilies(style.families)
}

/// A widget kind that draws a reset tracker, with an Edit Widget choosing which
/// (`ResetWidgetConfiguration`). It keeps the kind string it had before the choice, so a widget
/// placed then stays and shows what Settings chose, the choice's default.
private func resetConfiguration(kind: String, style: QuotaWidgetStyle) -> some WidgetConfiguration {
    AppIntentConfiguration(kind: kind, intent: ResetWidgetConfiguration.self, provider: ResetTimeline(style: style)) { entry in
        GlanceWidgetEntryView(entry: entry, style: style)
    }
    .configurationDisplayName(WidgetText.name(style))
    .description(WidgetText.description(style))
    .supportedFamilies(style.families)
}

struct QuotaDetailsWidget: Widget {
    var body: some WidgetConfiguration { glanceConfiguration(kind: "QuotaControlUsage", style: .details) }
}

struct QuotaRingsWidget: Widget {
    var body: some WidgetConfiguration { glanceConfiguration(kind: "QuotaControlRings", style: .rings) }
}

struct QuotaGaugeWidget: Widget {
    var body: some WidgetConfiguration { glanceConfiguration(kind: "QuotaControlGauge", style: .gauge) }
}

struct QuotaCountdownWidget: Widget {
    var body: some WidgetConfiguration { glanceConfiguration(kind: "QuotaControlCountdown", style: .countdown) }
}

struct BestAccountWidget: Widget {
    var body: some WidgetConfiguration { glanceConfiguration(kind: "QuotaControlBest", style: .best) }
}

struct QuotaPaceWidget: Widget {
    var body: some WidgetConfiguration { glanceConfiguration(kind: "QuotaControlPace", style: .pace) }
}

struct QuotaTimelineWidget: Widget {
    var body: some WidgetConfiguration { glanceConfiguration(kind: "QuotaControlTimeline", style: .timeline) }
}

struct QuotaPlansWidget: Widget {
    var body: some WidgetConfiguration { glanceConfiguration(kind: "QuotaControlPlans", style: .plans) }
}

struct ResetChanceWidget: Widget {
    var body: some WidgetConfiguration { resetConfiguration(kind: "QuotaControlResetChance", style: .chance) }
}

struct ResetVersusWidget: Widget {
    var body: some WidgetConfiguration { glanceConfiguration(kind: "QuotaControlResetVersus", style: .versus) }
}

struct ResetRhythmWidget: Widget {
    var body: some WidgetConfiguration { resetConfiguration(kind: "QuotaControlResetRhythm", style: .rhythm) }
}

struct ResetNewsWidget: Widget {
    var body: some WidgetConfiguration { resetConfiguration(kind: "QuotaControlResetNews", style: .news) }
}

struct CodexResetsWidget: Widget {
    var body: some WidgetConfiguration { resetConfiguration(kind: "QuotaControlCodexResets", style: .codexResets) }
}

struct ResetCalendarWidget: Widget {
    var body: some WidgetConfiguration { resetConfiguration(kind: "QuotaControlResetCalendar", style: .resetCalendar) }
}

struct GlanceEntry: TimelineEntry {
    let date: Date
    let document: GlanceDocument?
    /// The reset tracker the widget's own Edit Widget chose; `nil` for the one Settings chose.
    var choice: GlanceResetsProvider? = nil
}

struct GlanceTimeline: TimelineProvider {
    var style: QuotaWidgetStyle = .details

    /// How often the widget looks again on its own; the app also reloads it whenever readings change.
    private static let refresh: TimeInterval = 15 * 60
    /// How far ahead the moving words (the limits' countdowns and exact times in the popup's words,
    /// their pace notes, and the reset tracker's how long ago and how long left) get entries of
    /// their own, one a minute at most: a little past `refresh`, when the widget looks again. Every
    /// entry is drawn ahead of time, so the span stays short.
    private static let tickSpan: TimeInterval = 20 * 60
    /// Enough entries for a minute-by-minute `tickSpan`, a plan period's last hour counted minute by
    /// minute to its end, and the moments between; entries cost no reload.
    private static let momentEntries = 80

    func placeholder(in context: Context) -> GlanceEntry {
        GlanceEntry(date: Date(), document: .sample)
    }

    func getSnapshot(in context: Context, completion: @escaping (GlanceEntry) -> Void) {
        completion(Self.snapshot(style: style, choice: nil, preview: context.isPreview))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<GlanceEntry>) -> Void) {
        completion(Self.timeline(style: style, choice: nil))
    }

    /// The widget now, for the gallery and the Edit Widget preview, which show the sample before the
    /// app has written any readings.
    static func snapshot(style: QuotaWidgetStyle, choice: GlanceResetsProvider?, preview: Bool) -> GlanceEntry {
        let document = GlanceStore.load().map { WidgetResetsAsk.answering($0, choice: choice) }
        return GlanceEntry(date: Date(), document: document ?? (preview ? .sample : nil), choice: choice)
    }

    /// The widget now and at every moment ahead when something drawn changes on its own. A widget
    /// still waiting for the tracker it asked the app for looks again soon.
    static func timeline(style: QuotaWidgetStyle, choice: GlanceResetsProvider?) -> Timeline<GlanceEntry> {
        let now = Date()
        let stored = GlanceStore.load()
        let waiting = stored.map { WidgetResetsAsk.awaits($0, choice: choice) } ?? false
        let document = stored.map { WidgetResetsAsk.answering($0, choice: choice) }
        var entries = [GlanceEntry(date: now, document: document, choice: choice)]
        var moments = Array(Self.moments(document, after: now, style: style, choice: choice).prefix(Self.momentEntries))
        if let change = WidgetPendingAction.nextChange(after: now), !moments.contains(change) {
            moments = (moments + [change]).sorted()
        }
        for moment in moments {
            entries.append(GlanceEntry(date: moment, document: document, choice: choice))
        }
        return Timeline(entries: entries, policy: .after(now.addingTimeInterval(waiting ? WidgetResetsAsk.retry : Self.refresh)))
    }

    /// The moments after `now` when something drawn changes on its own, soonest first: a limit
    /// comes back or the readings turn stale; on a widget drawing the limits, the day of a reset
    /// time turns, an account's reset row counts down, goes or names another day, a reset credit's
    /// dot changes color, an account's plan period counts down or its day turns into today, and each
    /// minute the limits' words move over the next `tickSpan` (a countdown steps or says `Sắp đặt
    /// lại`, a pace note's figure or verdict changes); on a widget drawing the reset tracker it
    /// chose, a countdown of the tracker ends, a row goes away, or a word moving with the clock
    /// changes.
    static func moments(_ document: GlanceDocument?, after now: Date, style: QuotaWidgetStyle, choice: GlanceResetsProvider? = nil) -> [Date] {
        guard let document else { return [] }
        var moments = Set(GlanceUpcomingLimit.list(document.widget.providers, now: now).map(\.at))
        if style.drawsLimits(document) {
            moments.formUnion(document.accountMoments(document.widget.providers, after: now))
            moments.formUnion(document.widget.providers.compactMap(\.term).flatMap { $0.changes(after: now) })
            moments.formUnion(document.rowTicks(document.widget.providers, after: now, until: now.addingTimeInterval(tickSpan)))
        }
        if style.drawsResets(document) {
            let widget = document.forWidget(choice)
            for resets in widget.shownResets(widget.widget.resetsProvider).compactMap(\.resets) {
                moments.formUnion(GlanceDocument.resetMoments(of: resets, after: now))
                moments.formUnion(GlanceResetCards.ticks(resets: resets, units: widget.labels.units, after: now, until: now.addingTimeInterval(tickSpan)))
            }
        }
        let stale = document.generatedAt.addingTimeInterval(GlanceStaleness.after)
        if stale > now {
            moments.insert(stale)
        }
        return moments.sorted()
    }
}

/// The timeline of a widget that draws a reset tracker, the one its own Edit Widget chose.
struct ResetTimeline: AppIntentTimelineProvider {
    var style: QuotaWidgetStyle

    func placeholder(in context: Context) -> GlanceEntry {
        GlanceEntry(date: Date(), document: .sample)
    }

    func snapshot(for configuration: ResetWidgetConfiguration, in context: Context) async -> GlanceEntry {
        GlanceTimeline.snapshot(style: style, choice: configuration.provider, preview: context.isPreview)
    }

    func timeline(for configuration: ResetWidgetConfiguration, in context: Context) async -> Timeline<GlanceEntry> {
        GlanceTimeline.timeline(style: style, choice: configuration.provider)
    }
}

extension QuotaWidgetStyle {
    /// Whether the style draws the accounts' limits or the limits coming back.
    func drawsLimits(_ document: GlanceDocument) -> Bool {
        switch self {
        case .details, .rings, .gauge, .countdown, .best, .pace, .timeline, .plans: return true
        case .codexResets, .resetCalendar, .chance, .versus, .rhythm, .news: return false
        }
    }

    /// Whether the style draws the accounts' rows, where a Codex account's reset credits carry "Dùng 1
    /// lượt": Details alone.
    func drawsAccountRows(_ document: GlanceDocument) -> Bool { self == .details }

    /// Whether the style draws a reset tracker.
    func drawsResets(_ document: GlanceDocument) -> Bool { !drawsLimits(document) }

    /// Whether the style draws the tracker's banked cards with their buttons.
    var drawsBankedCards: Bool { self == .codexResets }
}

enum GlanceStore {
    /// `~/Library/Application Support/usage-control/widget` in the real home folder: the widget is
    /// sandboxed, and its entitlement grants read access to exactly that folder, not to the accounts
    /// beside it, and write access only to its `requests` folder (`WidgetRequests`).
    static var folderURL: URL {
        realHome
            .appendingPathComponent("Library", isDirectory: true)
            .appendingPathComponent("Application Support", isDirectory: true)
            .appendingPathComponent("usage-control", isDirectory: true)
            .appendingPathComponent("widget", isDirectory: true)
    }

    static var fileURL: URL {
        folderURL.appendingPathComponent("glance.json", isDirectory: false)
    }

    private static var realHome: URL {
        if let entry = getpwuid(getuid()), let directory = entry.pointee.pw_dir {
            return URL(fileURLWithPath: String(cString: directory), isDirectory: true)
        }
        return URL(fileURLWithPath: NSHomeDirectory(), isDirectory: true)
    }

    static func load() -> GlanceDocument? {
        guard let data = try? Data(contentsOf: fileURL, options: .mappedIfSafe) else { return nil }
        return GlanceDocument.decode(data)
    }
}

enum WidgetText {
    /// Whether the widgets word what they say themselves (their names and descriptions in the
    /// gallery, the preview, the words before the app first runs) in Vietnamese: in the app's
    /// language, as the last document it wrote says, else in the Mac's.
    static let vietnamese: Bool = GlanceStore.load()?.isVietnamese ?? (Locale.preferredLanguages.first?.hasPrefix("vi") ?? false)

    /// A widget's name in the gallery. The reset widgets show whichever tracker their Edit Widget or
    /// Settings chose, so they are named after the popup's Reset tab, not after Codex; their kind
    /// strings keep the Codex names they were placed under.
    static func name(_ style: QuotaWidgetStyle) -> String {
        switch style {
        case .details: return vietnamese ? "Chi tiết" : "Details"
        case .rings: return vietnamese ? "Vòng tròn" : "Rings"
        case .gauge: return vietnamese ? "Đồng hồ đo" : "Gauge"
        case .countdown: return vietnamese ? "Đếm ngược" : "Countdown"
        case .best: return vietnamese ? "Nên dùng" : "Use Now"
        case .pace: return vietnamese ? "Nhịp dùng" : "Pace"
        case .timeline: return vietnamese ? "Lịch hồi" : "Timeline"
        case .plans: return vietnamese ? "Ngày hết kỳ" : "Plan Renewals"
        case .chance: return vietnamese ? "Khả năng reset" : "Reset Chance"
        case .versus: return vietnamese ? "Codex và Claude" : "Codex vs Claude"
        case .rhythm: return vietnamese ? "Giờ hay reset" : "Reset Hours"
        case .news: return vietnamese ? "Tin reset" : "Reset News"
        case .codexResets: return vietnamese ? "Theo dõi reset" : "Reset Tracker"
        case .resetCalendar: return vietnamese ? "Lịch reset" : "Reset Calendar"
        }
    }

    static func description(_ style: QuotaWidgetStyle) -> String {
        switch style {
        case .details:
            return vietnamese
                ? "Hạn mức từng tài khoản Claude, Codex… với thanh mức dùng và giờ đặt lại."
                : "Each Claude, Codex… account's limits with usage bars and reset times."
        case .rings:
            return vietnamese ? "Mỗi chỉ số một vòng tròn phần trăm." : "A percentage ring for every metric."
        case .gauge:
            return vietnamese
                ? "Hạn mức sắp cạn nhất, như đồng hồ xăng."
                : "Your tightest limit, like a fuel gauge."
        case .countdown:
            return vietnamese
                ? "Còn bao lâu nữa thì hạn mức kế tiếp hồi lại."
                : "How long until the next limits come back."
        case .best:
            return vietnamese
                ? "Tài khoản còn nhiều hạn mức nhất lúc này, các tài khoản khác xếp hạng theo sau."
                : "The account with the most left right now, the others ranked behind it."
        case .pace:
            return vietnamese
                ? "Mức đã dùng so với thời gian đã qua: đang dùng quá nhanh hay còn dư."
                : "Use against time gone by: burning too fast or with room to spare."
        case .timeline:
            return vietnamese
                ? "Cả tuần tới trên một trục ngày, chấm tròn là lúc hạn mức hồi lại."
                : "The coming week on one axis, a dot where each limit comes back."
        case .plans:
            return vietnamese
                ? "Ngày hết kỳ của từng gói, như những tờ lịch."
                : "When each plan's paid period ends, as calendar pages."
        case .chance:
            return vietnamese
                ? "Khả năng có reset trong 24 giờ, 3 ngày và 7 ngày, vẽ bằng 100 chấm."
                : "The chance of a reset within a day, three days and a week, in 100 dots."
        case .versus:
            return vietnamese
                ? "Số lần reset mỗi tháng của Codex và Claude đặt cạnh nhau."
                : "Codex and Claude resets side by side, month by month."
        case .rhythm:
            return vietnamese
                ? "Mặt đồng hồ 24 giờ và các thứ hay có thông báo reset."
                : "A 24-hour face and the weekdays reset announcements land on."
        case .news:
            return vietnamese
                ? "Thông báo reset mới nhất, nguyên lời người đăng."
                : "The latest reset announcement in its author's words."
        case .codexResets:
            return vietnamese
                ? "Reset của Codex, Claude hoặc cả hai cùng lúc như tab Reset: lần reset gần nhất, reset đã báo và khả năng có reset."
                : "Codex, Claude or both resets at once, as in the Reset tab: the latest reset, announced ones and the chance of one."
        case .resetCalendar:
            return vietnamese
                ? "Lịch reset 20 tuần qua của Codex, Claude hoặc cả hai và thói quen thông báo theo thứ, theo giờ."
                : "Codex, Claude or both resets in the last 20 weeks and when announcements land, by weekday and hour."
        }
    }

    static var notRunning: String {
        vietnamese ? "Mở Quota Control để hiện hạn mức ở đây." : "Open Quota Control to show your limits here."
    }

    /// A choice in the Edit Widget of the widgets drawing a reset tracker (`WidgetResetsChoice`):
    /// the tracker Settings chose (`nil`), Codex's, Claude's, or both, worded like Settings' choice.
    static func resetsChoice(_ provider: GlanceResetsProvider?) -> String {
        switch provider {
        case nil: return vietnamese ? "Như trong Quota Control" : "As in Quota Control"
        case .codex: return "Codex"
        case .claude: return "Claude"
        case .both: return vietnamese ? "Cả hai" : "Both"
        }
    }

    /// What a widget set to the Claude tracker says while the app is still to send it.
    static func claudeOnItsWay(_ document: GlanceDocument) -> String {
        document.isVietnamese
            ? "Đang lấy dự báo reset Claude từ Quota Control…"
            : "Getting the Claude reset forecast from Quota Control…"
    }

    /// What a reset widget says in place of the tracker the widget chose: the Reset tab's own line
    /// while the tracker is on but has nothing yet (`failed` once it could not load), else what
    /// turns the tracker on.
    static func resetsMessage(_ document: GlanceDocument) -> (text: String, failed: Bool) {
        if let pending = document.resetsPendingLine(document.widget.resetsProvider) { return (pending.text, pending.failed == true) }
        return (resetsOff(document), false)
    }

    /// What a reset widget says while the tracker the widget chose is off.
    static func resetsOff(_ document: GlanceDocument) -> String {
        if !document.labels.resetsOff.isEmpty { return document.labels.resetsOff }
        if document.widget.resetsProvider == .claude {
            return document.isVietnamese
                ? "Bật tab Reset trong Quota Control để xem dự báo reset Claude."
                : "Turn on the Reset tab in Quota Control to see the Claude reset forecast."
        }
        return document.isVietnamese
            ? "Bật tab Reset trong Quota Control để xem dự báo reset Codex."
            : "Turn on the Reset tab in Quota Control to see the Codex reset forecast."
    }
}

/// Reads the size WidgetKit placed the widget at and draws `GlanceWidgetView` for it.
struct GlanceWidgetEntryView: View {
    let entry: GlanceEntry
    let style: QuotaWidgetStyle
    @Environment(\.widgetFamily) private var family

    var body: some View {
        GlanceWidgetView(entry: entry, style: style, family: family)
    }
}

/// A widget of any style at any size, drawn from the entry's document; the size is passed in so
/// every family can be rendered outside WidgetKit.
struct GlanceWidgetView: View {
    let entry: GlanceEntry
    let style: QuotaWidgetStyle
    let family: WidgetFamily
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.widgetRenderingMode) private var renderingMode

    var body: some View {
        GeometryReader { proxy in
            content(size: proxy.size)
                .frame(width: proxy.size.width, height: proxy.size.height, alignment: .topLeading)
        }
        .containerBackground(containerFill, for: .widget)
        .environment(\.colorScheme, themedScheme ?? colorScheme)
        .environment(\.glanceColorless, renderingMode != .fullColor)
    }

    /// Every widget draws in the app's theme, as the whole popup does. Only in full color: dimmed on
    /// the desktop, the system draws every widget its own way, and dark ink forced by a light theme
    /// would fade out there.
    private var themedScheme: ColorScheme? {
        guard renderingMode == .fullColor else { return nil }
        return entry.document?.forcedScheme
    }

    /// A themed widget's background is the popup's page in that theme, so what is drawn straight on
    /// it (a section's name, the page buttons, the update time) stays readable when the app's theme
    /// and the Mac's appearance differ.
    private var containerFill: AnyShapeStyle {
        themedScheme.map { AnyShapeStyle(GlanceResetPalette(scheme: $0).background) } ?? AnyShapeStyle(.background)
    }

    @ViewBuilder
    private func content(size: CGSize) -> some View {
        if let document = entry.document {
            layout(document, size: size)
                .overlay {
                    ZStack {
                        if style.drawsAccountRows(document) {
                            WidgetRedeemConfirmation(document: document.forWidget(entry.choice), now: entry.date)
                        }
                        if style.drawsBankedCards {
                            WidgetBankedConfirmation(document: document.forWidget(entry.choice), now: entry.date)
                        }
                    }
                }
                .environment(\.locale, document.resolvedLocale)
                .glanceStill(document.reducesMotion)
        } else {
            WidgetMessage(text: WidgetText.notRunning)
        }
    }

    /// The widget's copy of the document as the popup reads it at the entry's moment: its limits
    /// rolled over once their reset has passed and paced then.
    @ViewBuilder
    private func layout(_ full: GlanceDocument, size: CGSize) -> some View {
        let now = entry.date
        let document = full.forWidget(entry.choice).reading(at: now)
        let providers = document.widget.visibleProviders
        switch style {
        case .details, .rings, .gauge, .countdown, .best, .pace, .timeline, .plans:
            if providers.isEmpty {
                WidgetMessage(text: document.widget.empty)
            } else {
                limits(document, providers: providers, now: now, size: size)
            }
        case .chance:
            ChanceFieldLayout(document: document, shown: document.shownResets(document.widget.resetsProvider), family: family, now: now, size: size)
        case .versus:
            VersusLayout(document: full, family: family, size: size)
        case .rhythm:
            RhythmLayout(document: document, shown: document.shownResets(document.widget.resetsProvider), family: family, now: now, size: size)
        case .news:
            NewsLayout(document: document, shown: document.shownResets(document.widget.resetsProvider), family: family, now: now, size: size)
        case .codexResets:
            let shown = document.shownResets(document.widget.resetsProvider)
            if shown.contains(where: { $0.resets != nil }) {
                CodexResetsLayout(document: document, shown: shown, family: family, now: now, size: size)
            } else {
                let message = WidgetText.resetsMessage(document)
                WidgetMessage(text: message.text, symbol: "arrow.counterclockwise.circle", failed: message.failed)
            }
        case .resetCalendar:
            let shown = document.shownResets(document.widget.resetsProvider)
            if shown.contains(where: { $0.resets?.calendar != nil }) {
                ResetCalendarLayout(document: document, shown: shown, family: family, now: now, size: size)
            } else if shown.contains(where: { $0.resets != nil }) {
                CodexResetsLayout(document: document, shown: shown, family: family, now: now, size: size)
            } else {
                let message = WidgetText.resetsMessage(document)
                WidgetMessage(text: message.text, symbol: "calendar", failed: message.failed)
            }
        }
    }

    /// A widget reading the accounts' limits.
    @ViewBuilder
    private func limits(_ document: GlanceDocument, providers: [GlanceProvider], now: Date, size: CGSize) -> some View {
        switch style {
        case .rings: RingsLayout(document: document, providers: providers, family: family, now: now, size: size)
        case .gauge: GaugeLayout(document: document, providers: providers, now: now, size: size)
        case .countdown: CountdownLayout(document: document, providers: providers, family: family, now: now, size: size)
        case .best: BestAccountLayout(document: document, providers: providers, family: family, now: now, size: size)
        case .pace: PaceLayout(document: document, providers: providers, family: family, now: now, size: size)
        case .timeline: TimelineLayout(document: document, providers: providers, family: family, now: now, size: size)
        case .plans: PlansLayout(document: document, providers: providers, family: family, now: now, size: size)
        default: DetailsLayout(document: document, providers: providers, family: family, now: now, size: size)
        }
    }
}

extension GlanceDocument {
    /// What the widget gallery shows before the app has written any readings: two accounts and a
    /// reset tracker with its chances, calendar and rhythm, worded like the gallery (`WidgetText`).
    static var sample: GlanceDocument {
        let vietnamese = WidgetText.vietnamese
        let now = Date()
        let labels = GlanceLabels(
            title: "Quota Control",
            empty: vietnamese ? "Gắn sao chỉ số trong Quota Control để hiện ở đây." : "Star metrics in Quota Control to show them here.",
            updated: vietnamese ? "Cập nhật" : "Updated",
            resetsIn: vietnamese ? "Đặt lại sau" : "Resets in",
            resetting: vietnamese ? "Đang đặt lại…" : "Resetting…",
            open: vietnamese ? "Mở Quota Control" : "Open Quota Control",
            notRunning: WidgetText.notRunning,
            noData: vietnamese ? "Không có dữ liệu" : "No data",
            more: vietnamese ? "tài khoản khác" : "more",
            units: vietnamese
                ? GlanceUnits(day: " ngày", hour: " giờ", minute: " phút")
                : GlanceUnits(day: "d", hour: "h", minute: "m"),
            resetsOff: vietnamese
                ? "Bật tab Reset trong Quota Control để xem dự báo reset Codex."
                : "Turn on the Reset tab in Quota Control to see the Codex reset forecast.",
            upcoming: vietnamese ? "Sắp đặt lại" : "Coming back",
            upcomingEmpty: vietnamese ? "Chưa có hạn mức nào có giờ đặt lại." : "No limit has a reset time yet."
        )
        func metric(_ id: String, _ label: String, used: Double, hours: Double) -> GlanceMetric {
            let left = Int(((1 - used) * 100).rounded())
            return GlanceMetric(
                id: id,
                label: label,
                value: "\(left)%",
                headline: vietnamese ? "Còn \(left)%" : "\(left)% left",
                fraction: 1 - used,
                severity: used >= 0.8 ? .warning : .normal,
                resetsAt: now.addingTimeInterval(hours * 3600),
                detail: nil
            )
        }
        let session = vietnamese ? "Phiên 5h" : "5h Session"
        let weekly = vietnamese ? "Tuần" : "Weekly"
        let providers = [
            GlanceProvider(id: "claude", name: "Claude", account: nil, plan: "Max", notice: nil, brand: "claude", color: "#DE7356", mark: nil, metrics: [
                metric("claude.session", session, used: 0.42, hours: 2.2),
                metric("claude.weekly", weekly, used: 0.18, hours: 70),
            ]),
            GlanceProvider(id: "codex", name: "Codex", account: nil, plan: "Pro", notice: nil, brand: "codex", color: "#10A37F", mark: nil, metrics: [
                metric("codex.session", session, used: 0.83, hours: 1.1),
                metric("codex.weekly", weekly, used: 0.35, hours: 96),
            ]),
        ]
        return GlanceDocument(
            version: supportedVersion,
            generatedAt: now,
            locale: vietnamese ? "vi_VN" : "en_US",
            hour12: nil,
            labels: labels,
            providers: providers,
            island: GlanceIsland(enabled: true),
            widget: GlanceWidgetContent(providers: providers, shows: .all, empty: labels.empty),
            resets: sampleResets(now: now, vietnamese: vietnamese),
            alert: nil
        )
    }

    /// A plausible reset tracker for the gallery: a chance forecast rather than an announcement, so
    /// the preview never reads like real news.
    private static func sampleResets(now: Date, vietnamese: Bool) -> GlanceResets {
        var calendar = Calendar(identifier: .gregorian)
        calendar.locale = Locale(identifier: vietnamese ? "vi_VN" : "en_US")
        calendar.firstWeekday = 2
        let today = calendar.startOfDay(for: now)
        let weekday = (calendar.component(.weekday, from: today) + 5) % 7
        let firstMonday = calendar.date(byAdding: .day, value: -(weekday + 19 * 7), to: today) ?? today
        let pattern = Array("..r....r...r.....r.r..r....b..r...rr....r.....r.r...b..r....r..r.....r.r..r...r...r..b...r....r.r...r.....rr...r....b..r..r...r....r...r..r")
        let todayIndex = 19 * 7 + weekday
        let cells = String((0..<140).map { index -> Character in
            if index > todayIndex { return "-" }
            if index == todayIndex { return "." }
            return pattern[index % pattern.count]
        })
        var months: [GlanceResetMonth] = []
        var lastMonth = -1
        for week in 0..<20 {
            guard let date = calendar.date(byAdding: .day, value: week * 7, to: firstMonday) else { continue }
            let month = calendar.component(.month, from: date)
            if month != lastMonth {
                let symbol = vietnamese ? "Th\(month)" : calendar.shortMonthSymbols[month - 1]
                months.append(GlanceResetMonth(week: week, label: symbol))
                lastMonth = month
            }
        }
        let lastReset = now.addingTimeInterval(-1.7 * 86_400)
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: vietnamese ? "vi_VN" : "en_US")
        formatter.setLocalizedDateFormatFromTemplate("EEEdMHHmm")
        let weekdays = vietnamese ? ["T2", "T3", "T4", "T5", "T6", "T7", "CN"] : ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        return GlanceResets(
            title: vietnamese ? "Reset Codex" : "Codex Resets",
            source: vietnamese ? "Theo codex-resets.com" : "From codex-resets.com",
            brand: "codex",
            color: "#10A37F",
            latest: GlanceLatestReset(
                at: lastReset,
                kind: "regular",
                label: vietnamese ? "Lần gần nhất" : "Last reset",
                kindLabel: vietnamese ? "Reset thường" : "Regular reset",
                since: GlanceCountdown(at: lastReset, text: vietnamese ? "Đã {d} chưa có reset" : "{d} since the last reset", since: true),
                when: formatter.string(from: lastReset)
            ),
            forecastTitle: vietnamese ? "Khả năng có reset" : "Chance of a reset",
            forecast: [
                GlanceResetChance(days: 1, percent: 22, label: vietnamese ? "24 giờ tới" : "Next 24 hours"),
                GlanceResetChance(days: 3, percent: 52, label: vietnamese ? "3 ngày tới" : "Next 3 days"),
                GlanceResetChance(days: 7, percent: 82, label: vietnamese ? "7 ngày tới" : "Next 7 days"),
            ],
            forecastNote: vietnamese ? "Ước tính từ nhịp reset gần đây." : "Estimated from the recent rhythm of resets.",
            calendar: GlanceResetCalendar(
                title: vietnamese ? "20 tuần gần đây" : "Last 20 weeks",
                weeks: 20,
                cells: cells,
                today: todayIndex,
                weekdays: weekdays,
                months: months,
                legend: GlanceResetLegend(
                    regular: vietnamese ? "Reset thường" : "Regular",
                    banked: vietnamese ? "Lượt để dành" : "Banked",
                    today: vietnamese ? "Hôm nay" : "Today"
                )
            ),
            rhythm: GlanceResetRhythm(
                title: vietnamese ? "Nhịp reset" : "Reset rhythm",
                total: 54,
                weekdayTitle: vietnamese ? "Theo thứ" : "By weekday",
                weekdays: zip(weekdays, [4, 11, 9, 8, 6, 7, 9]).map { GlanceResetBucket(label: $0, count: $1) },
                hourTitle: vietnamese ? "Theo giờ trong ngày" : "By hour of day",
                hours: zip(["0–4", "4–8", "8–12", "12–16", "16–20", "20–24"], [12, 18, 13, 6, 1, 4]).map { GlanceResetBucket(label: $0, count: $1) }
            )
        )
    }
}
