import AppIntents
import Foundation
import Synchronization
import Testing

@testable import ShellNativeKit

func recordAnswer(_ id: Int, title: String? = "Garden plan", text: String = "[redacted]") -> [String: Any] {
    [
        "record": [
            "id": "urn:ump:sha256:00:\(id)",
            "body": ["text": text, "structured": ["title": title as Any]],
            "time": ["created": "2026-12-01T10:00:00+00:00", "observed": "2026-12-02T09:30:00Z"],
        ],
        "card": ["id": id, "topics": ["beans", "spring"]],
    ]
}

private func written(_ answer: [String: Any]) throws -> StubKernel.Answer {
    StubKernel.Answer(body: try JSONSerialization.data(withJSONObject: answer))
}

private func code(_ body: () async throws -> some Any) async -> String? {
    do {
        _ = try await body()
        return nil
    } catch {
        return (error as? SurfaceRefusal)?.code ?? "\(error)"
    }
}

@Suite(.serialized) struct KernelPins {}

extension KernelPins {
    @Suite struct RecordEntityPins {
        @Test func its_id_round_trips_the_kernels_row_id() async throws {
            let kernel = try StubKernel.answering(["/ump/memory/42": written(recordAnswer(42))])
            let entity = try #require(RecordEntity(recordAnswer(42)))
            #expect(entity.id == "42")
            let again = try await RecordQuery.records([entity.id], from: kernel)
            #expect(again.map(\.id) == ["42"])
            #expect(again.first?.title == "Garden plan")
            #expect(again.first?.topics == ["beans", "spring"])
            #expect(again.first?.observed == Date(timeIntervalSince1970: 1_796_203_800))
            let told = StubKernel.told.withLock { $0 }
            #expect(told.map(\.path) == ["/ump/memory/42"])
            #expect(told.first?.bearer == "Bearer surface-bearer")
        }

        @Test func what_is_suggested_is_the_newest_the_kernel_still_has() async throws {
            let kernel = try StubKernel.answering([
                "/ump/memory/42": written(recordAnswer(42)), "/ump/memory/7": written(recordAnswer(7)),
            ])
            let told = try await RecordQuery.suggested(Shelf(rows: ["42", "9", "", "7"]), from: kernel)
            #expect(told.map(\.id) == ["42", "7"])
            #expect(StubKernel.told.withLock { $0.map(\.path) } == ["/ump/memory/42", "/ump/memory/9", "/ump/memory/7"])
        }

        @Test func what_it_shows_never_contains_a_body() throws {
            let secret = "The gate code is 4711."
            for title in ["Garden plan", nil, "  ", "untitled"] {
                let entity = try #require(RecordEntity(recordAnswer(7, title: title, text: secret)))
                let shown = entity.displayRepresentation
                let subtitle = shown.subtitle.map { String(localized: $0) }
                #expect(String(localized: shown.title) == (title == "Garden plan" ? "Garden plan" : "beans, spring"))
                #expect(subtitle == nil)
                #expect(entity.excerpt == nil)
                #expect(![entity.title, entity.topics.joined()].contains { $0.contains("4711") })
            }
            var bare = recordAnswer(7, title: nil, text: secret)
            bare["card"] = ["id": 7, "topics": [String]()]
            let bareEntity = try #require(RecordEntity(bare))
            #expect(String(localized: bareEntity.displayRepresentation.title) == "Untitled")
        }

        @Test func the_entity_policy_is_the_least_of_its_properties() throws {
            #expect(FindNoteIntent.authenticationPolicy == .requiresLocalDeviceAuthentication)
            if #available(macOS 27.3, *) {
                #expect(RecordEntity.authenticationPolicy == FindNoteIntent.authenticationPolicy)
                #expect(JournalRecordEntity.authenticationPolicy == FindNoteIntent.authenticationPolicy)
            }
            let kit = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
                .appendingPathComponent("../../Sources/ShellNativeKit")
            for file in ["Records.swift", "Journal.swift"] {
                let source = try String(contentsOf: kit.appendingPathComponent(file), encoding: .utf8)
                #expect(!source.contains("visibility:"), "\(file)")
                #expect(!source.contains("alwaysAllowed"), "\(file)")
            }
        }

