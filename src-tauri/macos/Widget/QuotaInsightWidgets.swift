import SwiftUI
import WidgetKit

/// The limit widgets that each answer one question with a drawing of its own: how full the tightest
/// limit is, when the next one comes back, which account to use now, whether an account is burning
/// faster than its window, where the week's resets fall, and when each plan renews.
struct InsightLimit: Identifiable {
    let provider: GlanceProvider
    let metric: GlanceMetric

    var id: String { "\(provider.id)|\(metric.id)" }

    /// Every reading of `providers` with a share, in the document's order.
    static func all(_ providers: [GlanceProvider]) -> [InsightLimit] {
        providers.flatMap { provider in
            provider.metrics.filter { $0.fraction != nil }.map { InsightLimit(provider: provider, metric: $0) }
        }
    }

    /// The share of the limit still free, whichever way Settings words the readings.
    func left(_ document: GlanceDocument) -> Double {
        let fraction = min(max(metric.fraction ?? 0, 0), 1)
        return document.displayMode == "used" ? 1 - fraction : fraction
    }

    /// The share of the limit's window already gone at `now`, when its length is known.
    func elapsed(now: Date) -> Double? {
        guard let period = metric.pace?.period, period > 0, let at = metric.resetsAt else { return nil }
        return min(max(1 - at.timeIntervalSince(now) / (period / 1000), 0), 1)
    }
}

enum InsightText {
    static func pick(_ document: GlanceDocument, _ vietnamese: String, _ english: String) -> String {
        document.isVietnamese ? vietnamese : english
    }

    static func percent(_ fraction: Double) -> String { "\(Int((fraction * 100).rounded()))%" }

    /// What tells `provider` from the others of its brand: its plan, or its account while another
    /// shares that plan too; `nil` for a brand's only account.
    static func qualifier(_ provider: GlanceProvider, among providers: [GlanceProvider]) -> String? {
        let twins = providers.filter { $0.name == provider.name && $0.id != provider.id }
        guard !twins.isEmpty else { return provider.plan }
        if let plan = provider.plan, !twins.contains(where: { $0.plan == plan }) { return plan }
        return provider.account?.split(separator: "@").first.map(String.init) ?? provider.plan
    }
}

/// An account's mark and name over what tells it from its twins.
struct InsightAccount: View {
    let provider: GlanceProvider
    let among: [GlanceProvider]
    var stacked = false
    /// The limit read on the same line, after what tells the account apart.
    var limit: String? = nil

    var body: some View {
        let parts = [InsightText.qualifier(provider, among: among), limit].compactMap { $0 }
        let qualifier = parts.isEmpty ? nil : parts.joined(separator: " · ")
        HStack(spacing: 5) {
            ProviderMarkView(provider: provider)
                .frame(width: stacked ? 18 : WidgetScale.mark, height: stacked ? 18 : WidgetScale.mark)
            if stacked {
                VStack(alignment: .leading, spacing: 0) {
                    name
                    if let qualifier { detail(qualifier) }
                }
            } else {
                name
                if let qualifier { detail(qualifier) }
            }
        }
    }

    private var name: some View {
        Text(provider.name)
            .font(.glance(size: WidgetScale.title, weight: .semibold))
            .lineLimit(1)
            .fixedSize()
    }

    private func detail(_ text: String) -> some View {
        Text(text)
            .font(.glance(size: WidgetScale.caption))
            .foregroundStyle(.secondary)
            .lineLimit(1)
            .truncationMode(.tail)
    }
}

/// The name of a widget that reads several accounts, over its drawing.
struct InsightTitle: View {
    let text: String
    var note: String? = nil

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(text)
                .font(.glance(size: WidgetScale.title, weight: .semibold))
                .lineLimit(1)
                .layoutPriority(1)
            Spacer(minLength: 0)
            if let note {
                Text(note)
                    .font(.glance(size: WidgetScale.caption))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        }
    }
}

// MARK: Gauge

