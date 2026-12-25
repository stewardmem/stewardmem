import Testing

import AppleFMProbe

#if canImport(FoundationModels)
import FoundationModels
#endif

@Suite("the helper's lane of turns")
struct LanePins {
    private actor Log {
        private(set) var lines: [String] = []
        private(set) var most = 0
        private var inside = 0

        func enter(_ id: String) {
            lines.append(id)
            inside += 1
            most = max(most, inside)
        }

        func leave() { inside -= 1 }
    }

    private static func holds(_ log: Log, _ id: String, _ time: Duration) -> Lane.Work {
        {
            await log.enter(id)
            try? await Task.sleep(for: time)
            await log.leave()
        }
    }

    @Test("work runs one at a time, in the order it came")
    func one_at_a_time_in_order() async {
        let (lane, log) = (Lane(), Log())
        let ids = (1...8).map { "\($0)" }
        for id in ids {
            #expect(await lane.add(id, Self.holds(log, id, .milliseconds(5))))
        }
        await lane.drain()
        #expect(await log.lines == ids)
        #expect(await log.most == 1)
    }

    @Test("a cancel ends the running work or drops the waiting work, and the limit holds")
    func a_cancel_frees_the_lane() async {
        let (lane, log) = (Lane(), Log())
        let start = ContinuousClock.now
        #expect(await lane.add("held", Self.holds(log, "held", .seconds(60))))
        let ids = (1...Lane.maxWaiting).map { "\($0)" }
        for id in ids {
            #expect(await lane.add(id, Self.holds(log, id, .zero)))
        }
        #expect(await !lane.add("over", Self.holds(log, "over", .zero)))
        #expect(await lane.cancel("2"))
        #expect(await !lane.cancel("2"))
        #expect(await lane.add("late", Self.holds(log, "late", .zero)))
        #expect(await !lane.cancel("held"))
        await lane.drain()
        #expect(await log.lines == ["held"] + ids.filter { $0 != "2" } + ["late"])
        #expect(ContinuousClock.now - start < .seconds(30))
    }

    #if canImport(FoundationModels)
    @Test("a cancelled session is idle once it settles, and keeps nothing of the turn")
    func a_cancelled_session_settles() async throws {
        guard #available(macOS 27.0, *), case .available = SystemLanguageModel.default.availability
        else {
            print("a_cancelled_session_settles: SKIPPED, the on-device model is unavailable")
            return
        }
        let session = LanguageModelSession()
        let (spoke, tell) = AsyncStream.makeStream(of: Void.self)
        let turn = Task {
            for try await _ in session.streamResponse(to: "Write a story of 600 words.") {
                tell.yield()
            }
            await session.settle()
            return session.isResponding
        }
        for await _ in spoke { break }
        turn.cancel()
        #expect(try await turn.value == false)
        #expect(session.transcript.isEmpty)
    }
    #endif
}
