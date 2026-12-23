import AppIntents
import CoreSpotlight
import Foundation
import Synchronization

private let maxRecords = 64
private let maxRemovals = 1_000
private let indexWait = DispatchTimeInterval.seconds(60)
private let reindexWanted = Atomic<Bool>(false)

let recordsDomain = "stewardmem-records"
let indexOperations = ["index.state", "index.record", "index.remove", "index.clear"]

protocol RecordIndex: Sendable {
    func keep(_ records: [RecordEntity]) async throws
    func remove(_ ids: [String]) async throws
    func clear() async throws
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

private final class Told: Sendable {
    let failure = Mutex<(any Error)?>(nil)
    let done = DispatchSemaphore(value: 0)
}

func waited(_ work: @escaping @Sendable () async throws -> Void) throws {
    let told = Told()
    let task = Task.detached {
        do { try await work() } catch { told.failure.withLock { $0 = error } }
        told.done.signal()
    }
    guard told.done.wait(timeout: .now() + indexWait) == .success else {
        task.cancel()
        throw refusal("spotlight_unavailable", "Spotlight did not answer")
    }
    if let error = told.failure.withLock({ $0 }) { throw error }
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
            try waited { try await index.keep(records) }
        case "index.remove":
            let ids = args["ids"] as? [Int] ?? []
            guard (1...maxRemovals).contains(ids.count), ids.allSatisfy({ $0 > 0 }) else {
                throw refusal("native_args_invalid", "ids are 1 to \(maxRemovals) row ids")
            }
            try waited { try await index.remove(ids.map(String.init)) }
        default:
            try waited { try await index.clear() }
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