/// The tightest limit as a dial, like a fuel gauge.
struct GaugeLayout: View {
    let document: GlanceDocument
    let providers: [GlanceProvider]
    let now: Date
    let size: CGSize
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        if let limit = InsightLimit.all(providers).min(by: { $0.left(document) < $1.left(document) }) {
            let left = limit.left(document)
            VStack(alignment: .leading, spacing: 4) {
                InsightAccount(provider: limit.provider, among: providers)
                ZStack {
                    dial(left, severity: limit.metric.severity)
                    VStack(spacing: 0) {
                        Text(limit.metric.value)
                            .font(.glance(size: WidgetScale.hero, weight: .bold))
                            .monospacedDigit()
                            .minimumScaleFactor(0.6)
                            .lineLimit(1)
                        Text(limit.metric.label)
                            .font(.glance(size: WidgetScale.caption, weight: .medium))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 20)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                if let at = limit.metric.resetsAt, at > now {
                    Text(GlanceFormat.countdown(to: at, from: now, units: document.labels.units))
                        .font(.glance(size: WidgetScale.caption, weight: .medium))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity)
                }
            }
        } else {
            WidgetMessage(text: document.labels.noData)
        }
    }

    private static let sweep = 0.7

    private func dial(_ left: Double, severity: GlanceSeverity) -> some View {
        let style = StrokeStyle(lineWidth: 9, lineCap: .round)
        return ZStack {
            Circle().trim(from: 0, to: Self.sweep).stroke(Color.primary.opacity(0.1), style: style)
            Circle().trim(from: 0, to: Self.sweep * max(left, 0.005))
                .stroke(GlancePalette.fill(severity, onDark: colorScheme == .dark), style: style)
        }
        .rotationEffect(.degrees(90 + (1 - Self.sweep) * 180))
        .padding(5)
        .aspectRatio(1, contentMode: .fit)
    }
}

// MARK: Departures

/// The next limits to come back as a departure board: the time left in large figures.
struct CountdownLayout: View {
    let document: GlanceDocument
    let providers: [GlanceProvider]
    let family: WidgetFamily
    let now: Date
    let size: CGSize

