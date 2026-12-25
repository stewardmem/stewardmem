import AppIntents
import Foundation
import GeoToolbox
import Testing

@testable import ShellNativeKit

private func said(_ words: LocalizedStringResource) -> String { String(localized: words) }

private func code(_ body: () async throws -> some Any) async -> String? {
    do {
        _ = try await body()
        return nil
    } catch {
        return (error as? SurfaceRefusal)?.code ?? "\(error)"
    }
}

private func found(_ rows: [[String: Any]]) throws -> StubKernel.Answer {
    StubKernel.Answer(body: try JSONSerialization.data(withJSONObject: ["results": rows]))
}

private func whole(_ row: [String: Any]) throws -> StubKernel.Answer {
    StubKernel.Answer(body: try JSONSerialization.data(withJSONObject: row))
}

private func proposed(_ id: Int) throws -> StubKernel.Answer {
    let told: [String: Any] = ["proposal_id": id, "status": "pending", "result": "proposed"]
    return StubKernel.Answer(status: 202, body: try JSONSerialization.data(withJSONObject: told))
}

private let unfiled = [
    StubKernel.Answer(status: 404), StubKernel.Answer(status: 403),
    StubKernel.Answer(status: 202, body: Data("{\"status\":\"pending\"}".utf8)),
    StubKernel.Answer(status: 202, body: Data("{\"proposal_id\":0}".utf8)),
]

extension KernelPins {
    @Suite struct IntentPins {
        let body = "Plant the beans in May. " + String(repeating: "Water them. ", count: 40)

        @Test func without_full_answers_a_note_is_its_title_and_the_text_is_never_asked_for() async throws {
            let kernel = try StubKernel.answering([
                "/ump/recall": found([recordAnswer(42)]), "/ump/memory/42": whole(recordAnswer(42, text: body)),
            ])
            let note = try #require(try await kernel.find("garden"))
            #expect(note.record.id == "42")
            #expect(note.record.excerpt == nil)
            #expect(said(answer(note.record, note.start)) == "Garden plan. Open StewardMem to read it.")
            #expect(StubKernel.told.withLock { $0.map(\.path) } == ["/ump/recall"])
        }

        @Test func with_full_answers_it_is_at_most_two_hundred_characters_of_the_body() async throws {
            let kernel = try StubKernel.answering(
                ["/ump/recall": found([recordAnswer(42)]), "/ump/memory/42": whole(recordAnswer(42, text: body))],
                text: "text-bearer")
            let note = try #require(try await kernel.find("garden"))
            #expect(note.start == String(body.prefix(200)))
            #expect(note.record.excerpt == nil)
            let told = StubKernel.told.withLock { $0 }
            #expect(told.map(\.path) == ["/ump/recall", "/ump/memory/42"])
            #expect(told.map(\.bearer) == ["Bearer surface-bearer", "Bearer text-bearer"])
        }

        @Test func text_the_kernel_withholds_or_refuses_leaves_the_title() async throws {
            for answer in [try whole(recordAnswer(42)), StubKernel.Answer(status: 401), StubKernel.Answer(down: true)] {
                let kernel = try StubKernel.answering(
                    ["/ump/recall": found([recordAnswer(42)]), "/ump/memory/42": answer], text: "text-bearer")
                let note = try #require(try await kernel.find("garden"))
                #expect(note.start == nil)
            }
            let none = try StubKernel.answering(["/ump/recall": found([])])
            #expect(try await none.find("garden") == nil)
        }

