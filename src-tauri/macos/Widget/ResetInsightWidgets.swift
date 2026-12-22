import SwiftUI
import WidgetKit

/// The reset-tracker widgets with a drawing of their own: the chance of a reset as a field of a
/// hundred dots, Codex against Claude month by month, the hours announcements land as a clock face,
/// and the latest announcement as a quote.

// MARK: Chance

/// A hundred dots for each tracker: the darkest are the chance of a reset within a day, then within
/// three, then within a week.
struct ChanceFieldLayout: View {
    let document: GlanceDocument
    let shown: [GlanceResetsShown]
    let family: WidgetFamily
    let now: Date
    let size: CGSize

    var body: some View {
        let trackers = shown.compactMap(\.resets).filter { !$0.forecast.isEmpty }
        if trackers.isEmpty {
            WidgetMessage(text: document.labels.noData, symbol: "circle.grid.3x3")
        } else if family == .systemSmall {
            small(trackers[0])
        } else {
            HStack(spacing: 20) {
                ForEach(trackers.indices, id: \.self) { index in
                    wide(trackers[index], alone: trackers.count == 1).frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    private func small(_ resets: GlanceResets) -> some View {
        let week = resets.forecast.max { $0.days < $1.days }!
        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: 5) {
                ProviderMark(mark: resets.mark)
                    .foregroundStyle(resets.markTint)
                    .frame(width: WidgetScale.mark, height: WidgetScale.mark)
                    .alignmentGuide(.firstTextBaseline) { $0[.bottom] - 2 }
                Text("\(week.percent)%")
                    .font(.glance(size: 20, weight: .bold))
                    .monospacedDigit()
                Text(week.label)
                    .font(.glance(size: WidgetScale.caption))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
            ChanceField(chances: resets.forecast, tint: resets.markTint)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func wide(_ resets: GlanceResets, alone: Bool) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            WidgetHeading(mark: resets.mark, markColor: resets.markTint, title: resets.title)
            HStack(spacing: 10) {
                ChanceField(chances: resets.forecast, tint: resets.markTint)
                    .aspectRatio(1, contentMode: .fit)
                    .frame(maxWidth: alone ? 110 : 82)
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(resets.forecast) { chance in
                        VStack(alignment: .leading, spacing: 0) {
                            Text("\(chance.percent)%")
                                .font(.glance(size: 14, weight: .bold))
                                .monospacedDigit()
                            Text(chance.label)
                                .font(.glance(size: WidgetScale.footnote))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .minimumScaleFactor(0.8)
                        }
                    }
                }
            }
            .frame(maxHeight: .infinity)
        }
    }
}

/// Ten rows of ten dots, filled from the bottom left.
struct ChanceField: View {
    let chances: [GlanceResetChance]
    let tint: Color

    var body: some View {
        let steps = chances.sorted { $0.days < $1.days }
        Canvas { context, canvas in
            let cell = min(canvas.width, canvas.height) / 10
            let origin = CGPoint(x: (canvas.width - cell * 10) / 2, y: (canvas.height - cell * 10) / 2)
            for index in 0..<100 {
                let row = 9 - index / 10
                let dot = CGRect(x: origin.x + CGFloat(index % 10) * cell, y: origin.y + CGFloat(row) * cell, width: cell, height: cell)
                    .insetBy(dx: cell * 0.14, dy: cell * 0.14)
                let step = steps.firstIndex { index < $0.percent }
                let color = step.map { tint.opacity([1, 0.62, 0.34][min($0, 2)]) } ?? Color.primary.opacity(0.09)
                context.fill(Path(ellipseIn: dot), with: .color(color))
            }
        }
        .accessibilityElement()
        .accessibilityLabel(steps.map { "\($0.label): \($0.percent)%" }.joined(separator: ", "))
    }
}

// MARK: Versus

/// Codex above the line, Claude below it, one pair of bars a month.
struct VersusLayout: View {
    let document: GlanceDocument
    let family: WidgetFamily
    let size: CGSize

    var body: some View {
        if let compare = document.claudeResets?.presentation?.compare ?? document.resets?.presentation?.compare, !compare.months.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 12) {
                    side(compare.heads.codex, total: family == .systemMedium ? compare.months.reduce(0) { $0 + $1.codex } : nil)
                    side(compare.heads.claude, total: family == .systemMedium ? compare.months.reduce(0) { $0 + $1.claude } : nil)
                    Spacer(minLength: 0)
                    Text(InsightText.pick(document, "\(compare.months.count) tháng", "\(compare.months.count) months"))
                        .font(.glance(size: WidgetScale.caption))
                        .foregroundStyle(.secondary)
                }
                chart(compare).frame(maxHeight: family == .systemMedium ? .infinity : 150)
                if family != .systemMedium {
                    Divider()
                    table(compare)
                }
            }
        } else {
            WidgetMessage(text: InsightText.pick(document, "Bật theo dõi cả Codex và Claude ở tab Reset để so sánh.", "Follow both Codex and Claude in the Reset tab to compare them."), symbol: "chart.bar.xaxis")
        }
    }

    private func side(_ column: GlanceResetCompare.Column, total: Int?) -> some View {
        HStack(spacing: 5) {
            ProviderMark(mark: column.mark).foregroundStyle(column.tint).frame(width: WidgetScale.mark, height: WidgetScale.mark)
            Text(column.name).font(.glance(size: WidgetScale.title, weight: .semibold))
            if let total {
                Text("\(total)").font(.glance(size: WidgetScale.title, weight: .bold)).monospacedDigit().foregroundStyle(.secondary)
            }
        }
        .fixedSize()
    }

    private func chart(_ compare: GlanceResetCompare) -> some View {
        let top = CGFloat(max(1, compare.months.map(\.codex).max() ?? 1))
        let bottom = CGFloat(max(1, compare.months.map(\.claude).max() ?? 1))
        return GeometryReader { proxy in
            let unit = max(proxy.size.height - 14 - 24, 1) / (top + bottom)
            HStack(spacing: 6) {
                ForEach(compare.months.indices, id: \.self) { index in
                    let month = compare.months[index]
                    VStack(spacing: 0) {
                        bar(month.codex, unit: unit, color: compare.heads.codex.tint, up: true)
                            .frame(height: top * unit + 12, alignment: .bottom)
                        Text(month.label)
                            .font(.glance(size: WidgetScale.footnote, weight: .medium))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .minimumScaleFactor(0.7)
                            .frame(height: 14)
                        bar(month.claude, unit: unit, color: compare.heads.claude.tint, up: false)
                            .frame(height: bottom * unit + 12, alignment: .top)
                    }
                    .frame(maxWidth: .infinity)
                    .accessibilityElement()
                    .accessibilityLabel(month.summary)
                }
            }
        }
    }

    @ViewBuilder
    private func bar(_ count: Int, unit: CGFloat, color: Color, up: Bool) -> some View {
        if count > 0 {
            let number = Text("\(count)").font(.glance(size: WidgetScale.footnote, weight: .semibold)).monospacedDigit().frame(height: 12)
            let shape = UnevenRoundedRectangle(
                topLeadingRadius: up ? 4 : 0, bottomLeadingRadius: up ? 0 : 4,
                bottomTrailingRadius: up ? 0 : 4, topTrailingRadius: up ? 4 : 0
            )
            .fill(color)
            .frame(maxWidth: 22)
            .frame(height: max(CGFloat(count) * unit, 3))
            VStack(spacing: 0) {
                if up { number; shape } else { shape; number }
            }
        } else {
            Color.clear.frame(height: 0)
        }
    }

    private func table(_ compare: GlanceResetCompare) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Spacer(minLength: 0)
                Text(compare.heads.codex.name).frame(width: 78, alignment: .trailing)
                Text(compare.heads.claude.name).frame(width: 78, alignment: .trailing)
            }
            .font(.glance(size: WidgetScale.caption, weight: .semibold))
            .foregroundStyle(.secondary)
            ForEach(compare.rows.prefix(5).indices, id: \.self) { index in
                let row = compare.rows[index]
                HStack(spacing: 8) {
                    Text(row.label).foregroundStyle(.secondary).lineLimit(1).minimumScaleFactor(0.85)
                    Spacer(minLength: 4)
                    Text(row.codex).fontWeight(.semibold).lineLimit(1).minimumScaleFactor(0.7).frame(width: 78, alignment: .trailing)
                    Text(row.claude).fontWeight(.semibold).lineLimit(1).minimumScaleFactor(0.7).frame(width: 78, alignment: .trailing)
                }
                .font(.glance(size: WidgetScale.label))
                .monospacedDigit()
                .frame(maxHeight: .infinity)
            }
        }
    }
}