    var body: some View {
        let groups = UpcomingGroup.grouped(GlanceUpcomingLimit.list(providers, now: now))
        if let first = groups.first {
            if family == .systemSmall {
                VStack(alignment: .leading, spacing: 0) {
                    InsightAccount(provider: first.provider, among: providers)
                    Spacer(minLength: 4)
                    figures(first.at, size: 34)
                    Spacer(minLength: 4)
                    caption(first)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                VStack(alignment: .leading, spacing: 8) {
                    InsightTitle(text: UpcomingText.title(document))
                    ForEach(groups.prefix(3)) { group in
                        HStack(spacing: 8) {
                            VStack(alignment: .leading, spacing: 1) {
                                InsightAccount(provider: group.provider, among: providers)
                                Text(labels(group))
                                    .font(.glance(size: WidgetScale.caption))
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                            Spacer(minLength: 0)
                            VStack(alignment: .trailing, spacing: 1) {
                                figures(group.at, size: 17).fixedSize()
                                Text(ResetClock.text(group.at, now: now, document: document))
                                    .font(.glance(size: WidgetScale.caption))
                                    .monospacedDigit()
                                    .foregroundStyle(.secondary)
                                    .fixedSize()
                            }
                        }
                        .frame(maxHeight: .infinity)
                    }
                }
            }
        } else {
            WidgetMessage(text: UpcomingText.empty(document), symbol: "clock")
        }
    }

    private func labels(_ group: UpcomingGroup) -> String { group.metrics.map(\.label).joined(separator: ", ") }

    private func caption(_ group: UpcomingGroup) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(labels(group))
                .font(.glance(size: WidgetScale.label, weight: .medium))
                .lineLimit(1)
            Text(ResetClock.text(group.at, now: now, document: document))
                .font(.glance(size: WidgetScale.caption))
                .monospacedDigit()
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
    }

    /// The two largest units of the time left, the figures large and their units small.
    private func figures(_ at: Date, size: CGFloat) -> some View {
        let minutes = max(1, Int((at.timeIntervalSince(now) / 60).rounded(.up)))
        let units = document.labels.units
        let parts: [(Int, String)] = minutes >= 1440
            ? [(minutes / 1440, units.day), (minutes % 1440 / 60, units.hour)]
            : minutes >= 60 ? [(minutes / 60, units.hour), (minutes % 60, units.minute)] : [(minutes, units.minute)]
        return HStack(alignment: .firstTextBaseline, spacing: size > 20 ? 6 : 5) {
            ForEach(parts.indices, id: \.self) { index in
                HStack(alignment: .firstTextBaseline, spacing: 2) {
                    Text("\(parts[index].0)")
                        .font(.glance(size: size, weight: .bold))
                        .monospacedDigit()
                    Text(parts[index].1.trimmingCharacters(in: .whitespaces))
                        .font(.glance(size: max(size * 0.32, WidgetScale.caption), weight: .medium))
                        .foregroundStyle(.secondary)
                }
            }
        }
        .lineLimit(1)
        .minimumScaleFactor(0.6)
    }
}

// MARK: Best account

/// Which account to work with now: the one whose tightest limit has the most left, the others
/// ranked beside it.
struct BestAccountLayout: View {
    let document: GlanceDocument
    let providers: [GlanceProvider]
    let family: WidgetFamily
    let now: Date
    let size: CGSize
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let ranked = Self.ranked(providers, document: document)
        if let best = ranked.first {
            if family == .systemSmall {
                hero(best)
            } else {
                HStack(spacing: 16) {
                    hero(best).frame(width: 118)
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(ranked.dropFirst().prefix(3).enumerated()), id: \.element.id) { index, limit in
                            row(limit, place: index + 2).frame(maxHeight: .infinity)
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
            }
        } else {
            WidgetMessage(text: document.labels.noData)
        }
    }

    /// Each account's tightest limit, the roomiest account first.
    static func ranked(_ providers: [GlanceProvider], document: GlanceDocument) -> [InsightLimit] {
        providers
            .compactMap { provider in InsightLimit.all([provider]).min { $0.left(document) < $1.left(document) } }
            .sorted { $0.left(document) > $1.left(document) }
    }

    private func hero(_ limit: InsightLimit) -> some View {
        let left = limit.left(document)
        let title = left > 0
            ? InsightText.pick(document, "Nên dùng", "Use now")
            : InsightText.pick(document, "Đã hết cả", "All used up")
        return VStack(alignment: .leading, spacing: 0) {
            Text(title)
                .font(.glance(size: WidgetScale.caption, weight: .semibold))
                .foregroundStyle(.secondary)
            Spacer(minLength: 4)
            ProviderMarkView(provider: limit.provider).frame(width: 34, height: 34)
            Spacer(minLength: 6)
            Text(limit.provider.name)
                .font(.glance(size: 17, weight: .bold))
                .lineLimit(1)
            if let qualifier = InsightText.qualifier(limit.provider, among: providers) {
                Text(qualifier)
                    .font(.glance(size: WidgetScale.label))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 4)
            Text("\(limit.metric.label) · \(limit.metric.headline)")
                .font(.glance(size: WidgetScale.label, weight: .medium))
                .lineLimit(1)
                .minimumScaleFactor(0.8)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func row(_ limit: InsightLimit, place: Int) -> some View {
        HStack(spacing: 8) {
            Text("\(place)")
                .font(.glance(size: WidgetScale.value, weight: .semibold))
                .monospacedDigit()
                .foregroundStyle(.secondary)
                .frame(width: 10)
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    InsightAccount(provider: limit.provider, among: providers)
                    Spacer(minLength: 0)
                    Text(limit.metric.value)
                        .font(.glance(size: WidgetScale.value, weight: .semibold))
                        .monospacedDigit()
                        .fixedSize()
                }
                GlanceMeter(fraction: limit.metric.fraction ?? 0, severity: limit.metric.severity, onDark: colorScheme == .dark, height: 4)
            }
        }
    }
}

// MARK: Pace

/// Use against time: for each limit with a window, how much is used beside how much of the window
/// has gone by. A dot ahead of the line burns faster than the window lasts.
struct PaceLayout: View {
    let document: GlanceDocument
    let providers: [GlanceProvider]
    let family: WidgetFamily
    let now: Date
    let size: CGSize
    @Environment(\.colorScheme) private var colorScheme

