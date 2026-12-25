import CoreSpotlight
import Foundation
import Synchronization
import Testing

@testable import ShellNativeKit

final class Shelf: RecordIndex {
    let acts = Mutex<[String]>([])
    let failing: NSError?
    let rows: [String]

    init(failing: NSError? = nil, rows: [String] = []) {
        self.failing = failing
        self.rows = rows
    }

    private func act(_ name: String) throws {
        if let failing { throw failing }
        acts.withLock { $0.append(name) }
    }

    func keep(_ records: [RecordEntity]) async throws { try act("keep \(records.map(\.id))") }
    func remove(_ ids: [String]) async throws { try act("remove \(ids)") }
    func clear() async throws { try act("clear") }
    func newest() async throws -> [String] { rows }
}

private func row(_ fields: [String: Any] = [:]) -> [String: Any] {
    let told: [String: Any] = [
        "id": "42", "title": "Garden plan", "topics": ["beans", "spring"], "date": "2026-12-02T09:30:00Z",
    ]
    return told.merging(fields) { _, new in new }
}

private func code(_ op: String, _ args: [String: Any], _ shelf: Shelf = Shelf()) -> String? {
    answered { try performIndex(op, args, shelf) }["code"] as? String
}

@Suite struct IndexPins {
    @Test func the_index_holds_the_title_the_topics_and_the_date() throws {
        let entity = try #require(RecordEntity(indexed: row()))
        let told = entity.attributeSet
        #expect(told.title == "Garden plan")
        #expect(told.keywords == ["beans", "spring"])
        #expect(told.contentModificationDate == Date(timeIntervalSince1970: 1_796_203_800))
        #expect(told.domainIdentifier == "stewardmem-records")
        #expect(told.textContent == nil)
        #expect(told.contentDescription == nil)
        let text = try #require(RecordEntity(indexed: row(["text": "Plant the beans."])))
        #expect(text.attributeSet.textContent == "Plant the beans.")
        #expect(String(localized: text.displayRepresentation.title) == "Garden plan")
        #expect(text.displayRepresentation.subtitle == nil)
    }

    @Test func the_core_keeps_removes_and_clears() throws {
        let shelf = Shelf()
        #expect(code("index.record", ["records": [row(), row(["id": "43"])]], shelf) == nil)
        #expect(code("index.remove", ["ids": [42, 43]], shelf) == nil)
        #expect(code("index.clear", [:], shelf) == nil)
        #expect(shelf.acts.withLock { $0 } == ["keep [\"42\", \"43\"]", "remove [\"42\", \"43\"]", "clear"])
    }

    @Test func ten_at_most_are_suggested_and_the_newest_come_first() throws {
        func items(_ dates: [Int: String?]) throws -> [CSSearchableItem] {
            try dates.map { id, date in
                let told = row(["id": String(id), "date": date ?? NSNull()])
                return CSSearchableItem(appEntity: try #require(RecordEntity(indexed: told)))
            }
        }
        let few = try items([
            7: "2026-11-02T09:30:00Z", 42: "2026-12-02T09:30:00Z", 5: nil, 9: "2026-11-20T09:30:00Z",
        ])
        #expect(newest(of: few) == ["42", "9", "7"])
        let days = (1...12).map { ($0, String(format: "2026-11-%02dT09:30:00Z", $0)) }
        let many = try items(Dictionary(uniqueKeysWithValues: days))
        #expect(newest(of: many) == (3...12).reversed().map(String.init))
    }

    @Test func rows_it_cannot_read_are_refused_and_none_is_kept() {
        let shelf = Shelf()
        let wrong: [[String: Any]] = [
            ["id": 42], ["id": "x"], ["id": "0"], ["title": NSNull()], ["topics": "beans"],
            ["topics": Array(repeating: "t", count: 6)], ["text": String(repeating: "a", count: 16 * 1024 + 1)],
        ]
        for fields in wrong {
            #expect(code("index.record", ["records": [row(), row(fields)]], shelf) == "native_args_invalid")
        }
        for args in [[:], ["records": []], ["records": Array(repeating: row(), count: 65)]] as [[String: Any]] {
            #expect(code("index.record", args, shelf) == "native_args_invalid")
        }
        for ids in [[], [0], [-4], Array(repeating: 1, count: 1_001)] {
            #expect(code("index.remove", ["ids": ids], shelf) == "native_args_invalid")
        }
        #expect(shelf.acts.withLock { $0.isEmpty })
    }

    @Test func a_full_index_has_its_own_name() {
        let full = Shelf(failing: NSError(domain: CSIndexErrorDomain, code: -1004))
        #expect(code("index.record", ["records": [row()]], full) == "spotlight_quota")
        let gone = Shelf(failing: NSError(domain: CSIndexErrorDomain, code: -1003))
        #expect(code("index.record", ["records": [row()]], gone) == "CSIndexErrorDomain.-1003")
    }

    #if !SHELL_NATIVE_KIT_STUB
    @available(macOS 27.0, *)
    @Test func the_system_can_ask_for_every_record_again_once() async throws {
        func asked() throws -> Bool? { try performIndex("index.state", [:], Shelf())["reindex"] as? Bool }
        _ = try asked()
        try await RecordQuery().reindexAllEntities(indexDescription: CSSearchableIndexDescription())
        #expect(try asked() == true)
        #expect(try asked() == false)
    }
    #endif
}