// MARK: Rhythm

/// The hours announcements land, as the face of a 24-hour clock, and beside it the weekdays.
struct RhythmLayout: View {
    let document: GlanceDocument
    let shown: [GlanceResetsShown]
    let family: WidgetFamily
    let now: Date
    let size: CGSize

    var body: some View {
        if let resets = shown.compactMap(\.resets).first(where: { $0.rhythm != nil }), let rhythm = resets.rhythm {
            if family == .systemSmall {
                VStack(alignment: .leading, spacing: 4) {
                    WidgetHeading(mark: resets.mark, markColor: resets.markTint, title: InsightText.pick(document, "Giờ hay reset", "Reset hours"))
                    HourDial(hours: rhythm.hours, tint: resets.markTint, now: now)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            } else {
                HStack(spacing: 18) {
                    HourDial(hours: rhythm.hours, tint: resets.markTint, now: now)
                        .frame(width: size.height, height: size.height)
                    VStack(alignment: .leading, spacing: 6) {
                        WidgetHeading(mark: resets.mark, markColor: resets.markTint, title: rhythm.title)
                        weekdays(rhythm, tint: resets.markTint)
                    }
                }
            }
        } else {
            WidgetMessage(text: document.labels.noData, symbol: "clock")
        }
    }

    private func weekdays(_ rhythm: GlanceResetRhythm, tint: Color) -> some View {
        let most = CGFloat(max(1, rhythm.weekdays.map(\.count).max() ?? 1))
        return GeometryReader { proxy in
            HStack(alignment: .bottom, spacing: 5) {
                ForEach(rhythm.weekdays.indices, id: \.self) { index in
                    let bucket = rhythm.weekdays[index]
                    VStack(spacing: 2) {
                        Text("\(bucket.count)").font(.glance(size: WidgetScale.footnote, weight: .semibold)).monospacedDigit()
                        UnevenRoundedRectangle(topLeadingRadius: 4, topTrailingRadius: 4)
                            .fill(tint.opacity(CGFloat(bucket.count) == most ? 1 : 0.45))
                            .frame(height: max((proxy.size.height - 30) * CGFloat(bucket.count) / most, 2))
                        Text(bucket.label).font(.glance(size: WidgetScale.footnote)).foregroundStyle(.secondary).fixedSize()
                    }
                    .frame(maxWidth: .infinity)
                }
            }
            .frame(maxHeight: .infinity, alignment: .bottom)
        }
    }
}

/// A 24-hour face, midnight at the top: each petal reaches as far as its hours are busy, and the
/// hand points at the hour now.
struct HourDial: View {
    let hours: [GlanceResetBucket]
    let tint: Color
    let now: Date

