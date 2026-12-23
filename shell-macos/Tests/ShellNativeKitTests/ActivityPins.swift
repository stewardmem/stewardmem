#if !SHELL_NATIVE_KIT_STUB
import ActivityKit
import Foundation
import Synchronization
import Testing

@testable import ShellNativeKit
@testable import ShellNativeKit27

private let job = "3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53"
private let other = "7a1e0c44-0b2d-4c8e-8f35-9d6a5e3b1c20"

private final class Board: LiveSurface {
    let shown: Mutex<[String]>
    let acts = Mutex<[String]>([])

    init(_ shown: [String] = []) { self.shown = Mutex(shown) }

    var held: [String] { shown.withLock { $0 } }

    private func act(_ name: String) { acts.withLock { $0.append(name) } }

    func start(_ attributes: JobAttributes, _ content: JobContent) throws {
        act("start \(attributes.kind) \(content.done)/\(content.total)")
        shown.withLock { $0.append(attributes.id) }
    }

    func update(_ id: String, _ content: JobContent) async {
        act("update \(content.phase) \(content.done)/\(content.total) \(content.waiting)")
    }

    func end(_ ids: [String]) async {
        act("end \(ids.count)")
        shown.withLock { $0.removeAll(where: ids.contains) }
    }
}

private func fields(_ change: [String: Any] = [:]) -> [String: Any] {
    let told: [String: Any] = [
        "id": job, "kind": "import", "phase": "knowledge", "done": 12, "total": 40, "waiting": false,
    ]
    return told.merging(change) { _, new in new }
}

private func answer(_ op: String, _ args: [String: Any], _ board: Board) -> [String: Any] {
    answered {
        try performActivity(op, args, board) { work in
            try waited(.seconds(5), or: refusal("live_activities_unavailable", "late"), work)
        }
    }
}

private func value(_ answer: [String: Any]) -> [String: Any] { answer["value"] as? [String: Any] ?? [:] }

@Suite struct ActivityPins {
    @Test func the_content_reads_back_as_it_was_written() throws {
        let told = JobContent(phase: "knowledge", done: 12, total: 40, waiting: true)
        let json = try JSONEncoder().encode(told)
        #expect(try JSONDecoder().decode(JobContent.self, from: json) == told)
        let keys = try #require(try JSONSerialization.jsonObject(with: json) as? [String: Any]).keys
        #expect(Set(keys) == ["phase", "done", "total", "waiting"])
    }

    @Test func the_largest_activity_is_under_four_kilobytes() throws {
        let content = JobContent(phase: String(repeating: "a", count: 64), done: .max, total: .max, waiting: true)
        let sizes = [try JSONEncoder().encode(content), try JSONEncoder().encode(JobAttributes(id: job, kind: .reindex))]
        #expect(sizes.map(\.count).reduce(0, +) < 4 * 1024)
    }

    @Test func a_job_starts_moves_and_ends() {
        let board = Board()
        #expect(answer("activity.start", fields(), board)["ok"] as? Bool == true)
        #expect(value(answer("activity.list", [:], board))["ids"] as? [String] == [job])
        var moved = fields(["phase": "review", "done": 40, "waiting": true])
        moved["kind"] = nil
        #expect(value(answer("activity.update", moved, board))["updated"] as? Bool == true)
        #expect(value(answer("activity.end", ["id": job], board))["ended"] as? Int == 1)
        #expect(board.acts.withLock { $0 } == ["start import 12/40", "update review 40/40 true", "end 1"])
        #expect(value(answer("activity.update", moved, board))["updated"] as? Bool == false)
        #expect(value(answer("activity.end", ["id": job], board))["ended"] as? Int == 0)
        #expect(value(answer("activity.end_all", [:], board))["ended"] as? Int == 0)
        #expect(board.acts.withLock { $0.count } == 3)
    }

    @Test func end_ends_one_and_end_all_ends_the_rest() {
        let board = Board([job, other, other])
        #expect(value(answer("activity.end", ["id": job], board))["ended"] as? Int == 1)
        #expect(board.held == [other, other])
        #expect(value(answer("activity.end_all", [:], board))["ended"] as? Int == 2)
        #expect(board.held.isEmpty)
    }

    @Test func words_that_are_not_on_the_list_never_reach_the_menu_bar() {
        let board = Board([job])
        let words = "Plant the beans in May."
        let wrong: [[String: Any]] = [
            ["title": words], ["message": words], ["phase": words], ["phase": String(repeating: "a", count: 65)],
            ["phase": NSNull()], ["kind": "mirror"], ["kind": words], ["id": "42"], ["id": job.uppercased()],
            ["id": "../settings/general"], ["done": -1], ["total": -1], ["done": "12"], ["waiting": "yes"],
        ]
        for change in wrong {
            let told = answer("activity.start", fields(change), board)
            #expect(told["code"] as? String == "native_args_invalid", "\(change)")
        }
        for (op, args) in [
            ("activity.start", [:]), ("activity.update", fields()), ("activity.update", ["id": job]),
            ("activity.end", [:]), ("activity.end", ["id": "42"]), ("activity.end", ["id": job, "message": words]),
            ("activity.end_all", ["id": job]), ("activity.list", ["message": words]),
        ] as [(String, [String: Any])] {
            #expect(answer(op, args, board)["code"] as? String == "native_args_invalid", "\(op) \(args.keys)")
        }
        #expect(board.acts.withLock { $0.isEmpty })
    }

    @Test func a_click_carries_the_id_of_the_job_and_nothing_else() {
        #expect(JobAttributes(id: job, kind: .coding).link?.absoluteString == "stewardmem://job/\(job)")
    }

    @available(macOS 27.3, *)
    @Test func a_person_who_switched_them_off_has_a_name_of_their_own() {
        let off = named(ActivityAuthorizationError.denied)
        #expect(off.domain == "live_activities_off")
        for (error, name) in [
            (ActivityAuthorizationError.visibility, "visibility"), (.unentitled, "unentitled"),
            (.unsupportedTarget, "unsupportedTarget"), (.globalMaximumExceeded, "globalMaximumExceeded"),
        ] {
            let told = answered { throw named(error) }
            #expect(told["code"] as? String == "live_activities_unavailable")
            #expect(told["message"] as? String == name)
        }
        #expect(named(CocoaError(.fileNoSuchFile)).domain == "live_activities_unavailable")
    }
}
#endif
