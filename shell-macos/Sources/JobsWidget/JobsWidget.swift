import ShellNativeKit27
import SwiftUI
import WidgetKit

@main struct JobsWidgets: WidgetBundle {
    var body: some Widget {
        if #available(macOS 27.3, *) { JobStatus() }
    }
}

@available(macOS 27.3, *)
struct JobStatus: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: JobAttributes.self) { context in
            let status = JobView(context)
            HStack(spacing: 12) {
                status.symbol
                    .font(.title2)
                    .frame(width: 28)
                VStack(alignment: .leading, spacing: 4) {
                    status.title
                    status.detail
                }
            }
            .padding(16)
            .widgetURL(context.attributes.link)
        } dynamicIsland: { context in
            let status = JobView(context)
            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) { status.symbol.font(.title2) }
                DynamicIslandExpandedRegion(.center) { status.title }
                DynamicIslandExpandedRegion(.bottom) { status.detail }
            } compactLeading: {
                status.symbol
            } compactTrailing: {
                status.percent
            } minimal: {
                status.symbol
            }
            .widgetURL(context.attributes.link)
        }
    }
}

struct JobView {
    let kind: JobKind
    let content: JobContent
    let stale: Bool

    private var state: Text? {
        if stale { return Text("jobs.stale") }
        return content.state.map { Text(LocalizedStringKey("jobs.state." + $0)) }
    }

    private var share: Double? {
        guard state == nil, content.total > 0 else { return nil }
        return min(1, Double(content.done) / Double(content.total))
    }

    private var name: String {
        switch (content.state, kind) {
        case ("waiting_approval", _): "hand.raised.fill"
        case ("completed", _): "checkmark.circle"
        case ("failed", _): "xmark.circle"
        case (_, .coding): "chevron.left.forwardslash.chevron.right"
        case (_, .import): "square.and.arrow.down"
        case (_, .reindex): "arrow.triangle.2.circlepath"
        }
    }

    private var phase: String {
        let working = NSLocalizedString("jobs.phase.working", comment: "")
        return NSLocalizedString("jobs.phase." + content.phase, value: working, comment: "")
    }

    private var words: Text {
        if let state { return state }
        guard share != nil else { return Text(verbatim: phase) }
        let format = NSLocalizedString("jobs.progress", comment: "")
        return Text(verbatim: String(format: format, phase, content.done, content.total))
    }

    var symbol: some View {
        Image(systemName: name)
            .foregroundStyle(stale ? AnyShapeStyle(.secondary) : AnyShapeStyle(Color.accentColor))
            .accessibilityLabel(state ?? kind.title)
    }

    var title: some View {
        kind.title.font(.headline).frame(maxWidth: .infinity, alignment: .leading)
    }

    var detail: some View {
        VStack(alignment: .leading, spacing: 6) {
            words
                .font(.subheadline)
                .monospacedDigit()
                .foregroundStyle(.secondary)
                .lineLimit(1)
            if let share {
                ProgressView(value: share).tint(Color.accentColor)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder var percent: some View {
        if let share {
            Text(share, format: .percent.precision(.fractionLength(0))).monospacedDigit()
        }
    }
}

@available(macOS 27.3, *)
extension JobView {
    init(_ context: ActivityViewContext<JobAttributes>) {
        self.init(kind: context.attributes.kind, content: context.state, stale: context.isStale)
    }
}

extension JobKind {
    var title: Text { Text(LocalizedStringKey("jobs.kind." + rawValue)) }
}

extension JobContent {
    var state: String? {
        if waiting { return "waiting_approval" }
        if phase.isEmpty { return "running" }
        return ["completed", "failed"].contains(phase) ? phase : nil
    }
}