    var body: some View {
        let most = max(1, hours.map(\.count).max() ?? 1)
        Canvas { context, canvas in
            let center = CGPoint(x: canvas.width / 2, y: canvas.height / 2)
            let outer = min(canvas.width, canvas.height) / 2 - 11
            let inner = outer * 0.24
            let step = 360 / Double(max(hours.count, 1))
            func wedge(_ index: Int, _ radius: CGFloat) -> Path {
                var path = Path()
                let from = Angle.degrees(Double(index) * step - 90 + 1.5), to = Angle.degrees(Double(index + 1) * step - 90 - 1.5)
                path.addArc(center: center, radius: radius, startAngle: from, endAngle: to, clockwise: false)
                path.addArc(center: center, radius: inner, startAngle: to, endAngle: from, clockwise: true)
                path.closeSubpath()
                return path
            }
            for index in hours.indices {
                context.fill(wedge(index, outer), with: .color(.primary.opacity(0.07)))
                let count = hours[index].count
                guard count > 0 else { continue }
                let reach = inner + (outer - inner) * CGFloat((Double(count) / Double(most)).squareRoot())
                context.fill(wedge(index, reach), with: .color(tint.opacity(count == most ? 1 : 0.55)))
            }
            for (hour, angle) in [(0, -90.0), (6, 0.0), (12, 90.0), (18, 180.0)] {
                let radians = angle * .pi / 180
                let point = CGPoint(x: center.x + cos(radians) * (outer + 7), y: center.y + sin(radians) * (outer + 6))
                context.draw(Text("\(hour)").font(.glance(size: 8.5, weight: .medium)).foregroundStyle(.secondary), at: point)
            }
            let parts = Calendar.current.dateComponents([.hour, .minute], from: now)
            let turn = (Double(parts.hour ?? 0) + Double(parts.minute ?? 0) / 60) / 24 * 2 * .pi - .pi / 2
            var hand = Path()
            hand.move(to: center)
            hand.addLine(to: CGPoint(x: center.x + cos(turn) * outer, y: center.y + sin(turn) * outer))
            context.stroke(hand, with: .color(.primary), style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
            context.fill(Path(ellipseIn: CGRect(x: center.x - 3, y: center.y - 3, width: 6, height: 6)), with: .color(.primary))
        }
        .accessibilityElement()
        .accessibilityLabel(hours.map { "\($0.label): \($0.count)" }.joined(separator: ", "))
    }
}

// MARK: News

/// The latest announcement in its author's own words.
struct NewsLayout: View {
    let document: GlanceDocument
    let shown: [GlanceResetsShown]
    let family: WidgetFamily
    let now: Date
    let size: CGSize

