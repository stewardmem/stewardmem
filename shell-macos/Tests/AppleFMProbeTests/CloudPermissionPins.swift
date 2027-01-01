import Foundation
import Testing

import AppleFMProbe

#if canImport(FoundationModels)
import FoundationModels

/// Private Cloud Compute is asked for only by a turn that does not fit this
/// Mac, and only after the person said yes. The planner is handed the question
/// as a closure, so these pins count how often it is put.
@Suite("the cloud is asked last, and only when it may be")
struct CloudPermissionPins {
    private actor Asked {
        private(set) var times = 0
        func once() { times += 1 }
    }

    @available(macOS 26.0, *)
    private static func entries() -> [Transcript.Entry] {
        (0..<4).flatMap { index in
            [
                Transcript.Entry.prompt(
                    Transcript.Prompt(segments: [
                        .text(Transcript.TextSegment(content: "question \(index)"))
                    ])
                ),
                Transcript.Entry.response(
                    Transcript.Response(
                        assetIDs: [],
                        segments: [.text(Transcript.TextSegment(content: "answer \(index)"))]
                    )
                ),
            ]
        }
    }

    /// Every entry costs 100, so a budget of 150 is under the floor of one
    /// kept exchange and a budget of 5,000 holds them all.
    @available(macOS 26.0, *)
    private static func plan(
        turn: Int, budget: Int, mayUse: Bool?, incoming: Int = 100,
        window: Int? = nil, history: Bool = true
    ) async throws -> (RoutingDecision?, asked: Int) {
        let planner = ChatTurnPlanner(
            router: ChatRouter(escalationPermitted: false, onDeviceBudget: budget),
            controller: HistoryBudget.Controller(budgetTokens: budget)
        )
        let asked = Asked()
        let cost: @Sendable (Transcript.Entry) async -> Int = { _ in 100 }
        do {
            let decision: RoutingDecision
            if let mayUse {
                decision = try await planner.prepare(
                    turn: turn, evidenceTokens: 0, entries: history ? entries() : [],
                    incomingTokens: incoming, window: window, replyTokens: 50, cost: cost,
                    cloud: {
                        await asked.once()
                        return mayUse
                    }
                )
            } else {
                decision = try await planner.prepare(
                    turn: turn, evidenceTokens: 0, entries: history ? entries() : [],
                    incomingTokens: incoming, cost: cost
                )
            }
            return (decision, await asked.times)
        } catch is ChatTurnError {
            return (nil, await asked.times)
        }
    }

    @Test("a turn that fits never asks")
    func fits() async throws {
        guard #available(macOS 26.0, *) else { return }
        let (decision, asked) = try await Self.plan(turn: 4, budget: 5_000, mayUse: true)
        #expect(decision?.tier == .onDevice)
        #expect(asked == 0)
    }

    @Test("a chat's first turn never asks")
    func first() async throws {
        guard #available(macOS 26.0, *) else { return }
        let (decision, asked) = try await Self.plan(turn: 1, budget: 150, mayUse: true)
        #expect(decision == nil, "it does not fit, and it is refused here")
        #expect(asked == 0)
    }

    @Test("a turn that does not fit asks once, and a no keeps it here")
    func refused() async throws {
        guard #available(macOS 26.0, *) else { return }
        let (decision, asked) = try await Self.plan(turn: 4, budget: 150, mayUse: false)
        #expect(decision == nil, "refused by name, never sent")
        #expect(asked == 1)
    }

    @Test("a turn that does not fit and may use the cloud goes there")
    func allowed() async throws {
        guard #available(macOS 26.0, *) else { return }
        let (decision, asked) = try await Self.plan(turn: 4, budget: 150, mayUse: true)
        #expect(decision?.tier == .deep)
        #expect(decision?.escalationRefused == false)
        #expect(asked == 1)
    }

    /// The budget holds back room for the longest answer there is. A turn over
    /// it is too long only when the window itself cannot hold the question, the
    /// history it may not drop and this turn's answer: 100 + 400 + 50 here.
    @Test("a turn the window can hold is answered here, whoever said yes")
    func window() async throws {
        guard #available(macOS 26.0, *) else { return }
        let (held, asked) = try await Self.plan(
            turn: 4, budget: 150, mayUse: true, window: 550)
        #expect(held?.tier == .onDevice)
        #expect(held?.escalationRefused == false)
        #expect(asked == 0)
        let (over, once) = try await Self.plan(
            turn: 4, budget: 150, mayUse: true, window: 549)
        #expect(over?.tier == .deep)
        #expect(once == 1)
    }

    /// A question larger than the whole budget used to pass as one that fits,
    /// and the framework then ended the turn.
    @Test("a question too large by itself is measured too")
    func question() async throws {
        guard #available(macOS 26.0, *) else { return }
        for history in [true, false] {
            let (here, _) = try await Self.plan(
                turn: 1, budget: 500, mayUse: true, incoming: 900, window: 800,
                history: history)
            #expect(here == nil, "a first turn is refused by name")
            let (away, asked) = try await Self.plan(
                turn: 2, budget: 500, mayUse: true, incoming: 900, window: 800,
                history: history)
            #expect(away?.tier == .deep)
            #expect(asked == 1)
        }
        let (held, _) = try await Self.plan(
            turn: 1, budget: 500, mayUse: nil, incoming: 700, window: 800, history: false)
        #expect(held == nil, "no window named, so the budget is the limit")
        let (fits, _) = try await Self.plan(
            turn: 1, budget: 500, mayUse: false, incoming: 700, window: 800, history: false)
        #expect(fits?.tier == .onDevice)
    }

    @Test("a caller that says nothing about the cloud stays here")
    func silent() async throws {
        guard #available(macOS 26.0, *) else { return }
        let (decision, _) = try await Self.plan(turn: 4, budget: 150, mayUse: nil)
        #expect(decision == nil)
    }
}
#endif
