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
            HStack(spacing: 12) {
                JobSymbol(kind: context.attributes.kind, waiting: context.state.waiting)
                    .font(.title2)
                    .frame(width: 28)
                VStack(alignment: .leading, spacing: 4) {
                    JobTitle(kind: context.attributes.kind)
                    JobDetail(content: context.state)
                }
            }
            .padding(16)
            .widgetURL(context.attributes.link)
        } dynamicIsland: { context in
            DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    JobSymbol(kind: context.attributes.kind, waiting: context.state.waiting).font(.title2)
                }
                DynamicIslandExpandedRegion(.center) { JobTitle(kind: context.attributes.kind) }
                DynamicIslandExpandedRegion(.bottom) { JobDetail(content: context.state) }
            } compactLeading: {
                JobSymbol(kind: context.attributes.kind, waiting: context.state.waiting)
            } compactTrailing: {
                JobShare(content: context.state)
            } minimal: {
                JobSymbol(kind: context.attributes.kind, waiting: context.state.waiting)
            }
            .widgetURL(context.attributes.link)
        }
    }
}

struct JobSymbol: View {
    let kind: JobKind
    let waiting: Bool

    private var name: String {
        if waiting { return "hand.raised.fill" }
        return switch kind {
        case .coding: "chevron.left.forwardslash.chevron.right"
        case .import: "square.and.arrow.down"
        case .reindex: "arrow.triangle.2.circlepath"
        }
    }

    var body: some View {
        Image(systemName: name)
            .foregroundStyle(Color.accentColor)
            .accessibilityLabel(waiting ? Text("jobs.state.waiting_approval") : kind.title)
    }
}

struct JobTitle: View {
    let kind: JobKind

    var body: some View {
        kind.title.font(.headline).frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct JobDetail: View {
    let content: JobContent

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            detail
                .font(.subheadline)
                .monospacedDigit()
                .foregroundStyle(.secondary)
                .lineLimit(1)
            if let share = content.share {
                ProgressView(value: share).tint(Color.accentColor)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var detail: Text {
        if content.waiting { return Text("jobs.state.waiting_approval") }
        if content.share == nil { return Text(verbatim: content.phase) }
        let format = NSLocalizedString("jobs.progress", comment: "")
        return Text(verbatim: String(format: format, content.phase, content.done, content.total))
    }
}

struct JobShare: View {
    let content: JobContent

    var body: some View {
        if let share = content.share {
            Text(share, format: .percent.precision(.fractionLength(0))).monospacedDigit()
        }
    }
}

extension JobKind {
    var title: Text { Text(LocalizedStringKey("jobs.kind." + rawValue)) }
}

extension JobContent {
    var share: Double? {
        waiting || total == 0 ? nil : min(1, Double(done) / Double(total))
    }
}