        @Test func an_answer_without_a_row_id_is_no_entity() {
            var bare = recordAnswer(7)
            bare["card"] = nil
            #expect(RecordEntity(bare) == nil)
            #expect(RecordEntity([:]) == nil)
            #expect(RecordEntity(recordAnswer(0)) == nil)
            #expect(RecordEntity(recordAnswer(-3)) == nil)
        }

        @Test func an_id_that_is_not_a_row_number_is_never_asked() async throws {
            let kernel = try StubKernel.answering([:])
            let odd = ["", "0", "-1", "../export", "7/../../export", "007", "7 ", "99999999999999999999"]
            let found = try await RecordQuery.records(odd, from: kernel)
            #expect(found.isEmpty)
            #expect(StubKernel.told.withLock { $0.isEmpty })
        }

        @Test func a_search_asks_recall_for_a_bounded_answer() async throws {
            let kernel = try StubKernel.answering([
                "/ump/recall": written(["results": [recordAnswer(42), recordAnswer(43), ["record": [:]]]])
            ])
            let found = try await RecordQuery.records(matching: " garden \n", from: kernel)
            #expect(found.map(\.id) == ["42", "43"])
            let told = try #require(StubKernel.told.withLock { $0.first })
            let asked = try #require(try JSONSerialization.jsonObject(with: told.body) as? [String: Any])
            #expect(asked["query"] as? String == "garden")
            #expect(asked["limit"] as? Int == 20)
            #expect(told.bearer == "Bearer surface-bearer")
            let nothing = try await RecordQuery.records(matching: " \n", from: kernel)
            #expect(nothing.isEmpty)
            #expect(StubKernel.told.withLock { $0.count } == 1)
        }

        @Test func a_missing_record_is_left_out_and_a_refusal_is_named() async throws {
            let kernel = try StubKernel.answering([
                "/ump/memory/1": StubKernel.Answer(status: 403),
                "/ump/memory/2": StubKernel.Answer(down: true),
                "/ump/memory/3": StubKernel.Answer(body: Data(repeating: 32, count: 1024 * 1024 + 1)),
                "/ump/memory/4": StubKernel.Answer(body: Data("[]".utf8)),
            ])
            #expect(try await RecordQuery.records(["9"], from: kernel).isEmpty)
            #expect(await code { try await RecordQuery.records(["1"], from: kernel) } == "surface_refused")
            #expect(await code { try await RecordQuery.records(["2"], from: kernel) } == "surface_kernel_down")
            #expect(await code { try await RecordQuery.records(["3"], from: kernel) } == "surface_refused")
            #expect(await code { try await RecordQuery.records(["4"], from: kernel) } == "surface_refused")
        }

        @Test func the_bearer_never_follows_a_redirect() async throws {
            let away = StubKernel.Answer(status: 302, redirect: "http://127.0.0.1:9999/elsewhere")
            let kernel = try StubKernel.answering(["/ump/memory/5": away])
            #expect(await code { try await RecordQuery.records(["5"], from: kernel) } == "surface_refused")
            #expect(StubKernel.told.withLock { $0.map(\.path) } == ["/ump/memory/5"])
        }

        @Test func the_core_says_where_the_kernel_is_and_what_opens_it() {
            let wrong: [[String: Any]] = [
                [:], ["port": 8765], ["port": 0, "bearer": "a"], ["port": 65_536, "bearer": "a"],
                ["port": "8765", "bearer": "a"], ["port": 8765, "bearer": ""],
                ["port": 8765, "bearer": "a\r\nX-Other: b"],
                ["port": 8765, "bearer": String(repeating: "a", count: 4_097)],
                ["port": 8765, "bearer": "a", "text_bearer": ""], ["port": 8765, "bearer": "a", "text_bearer": 7],
            ]
            for args in wrong {
                let refused = answered { try perform("surface.configure", args) }
                #expect(refused["code"] as? String == "native_args_invalid", "\(args)")
            }
            let taken = answered { try perform("surface.configure", ["port": 8765, "bearer": "abc"]) }
            #expect(taken["ok"] as? Bool == true)
            #expect((taken["value"] as? [String: Any])?.isEmpty == true)
        }
    }
}