    private struct Row: Identifiable {
        let limit: InsightLimit
        let used: Double
        let elapsed: Double
        var id: String { limit.id }
        var ahead: Double { used - elapsed }
    }

    var body: some View {
        let rows = InsightLimit.all(providers).compactMap { limit -> Row? in
            limit.elapsed(now: now).map { Row(limit: limit, used: 1 - limit.left(document), elapsed: $0) }
        }.sorted { $0.ahead > $1.ahead }
        if rows.isEmpty {
            WidgetMessage(text: document.labels.noData)
        } else {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 10) {
                    Text(InsightText.pick(document, "Nhịp dùng", "Pace"))
                        .font(.glance(size: WidgetScale.title, weight: .semibold))
                    Spacer(minLength: 0)
                    legend(Circle().fill(Color.secondary).frame(width: 7, height: 7), InsightText.pick(document, "Đã dùng", "Used"))
                    legend(Capsule().fill(Color.primary).frame(width: 2, height: 9), InsightText.pick(document, "Thời gian đã qua", "Time gone"))
                }
                ForEach(rows.prefix(family == .systemMedium ? 3 : 7)) { row in
                    line(row).frame(maxHeight: family == .systemMedium ? .infinity : 60)
                }
                if family != .systemMedium { Spacer(minLength: 0) }
            }
        }
    }

    private func legend(_ symbol: some View, _ text: String) -> some View {
        HStack(spacing: 4) {
            symbol
            Text(text).font(.glance(size: WidgetScale.caption)).foregroundStyle(.secondary)
        }
        .fixedSize()
    }

    private func line(_ row: Row) -> some View {
        let color = row.ahead > 0.02 ? GlancePalette.fill(row.ahead > 0.15 ? .critical : .warning, onDark: colorScheme == .dark)
            : GlancePalette.fill(.normal, onDark: colorScheme == .dark)
        let points = Int((abs(row.ahead) * 100).rounded())
        let verdict = points <= 2
            ? InsightText.pick(document, "Vừa nhịp", "On pace")
            : row.ahead > 0 ? InsightText.pick(document, "Nhanh hơn \(points)%", "\(points)% ahead")
            : InsightText.pick(document, "Dư \(points)%", "\(points)% spare")
        return VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 5) {
                InsightAccount(provider: row.limit.provider, among: providers, limit: row.limit.metric.label)
                Spacer(minLength: 4)
                Text(verdict)
                    .font(.glance(size: WidgetScale.label, weight: .semibold))
                    .monospacedDigit()
                    .fixedSize()
            }
            GeometryReader { proxy in
                let span = proxy.size.width - 9
                let used = 4.5 + span * row.used
                let time = 4.5 + span * row.elapsed
                ZStack(alignment: .leading) {
                    Capsule().fill(Color.primary.opacity(0.1)).frame(height: 3)
                    Capsule().fill(color.opacity(0.45)).frame(width: abs(used - time), height: 3).offset(x: min(used, time))
                    Capsule().fill(Color.primary).frame(width: 2, height: 11).offset(x: time - 1)
                    Circle().fill(color).frame(width: 9, height: 9).offset(x: used - 4.5)
                }
                .frame(maxHeight: .infinity)
            }
            .frame(height: 11)
        }
    }
}

// MARK: Timeline

