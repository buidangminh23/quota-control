import SwiftUI
import WidgetKit

/// Limits of one account that come back at the same moment, listed as one row: models of one plan
/// usually share their reset time, and twelve identical rows would crowd out every other account.
struct UpcomingGroup: Identifiable {
    let provider: GlanceProvider
    let metrics: [GlanceMetric]
    let at: Date

    var id: String { "\(provider.id)|\(metrics.map(\.id).joined(separator: ","))" }

    /// `limits` (soonest first) gathered by account and reset moment, keeping that order.
    static func grouped(_ limits: [GlanceUpcomingLimit]) -> [UpcomingGroup] {
        var groups: [UpcomingGroup] = []
        for limit in limits {
            if let index = groups.firstIndex(where: { $0.provider.id == limit.provider.id && $0.at == limit.at }) {
                let group = groups[index]
                groups[index] = UpcomingGroup(provider: group.provider, metrics: group.metrics + [limit.metric], at: group.at)
            } else {
                groups.append(UpcomingGroup(provider: limit.provider, metrics: [limit.metric], at: limit.at))
            }
        }
        return groups
    }
}

enum UpcomingText {
    static func title(_ document: GlanceDocument) -> String {
        if !document.labels.upcoming.isEmpty { return document.labels.upcoming }
        return document.isVietnamese ? "Sắp đặt lại" : "Coming back"
    }

    static func empty(_ document: GlanceDocument) -> String {
        if !document.labels.upcomingEmpty.isEmpty { return document.labels.upcomingEmpty }
        return document.isVietnamese ? "Chưa có hạn mức nào có giờ đặt lại." : "No limit has a reset time yet."
    }
}
