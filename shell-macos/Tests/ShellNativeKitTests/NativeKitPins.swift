import Foundation
import Synchronization
import Testing

@testable import ShellNativeKit

private func call(_ op: String?, _ args: [CChar]?) -> (status: Int32, answer: [String: Any]) {
    var out: UnsafeMutablePointer<CChar>?
    let status = op.map { $0.withCString { smnCall($0, args, &out) } } ?? smnCall(nil, args, &out)
    defer { smnFree(out) }
    let text = out.map { String(cString: $0) } ?? "{}"
    return (status, (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any] ?? [:])
}

private func json(_ text: String) -> [CChar] { Array(text.utf8CString) }

private func object(_ fields: [String: Any]) throws -> [CChar] {
    json(String(decoding: try JSONSerialization.data(withJSONObject: fields), as: UTF8.self))
}

private func scratchFolder() throws -> URL {
    let folder = FileManager.default.temporaryDirectory
        .appendingPathComponent("smn-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    return folder
}

private func real(_ path: String?) -> String? {
    path.map { URL(fileURLWithPath: $0).resolvingSymlinksInPath().path }
}

@Suite(.serialized) struct NativeKitPins {
    @Test func an_unknown_operation_is_refused_by_name() {
        for op in ["activity.launch", "", "CAPABILITIES", nil] {
            let (status, answer) = call(op, json("{}"))
            #expect(status == 0)
            #expect(answer["ok"] as? Bool == false)
            #expect(answer["code"] as? String == "native_operation_unknown")
            #expect(answer["message"] is String)
        }
    }

    @Test func capabilities_answers_two_keys_and_no_other() throws {
        let answer = call("capabilities", json("{}")).answer
        #expect(answer["ok"] as? Bool == true)
        let value = try #require(answer["value"] as? [String: Any])
        #expect(Set(value.keys) == ["live_activities", "needs_macos_27_3"])
        #expect(value.values.allSatisfy { $0 is Bool })
        if value["needs_macos_27_3"] as? Bool == true { #expect(value["live_activities"] as? Bool == false) }
    }

    @Test func the_dock_badge_is_the_count_and_empty_for_none() throws {
        for (count, label) in [(0, ""), (1, "1"), (12, "12")] {
            let answer = call("dock.badge", try object(["count": count])).answer
            #expect((answer["value"] as? [String: Any])?["label"] as? String == label)
        }
        for wrong in [["count": -1], ["count": "3"], [:], ["count": 1, "text": "Plant the beans"]] as [[String: Any]] {
            #expect(call("dock.badge", try object(wrong)).answer["code"] as? String == "native_args_invalid")
        }
    }

    @Test func arguments_that_are_not_an_object_are_refused() {
        let wrong: [[CChar]?] = [
            nil, json(""), json("[]"), json("7"), json("{"), [CChar(bitPattern: 0xFF), 0],
            json("{\"a\":\"" + String(repeating: "x", count: 64 * 1024) + "\"}"),
        ]
        for args in wrong {
            #expect(call("capabilities", args).answer["code"] as? String == "native_args_invalid")
        }
    }

    @Test func a_thrown_error_comes_back_as_an_answer() {
        let cocoa = answered { throw CocoaError(.fileNoSuchFile) }
        #expect(cocoa["ok"] as? Bool == false)
        #expect(cocoa["code"] as? String == "NSCocoaErrorDomain.4")
        let named = answered { throw refusal("native_unavailable", "not here") }
        #expect(named["code"] as? String == "native_unavailable")
        #expect(named["message"] as? String == "not here")
    }

    @Test func work_that_never_answers_is_given_up_by_name() {
        let late = answered {
            try waited(.milliseconds(20), or: refusal("live_activities_unavailable", "late")) {
                try await Task.sleep(for: .seconds(30))
            }
            return [:]
        }
        #expect(late["code"] as? String == "live_activities_unavailable")
        #expect(answered { try waited(.seconds(5), or: refusal("late", "")) {}; return [:] }["ok"] as? Bool == true)
    }

    @Test func a_missing_out_pointer_is_a_status_and_never_a_write() {
        #expect("capabilities".withCString { smnCall($0, nil, nil) } == 1)
    }

    @Test func a_bookmark_resolves_to_the_folder_it_was_made_for() throws {
        let folder = try scratchFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let stored = call("bookmark.store", try object(["path": folder.path])).answer
        let bookmark = try #require((stored["value"] as? [String: Any])?["bookmark"] as? String)
        let resolved = try #require(
            call("bookmark.resolve", try object(["bookmark": bookmark])).answer["value"] as? [String: Any])
        #expect(real(resolved["path"] as? String) == real(folder.path))
        #expect(resolved["stale"] as? Bool == false)
    }

    @Test func access_starts_and_stops_by_grant_id() throws {
        let folder = try scratchFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let stored = call("bookmark.store", try object(["path": folder.path])).answer
        let bookmark = try #require((stored["value"] as? [String: Any])?["bookmark"] as? String)
        let id = UUID().uuidString.lowercased()
        let started = try #require(
            call("access.start", try object(["id": id, "bookmark": bookmark])).answer["value"] as? [String: Any])
        #expect(real(started["path"] as? String) == real(folder.path))
        #expect(started["started"] is Bool)
        let stopped = call("access.stop", try object(["id": id])).answer
        #expect(stopped["ok"] as? Bool == true)
        let again = try #require(call("access.stop", try object(["id": id])).answer["value"] as? [String: Any])
        #expect(again["stopped"] as? Bool == false)
    }

    @Test func read_only_grant_starts_access() throws {
        let folder = try scratchFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        func stored(_ more: [String: Any]) throws -> String {
            let answer = call("bookmark.store", try object(more.merging(["path": folder.path]) { $1 })).answer
            return try #require((answer["value"] as? [String: Any])?["bookmark"] as? String)
        }
        let reading = try stored(["readOnly": true])
        let changing = try stored(["readOnly": false])
        #expect(try stored([:]) == changing)
        #expect(try stored(["readOnly": true]) == reading)
        #expect(reading != changing)
        for bookmark in [reading, changing] {
            let id = UUID().uuidString.lowercased()
            let started = try #require(
                call("access.start", try object(["id": id, "bookmark": bookmark])).answer["value"] as? [String: Any])
            #expect(real(started["path"] as? String) == real(folder.path))
            #expect(started["started"] as? Bool == true)
            let given = call("access.give_back", try object(["path": folder.path])).answer
            #expect((given["value"] as? [String: Any])?["held"] as? Int == 1)
            let stopped = call("access.stop", try object(["id": id])).answer["value"] as? [String: Any]
            #expect(stopped?["stopped"] as? Bool == true)
        }
        let nothing = call("access.give_back", try object(["path": folder.path])).answer
        #expect((nothing["value"] as? [String: Any])?["held"] as? Int == 0)
    }

    @Test func the_panels_access_is_stopped_while_no_other_access_to_that_folder_runs() throws {
        let folder = try scratchFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let alias = folder.appendingPathExtension("alias")
        try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: folder)
        defer { try? FileManager.default.removeItem(at: alias) }
        let inside = folder.appendingPathComponent("inside", isDirectory: true)
        for (starts, left) in [(true, ["inside", "same"]), (false, ["inside"])] {
            var held = ["same": folder, "inside": inside]
            var told: [String] = []
            let count = giveBack(
                alias, &held, stop: { told.append("stop \($0.lastPathComponent)") },
                start: { told.append("start \($0.lastPathComponent)"); return starts })
            #expect(count == 1)
            #expect(
                told == [
                    "stop \(folder.lastPathComponent)", "stop \(alias.lastPathComponent)",
                    "start \(folder.lastPathComponent)",
                ])
            #expect(held.keys.sorted() == left)
        }
    }

    @Test func bookmark_arguments_are_refused_by_name() throws {
        let wrong: [(String, [String: Any])] = [
            ("access.give_back", [:]),
            ("access.give_back", ["path": "relative/folder"]),
            ("bookmark.store", ["path": "/", "readOnly": "yes"]),
            ("bookmark.store", [:]),
            ("bookmark.store", ["path": "relative/folder"]),
            ("bookmark.store", ["path": "/" + String(repeating: "a", count: 5_000)]),
            ("bookmark.resolve", [:]),
            ("bookmark.resolve", ["bookmark": "not base64 at all"]),
            ("bookmark.resolve", ["bookmark": String(repeating: "A", count: 40_000)]),
            ("access.start", ["bookmark": "AAAA"]),
            ("access.start", ["id": String(repeating: "a", count: 65), "bookmark": "AAAA"]),
            ("access.stop", [:]),
        ]
        for (op, args) in wrong {
            #expect(call(op, try object(args)).answer["code"] as? String == "native_args_invalid", "\(op) \(args.keys)")
        }
        let junk = call("bookmark.resolve", try object(["bookmark": "AAAAAAAA"])).answer
        #expect(junk["ok"] as? Bool == false)
        #expect(junk["code"] as? String != "native_args_invalid")
    }

    @Test func every_buffer_handed_out_is_given_back() throws {
        func alive() throws -> Int {
            try #require((call("anchor", json("{}")).answer["value"] as? [String: Any])?["alive"] as? Int)
        }
        #expect(try alive() == 0)
        var held: UnsafeMutablePointer<CChar>?
        #expect("nothing".withCString { smnCall($0, json("{}"), &held) } == 0)
        #expect(try alive() == 1)
        smnFree(held)
        smnFree(nil)
        for _ in 0..<1_000 { _ = call("nothing", json("{}")) }
        #expect(try alive() == 0)
    }
}