/// The coming days as a line for each account, a dot where its limits come back.
struct TimelineLayout: View {
    let document: GlanceDocument
    let providers: [GlanceProvider]
    let family: WidgetFamily
    let now: Date
    let size: CGSize

    private static let nameWidth: CGFloat = 92

    var body: some View {
        let groups = UpcomingGroup.grouped(GlanceUpcomingLimit.list(providers, now: now))
        let shown = providers.filter { provider in groups.contains { $0.provider.id == provider.id } }
        let lanes = Array(shown.prefix(family == .systemMedium ? 4 : 8))
        if lanes.isEmpty {
            WidgetMessage(text: UpcomingText.empty(document), symbol: "clock")
        } else {
            let calendar = Calendar.current
            let start = calendar.startOfDay(for: now)
            let last = groups.map(\.at).max() ?? now
            let days = min(max((calendar.dateComponents([.day], from: start, to: last).day ?? 0) + 1, 2), 8)
            let width = size.width - Self.nameWidth
            let day = width / CGFloat(days)
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 0) {
                    Text(InsightText.pick(document, "Lịch hồi", "Timeline"))
                        .font(.glance(size: WidgetScale.title, weight: .semibold))
                        .frame(width: Self.nameWidth, alignment: .leading)
                    ForEach(0..<days, id: \.self) { index in
                        Text(name(calendar.date(byAdding: .day, value: index, to: start) ?? start, today: index == 0))
                            .font(.glance(size: WidgetScale.caption, weight: index == 0 ? .semibold : .regular))
                            .foregroundStyle(index == 0 ? Color.primary : Color.secondary)
                            .lineLimit(1)
                            .minimumScaleFactor(0.7)
                            .frame(width: day)
                    }
                }
                ZStack(alignment: .topLeading) {
                    HStack(spacing: 0) {
                        ForEach(0..<days, id: \.self) { index in
                            Rectangle().fill(Color.primary.opacity(index % 2 == 0 ? 0.045 : 0)).frame(width: day)
                        }
                    }
                    .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .offset(x: Self.nameWidth)
                    VStack(spacing: 0) {
                        ForEach(lanes) { provider in
                            lane(provider, groups: groups.filter { $0.provider.id == provider.id }, start: start, day: day, width: width)
                                .frame(maxHeight: .infinity)
                        }
                    }
                    Rectangle()
                        .fill(Color.primary.opacity(0.55))
                        .frame(width: 1)
                        .offset(x: Self.nameWidth + position(now, start: start, day: day))
                }
            }
        }
    }

    private func position(_ date: Date, start: Date, day: CGFloat) -> CGFloat {
        CGFloat(date.timeIntervalSince(start) / 86_400) * day
    }

    private func name(_ date: Date, today: Bool) -> String {
        if today { return InsightText.pick(document, "Nay", "Today") }
        return GlanceDays.format(date, pattern: "EEEEEE", locale: document.resolvedLocale, calendar: .current)
    }

    private func lane(_ provider: GlanceProvider, groups: [UpcomingGroup], start: Date, day: CGFloat, width: CGFloat) -> some View {
        HStack(spacing: 0) {
            InsightAccount(provider: provider, among: providers, stacked: true)
                .padding(.trailing, 6)
                .frame(width: Self.nameWidth, alignment: .leading)
            ZStack(alignment: .leading) {
                Capsule().fill(Color.primary.opacity(0.12)).frame(height: 2)
                ForEach(groups) { group in
                    TimelineStop(group: group, document: document, now: now, x: position(group.at, start: start, day: day), width: width, labeled: family != .systemMedium)
                }
            }
            .frame(width: width)
        }
    }
}

/// One stop of a timeline: a dot in the account's color, its clock time above and, with room, its
/// limits below, kept inside the lane at both ends.
private struct TimelineStop: View {
    let group: UpcomingGroup
    let document: GlanceDocument
    let now: Date
    let x: CGFloat
    let width: CGFloat
    let labeled: Bool
    @Environment(\.colorScheme) private var colorScheme