        @Test func what_is_saved_is_the_text_the_link_and_the_file_and_nothing_empty() throws {
            let file = IntentFile(data: Data("Mend the fence.\n".utf8), filename: "a.txt")
            #expect(try note([" Plant the beans. ", "https://example.org/beans?a=1", nil], [file])
                == "Plant the beans.\n\nhttps://example.org/beans?a=1\n\nMend the fence.")
            #expect(try note(["Plant the beans."], []) == "Plant the beans.")
            #expect(throws: SurfaceRefusal.empty) { try note([" \n", nil], []) }
            for data in [Data([0xFF, 0xFE, 0x00]), Data([0x25, 0x50, 0x44, 0x46, 0x00])] {
                #expect(throws: SurfaceRefusal.notText) {
                    try note(["See this."], [IntentFile(data: data, filename: "a.pdf")])
                }
            }
        }

        @Test func a_file_that_is_too_long_is_not_read() throws {
            let long = FileManager.default.temporaryDirectory.appendingPathComponent("smn-\(UUID().uuidString).txt")
            try Data(repeating: 97, count: 4 * 10_000 + 1).write(to: long)
            defer { try? FileManager.default.removeItem(at: long) }
            #expect(throws: SurfaceRefusal.tooLong) { try note(["See this."], [IntentFile(fileURL: long)]) }
        }

        @Test func a_save_is_a_proposal_with_the_first_credential() async throws {
            let kernel = try StubKernel.answering(["/ump/remember": proposed(7)], text: "text-bearer")
            #expect(try await kernel.save("Plant the beans.") == 7)
            let told = try #require(StubKernel.told.withLock { $0.first })
            #expect(told.bearer == "Bearer surface-bearer")
            let sent = try #require(try JSONSerialization.jsonObject(with: told.body) as? NSDictionary)
            #expect(sent == ["body": ["text": "Plant the beans."]])
        }

        @Test func what_the_kernel_did_not_file_is_never_called_saved() async throws {
            for answer in unfiled {
                let kernel = try StubKernel.answering(["/ump/remember": answer])
                #expect(await code { try await kernel.save("Plant the beans.") } == "surface_refused")
            }
            let kernel = try StubKernel.answering(["/ump/remember": proposed(7)])
            await #expect(throws: SurfaceRefusal.tooLong) {
                try await kernel.save(String(repeating: "\u{e9}", count: 10_001))
            }
            #expect(StubKernel.told.withLock { $0.isEmpty })
            #expect(try await kernel.save(String(repeating: "\u{e9}", count: 10_000)) == 7)
        }

        @Test func a_save_without_the_search_model_says_so() async throws {
            for (code, refusal) in [("model_not_ready", SurfaceRefusal.noModel), ("busy", .refused)] {
                let body = Data("{\"error\":{\"code\":\"\(code)\",\"message\":\"raw\"}}".utf8)
                let kernel = try StubKernel.answering(["/ump/remember": .init(status: 503, body: body)])
                await #expect(throws: refusal) { try await kernel.save("Plant the beans.") }
            }
            #expect(said(SurfaceRefusal.noModel.localizedStringResource)
                == "Nothing was saved: StewardMem's search model is not ready. Its settings say why.")
        }

        @available(macOS 26.0, *)
        @Test func a_created_entry_is_the_one_the_kernel_filed() async throws {
            let day = Date(timeIntervalSince1970: 1_796_203_800)
            let written = day.formatted(Date.ISO8601FormatStyle(timeZone: .current).year().month().day())
            let place = PlaceDescriptor(representations: [.address("1 Shed Lane")], commonName: "The allotment")
            let kernel = try StubKernel.answering(["/ump/remember": proposed(7)])
            let entry = try await kernel.file(
                "Planted the beans.", title: "Garden", date: day, place: place, files: [])
            #expect(entry.id == "proposal-7")
            #expect(entry.title == "Garden")
            #expect(entry.message.map { String($0.characters) } == "Planted the beans.")
            #expect(entry.entryDate == day)
            let told = try #require(StubKernel.told.withLock { $0.first })
            #expect(told.bearer == "Bearer surface-bearer")
            let sent = try #require(try JSONSerialization.jsonObject(with: told.body) as? NSDictionary)
            #expect(sent == ["body": ["text": "\(written)\n\nGarden\n\nPlanted the beans.\n\nThe allotment"]])
            #expect(try await RecordQuery.records([entry.id], from: kernel).isEmpty)
            for answer in unfiled {
                let refusing = try StubKernel.answering(["/ump/remember": answer])
                let refused = await code {
                    try await refusing.file("Planted.", title: nil, date: day, place: nil, files: [])
                }
                #expect(refused == "surface_refused")
            }
            await #expect(throws: SurfaceRefusal.empty) {
                try await kernel.file(" ", title: nil, date: day, place: nil, files: [])
            }
        }

        @available(macOS 26.0, *)
        @Test func a_dated_note_is_the_persons_own_and_never_shows_its_text() async throws {
            func owned(_ id: Int, by owner: String?, captured: Bool = false) -> [String: Any] {
                var answer = recordAnswer(id, text: body)
                var record = answer["record"] as? [String: Any] ?? [:]
                record["scope"] = owner.map { ["owner": $0] } ?? [:]
                record["untrusted"] = captured ? true : nil
                answer["record"] = record
                return answer
            }
            let rows = [
                owned(1, by: "loopback"), owned(2, by: "stewardmem-surface"), owned(3, by: "ada"),
                owned(4, by: nil), owned(5, by: "loopback", captured: true),
            ]
            let kernel = try StubKernel.answering(["/ump/recall": found(rows)], text: "text-bearer")
            let notes = try await JournalRecordQuery.notes(RecordQuery.records(matching: "garden", from: kernel))
            #expect(notes.map(\.id) == ["1", "2"])
            #expect(notes.allSatisfy { $0.title == "Garden plan" && $0.message == nil && $0.entryDate != nil })
        }

        @Test func a_find_and_a_save_require_an_unlocked_mac() {
            #expect(FindNoteIntent.authenticationPolicy == .requiresLocalDeviceAuthentication)
            #expect(SaveNoteIntent.authenticationPolicy == .requiresLocalDeviceAuthentication)
            #expect(OpenRecordIntent.authenticationPolicy == .alwaysAllowed)
            if #available(macOS 26.0, *) {
                #expect(AddJournalRecordIntent.authenticationPolicy == .requiresLocalDeviceAuthentication)
            }
            #if !SHELL_NATIVE_KIT_STUB
            if #available(macOS 27.0, *) {
                #expect(SearchInAppIntent.authenticationPolicy == .alwaysAllowed)
            }
            #endif
        }

        #if !SHELL_NATIVE_KIT_STUB
        @available(macOS 27.3, *)
        @Test func find_and_save_are_the_only_two_tools() {
            func isTool(_ intent: any AppIntent.Type) -> Bool { intent is any ToolIntent.Type }
            #expect(isTool(FindNoteIntent.self) && isTool(SaveNoteIntent.self))
            #expect(!isTool(OpenRecordIntent.self) && !isTool(SearchInAppIntent.self))
            #expect(!isTool(AddJournalRecordIntent.self))
        }
        #endif

        @Test func links_are_the_ones_the_core_reads() {
            #expect(appLink(record: "42")?.absoluteString == "stewardmem://record/42")
            #expect(appLink(search: " beans & fence\n#1+ ")?.absoluteString
                == "stewardmem://recall?q=beans%20%26%20fence%20%231%2B")
            #expect(appLink(search: " \n") == nil)
            let long = appLink(search: String(repeating: "\u{e9}", count: 400))
            #expect(long?.absoluteString.utf8.count == "stewardmem://recall?q=".utf8.count + 480 * 3)
        }

        @Test func a_kernel_that_does_not_start_in_time_is_named() async throws {
            Surface.current.withLock { $0 = nil }
            let nobody = await code { try await Surface.ready(within: .milliseconds(30), every: .milliseconds(5)) }
            #expect(nobody == "surface_kernel_down")
            #expect(said(SurfaceRefusal.kernelDown.localizedStringResource)
                == "StewardMem is still starting. Try again in a moment.")
            let asleep = try StubKernel.answering(["/health": StubKernel.Answer(down: true)])
            Surface.current.withLock { $0 = .success(asleep) }
            defer { Surface.current.withLock { $0 = nil } }
            let waking = Task { try await Surface.ready(within: .seconds(5), every: .milliseconds(5)) }
            try await Task.sleep(for: .milliseconds(40))
            StubKernel.answers.withLock { $0 = ["/health": StubKernel.Answer(body: Data("{}".utf8))] }
            _ = try await waking.value
        }

        @Test func an_action_says_the_surface_is_off_and_a_spotlight_result_still_opens() async throws {
            _ = try StubKernel.answering(["/health": StubKernel.Answer(body: Data("{}".utf8))])
            defer { Surface.current.withLock { $0 = nil } }
            #expect(answered { try perform("surface.configure", ["port": 9, "bearer": "abc"]) }["ok"] as? Bool == true)
            #expect(answered { try perform("surface.off", [:]) }["ok"] as? Bool == true)
            let started = ContinuousClock.now
            #expect(await code { try await Surface.ready() } == "surface_off")
            #expect(await code { try await RecordQuery().entities(matching: "garden") } == "surface_off")
            #expect(ContinuousClock.now - started < .seconds(1))
            #expect(said(SurfaceRefusal.off.localizedStringResource)
                == "Shortcuts and Siri are turned off for StewardMem. You can turn them on in its settings.")
            let bare = try await RecordQuery().entities(for: ["42", "x", "0"])
            #expect(bare.map(\.id) == ["42"])
            #expect(bare.allSatisfy { $0.title.isEmpty && $0.topics.isEmpty && $0.observed == nil && !$0.isPersons })
            #expect(StubKernel.told.withLock { $0.isEmpty })
        }

        @available(macOS 26.0, *)
        @Test func every_intent_the_system_lets_run_there_runs_in_the_background() {
            #expect(OpenRecordIntent.supportedModes == .background)
            #expect(FindNoteIntent.supportedModes == .background)
            #expect(SaveNoteIntent.supportedModes == .background)
            #expect(AddJournalRecordIntent.supportedModes == .background)
            #expect(OpenAppIntent.supportedModes == .background)
        }
    }
}