extension KernelPins {
    @Suite struct ForgottenSurfacePins {
        private func told(_ op: String, _ args: [String: Any] = [:]) throws {
            #expect(call(op, try object(args)).answer["ok"] as? Bool == true, "\(op)")
        }

        private func refusal() async throws -> String? {
            do {
                _ = try await Surface.ready(within: .milliseconds(30), every: .milliseconds(5))
                return nil
            } catch {
                return (error as? SurfaceRefusal)?.code
            }
        }

        @Test func a_forgotten_surface_refuses_every_call() async throws {
            defer { Surface.current.withLock { $0 = nil } }
            let kernel = try StubKernel.answering(
                ["/health": StubKernel.Answer(body: Data("{}".utf8))], text: "text-bearer")
            Surface.current.withLock { $0 = .success(kernel) }
            #expect(try await refusal() == nil)
            StubKernel.told.withLock { $0 = [] }

            try told("surface.forget")
            #expect(Surface.current.withLock { $0 == nil }, "nothing is kept to read back")
            #expect(try await refusal() == "surface_kernel_down")
            #expect(StubKernel.told.withLock { $0.isEmpty })
            try told("surface.forget")

            try told("surface.off")
            try told("surface.forget")
            #expect(try await refusal() == "surface_off", "what the person turned off stays off")

            let key = String(repeating: "0f", count: 32)
            try told("surface.configure", ["port": 8765, "bearer": "abc", "proof_keys": [key]])
            #expect(Surface.current.withLock { (try? $0?.get()) != nil }, "a start hands it over again")
        }
    }
}