    /// The clock time as the document's reset times write it.
    private var clock: String {
        guard let days = document.labels.days else { return GlanceFormat.time(group.at, locale: document.resolvedLocale, hour12: document.hour12) }
        return GlanceDays.format(group.at, pattern: days.time, locale: document.resolvedLocale, calendar: .current)
    }

    var body: some View {
        let trailing = x > width / 2
        Circle()
            .fill(group.provider.markColor(in: colorScheme))
            .frame(width: 9, height: 9)
            .overlay(alignment: trailing ? .trailing : .leading) {
                Text(clock)
                    .font(.glance(size: WidgetScale.footnote, weight: .semibold))
                    .monospacedDigit()
                    .fixedSize()
                    .offset(x: trailing ? -13 : 13, y: labeled ? -8 : -7)
            }
            .overlay(alignment: trailing ? .trailing : .leading) {
                if labeled {
                    Text(group.metrics.map(\.label).joined(separator: ", "))
                        .font(.glance(size: WidgetScale.footnote))
                        .foregroundStyle(.secondary)
                        .fixedSize()
                        .offset(x: trailing ? -13 : 13, y: 8)
                }
            }
            .offset(x: min(max(x - 4.5, 0), width - 9))
    }
}

// MARK: Plans

/// When each plan's paid period ends, as pages of a tear-off calendar.
struct PlansLayout: View {
    let document: GlanceDocument
    let providers: [GlanceProvider]
    let family: WidgetFamily
    let now: Date
    let size: CGSize

    var body: some View {
        let dated = providers.filter { $0.term != nil }.sorted { $0.term!.endsAt < $1.term!.endsAt }
        if dated.isEmpty {
            WidgetMessage(text: InsightText.pick(document, "Chưa biết ngày hết kỳ của gói nào.", "No plan's end date is known yet."), symbol: "calendar")
        } else if family == .systemSmall {
            page(dated[0], big: true)
        } else {
            VStack(alignment: .leading, spacing: 8) {
                InsightTitle(text: InsightText.pick(document, "Gói sắp hết kỳ", "Plan renewals"))
                HStack(spacing: 10) {
                    ForEach(dated.prefix(4)) { page($0, big: false).frame(maxWidth: .infinity) }
                }
            }
        }
    }

    private func page(_ provider: GlanceProvider, big: Bool) -> some View {
        let term = provider.term!
        let words = document.labels.planTerm
        let lines = words.flatMap { term.lines(now: now, words: $0) }
        let locale = document.resolvedLocale
        let month = GlanceDays.format(term.endsAt, pattern: document.isVietnamese ? "'Tháng' M" : "MMMM", locale: locale, calendar: .current)
        let number = GlanceDays.format(term.endsAt, pattern: "d", locale: locale, calendar: .current)
        return VStack(spacing: big ? 8 : 6) {
            VStack(spacing: 0) {
                Text(month)
                    .font(.glance(size: big ? WidgetScale.title : WidgetScale.caption, weight: .bold))
                    .foregroundStyle(.white)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, big ? 4 : 2)
                    .background(lines?.soon == true ? Color(red: 0.86, green: 0.2, blue: 0.18) : Color(red: 0.29, green: 0.32, blue: 0.38))
                Text(number)
                    .font(.glance(size: big ? 40 : 26, weight: .bold))
                    .monospacedDigit()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .background(Color.primary.opacity(0.06))
            .clipShape(RoundedRectangle(cornerRadius: big ? 12 : 9, style: .continuous))
            VStack(spacing: 1) {
                HStack(spacing: 4) {
                    ProviderMarkView(provider: provider).frame(width: 11, height: 11)
                    Text(InsightText.qualifier(provider, among: providers) ?? provider.name)
                        .font(.glance(size: big ? WidgetScale.title : WidgetScale.caption, weight: .semibold))
                        .lineLimit(1)
                }
                Text(lines?.left ?? term.on)
                    .font(.glance(size: WidgetScale.caption))
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
        }
    }
}
