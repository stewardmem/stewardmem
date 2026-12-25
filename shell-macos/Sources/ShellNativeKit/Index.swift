import AppIntents
import CoreSpotlight
import Foundation
import Synchronization

private let maxRecords = 64
private let maxRemovals = 1_000
private let maxSuggested = 10
private let lastYear = "InRange(contentModificationDate, $time.today(-365), $time.today(+1))"
private let indexWait = DispatchTimeInterval.seconds(60)
private let reindexWanted = Atomic<Bool>(false)

let recordsDomain = "stewardmem-records"
let indexOperations = ["index.state", "index.record", "index.remove", "index.clear"]

protocol RecordIndex: Sendable {
    func keep(_ records: [RecordEntity]) async throws
    func remove(_ ids: [String]) async throws
    func clear() async throws
    func newest() async throws -> [String]
}

func newest(of items: [CSSearchableItem]) -> [String] {
    let dated = items.compactMap { item in
        item.attributeSet.contentModificationDate.map { (id: item.uniqueIdentifier, date: $0) }
    }
    return dated.sorted { $0.date > $1.date }.prefix(maxSuggested)
        .compactMap { $0.id.split(separator: "/").last.map(String.init) }
}

struct SpotlightIndex: RecordIndex {
    func keep(_ records: [RecordEntity]) async throws {
        try await CSSearchableIndex.default().indexAppEntities(records)
    }

    func remove(_ ids: [String]) async throws {
        try await CSSearchableIndex.default().deleteAppEntities(identifiedBy: ids, ofType: RecordEntity.self)
        for id in ids {
            let gone = EntityIdentifier(for: RecordEntity.self, identifier: id)
            _ = try? await IntentDonationManager.shared.deleteDonations(matching: .entityIdentifier(gone))
        }
    }

    func clear() async throws {
        try await CSSearchableIndex.default().deleteAppEntities(ofType: RecordEntity.self)
    }

    func newest() async throws -> [String] {
        let wanted = CSSearchQueryContext()
        wanted.fetchAttributes = ["contentModificationDate"]
        var items: [CSSearchableItem] = []
        for try await found in CSSearchQuery(queryString: lastYear, queryContext: wanted).results {
            items.append(found.item)
        }
        return ShellNativeKit.newest(of: items)
    }
}

extension RecordEntity {
    public var attributeSet: CSSearchableItemAttributeSet {
        let told = defaultAttributeSet
        told.domainIdentifier = recordsDomain
        told.keywords = topics
        told.contentModificationDate = observed
        told.textContent = excerpt
        return told
    }
}

private func spotlight(_ work: @escaping @Sendable () async throws -> Void) throws {
    try waited(indexWait, or: refusal("spotlight_unavailable", "Spotlight did not answer"), work)
}

func performIndex(
    _ op: String, _ args: [String: Any], _ index: some RecordIndex = SpotlightIndex()
) throws -> [String: Any] {
    do {
        switch op {
        case "index.state":
            guard CSSearchableIndex.isIndexingAvailable() else {
                throw refusal("spotlight_unavailable", "this Mac has no Spotlight index for apps")
            }
            return ["reindex": reindexWanted.exchange(false, ordering: .relaxed)]
        case "index.record":
            let told = args["records"] as? [[String: Any]] ?? []
            let records = told.compactMap(RecordEntity.init(indexed:))
            guard (1...maxRecords).contains(told.count), records.count == told.count else {
                throw refusal("native_args_invalid", "records are 1 to \(maxRecords) titled rows")
            }
            try spotlight { try await index.keep(records) }
        case "index.remove":
            let ids = args["ids"] as? [Int] ?? []
            guard (1...maxRemovals).contains(ids.count), ids.allSatisfy({ $0 > 0 }) else {
                throw refusal("native_args_invalid", "ids are 1 to \(maxRemovals) row ids")
            }
            try spotlight { try await index.remove(ids.map(String.init)) }
        default:
            try spotlight { try await index.clear() }
        }
        return [:]
    } catch let error as CSIndexError where error.code == .quotaExceeded {
        throw refusal("spotlight_quota", "Spotlight holds no more records of this app")
    }
}

#if !SHELL_NATIVE_KIT_STUB
@available(macOS 27.0, *)
extension RecordQuery: IndexedEntityQuery {
    public func reindexEntities(for _: [String], indexDescription _: CSSearchableIndexDescription) async throws {
        reindexWanted.store(true, ordering: .relaxed)
    }

    public func reindexAllEntities(indexDescription _: CSSearchableIndexDescription) async throws {
        reindexWanted.store(true, ordering: .relaxed)
    }
}
#endif