    var body: some View {
        let stories = shown.compactMap(\.resets)
            .filter { $0.presentation?.latest?.excerpt?.isEmpty == false }
            .sorted { $0.presentation!.latest!.at > $1.presentation!.latest!.at }
        if stories.isEmpty {
            WidgetMessage(text: document.labels.noData, symbol: "quote.bubble")
        } else {
            VStack(alignment: .leading, spacing: 12) {
                let visible = stories.prefix(family == .systemMedium ? 1 : 2)
                ForEach(visible.indices, id: \.self) { index in
                    if index > 0 { Divider() }
                    story(stories[index], lines: family == .systemMedium ? 4 : visible.count > 1 ? 6 : 14)
                }
            }
        }
    }

    /// A short announcement is set large, a long one small enough to read whole.
    private static func quoteSize(_ text: String) -> CGFloat {
        text.count < 70 ? 20 : text.count < 150 ? 15 : 12.5
    }

    private func story(_ resets: GlanceResets, lines: Int) -> some View {
        let presentation = resets.presentation!
        let latest = presentation.latest!
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if let author = latest.author {
                    GlanceResetAvatar(handle: author.handle, picture: presentation.avatar(for: author), size: 26)
                }
                VStack(alignment: .leading, spacing: 1) {
                    Text(latest.author?.handle ?? resets.title)
                        .font(.glance(size: WidgetScale.title, weight: .semibold))
                        .lineLimit(1)
                    Text(latest.meta)
                        .font(.glance(size: WidgetScale.caption))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                ProviderMark(mark: resets.mark).foregroundStyle(resets.markTint).frame(width: 18, height: 18)
            }
            Text(latest.excerpt ?? "")
                .font(.glance(size: Self.quoteSize(latest.excerpt ?? ""), weight: .medium))
                .foregroundStyle(Color.primary)
                .lineSpacing(2)
                .lineLimit(lines)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        }
    }
}
