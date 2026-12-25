import Foundation
import Synchronization
import Testing

@testable import ShellNativeKit

private let key = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"
private let otherKey = "ff0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"
private let nonce = "f0e1d2c3b4a5968778695a4b3c2d1e0ff0e1d2c3b4a5968778695a4b3c2d1e0f"
private let proofOn8765 = "6a3312650789e0e4ed3e1ed3c62213115466aba32f245793930f0cc6afc94fa6"
private let proofOn8766 = "d335f17f85f708b4154f35087d6b092ef49e1733564b57b6d7df044d2fd47f75"

private func told() -> [Told] { StubKernel.told.withLock { $0 } }

extension KernelPins {
    @Suite struct ProofPins {
        private func everyAsk(_ kernel: Surface) async -> [SurfaceRefusal?] {
            var heard: [SurfaceRefusal?] = []
            for ask in [
                { _ = try await kernel.ask("/health") },
                { _ = try await kernel.ask("/ump/memory/42") },
                { _ = try await kernel.ask("/ump/remember", ["text": "Plant the beans."]) },
                { _ = try await kernel.ask("/ump/memory/42", as: "text-bearer") },
            ] as [() async throws -> Void] {
                do {
                    try await ask()
                    heard.append(nil)
                } catch {
                    heard.append(error as? SurfaceRefusal)
                }
            }
            return heard
        }

        private let served: [String: StubKernel.Answer] = [
            "/health": .init(body: Data("{}".utf8)), "/ump/memory/42": .init(body: Data("{}".utf8)),
            "/ump/remember": .init(status: 202, body: Data("{}".utf8)),
        ]

        @Test func a_listener_that_cannot_prove_itself_is_told_nothing() async throws {
            let impostors: [(StubKernel.Answer?, String?)] = [
                (nil, nil), (nil, otherKey), (.init(down: true), nil), (.init(status: 401), nil),
                (.init(body: Data("{\"proof\":\"\(proofOn8765)\"}".utf8)), nil),
                (.init(body: Data(repeating: 0x20, count: 4_096)), nil),
                (.init(status: 307, redirect: "http://127.0.0.1:8766/proof"), nil),
            ]
            for (answer, held) in impostors {
                var answers = served
                answers["/proof"] = answer
                let kernel = try StubKernel.answering(answers, text: "text-bearer", proving: [key], holding: held)
                let heard = await everyAsk(kernel)
                #expect(heard == Array(repeating: .kernelDown, count: 4))
                #expect(await kernel.text(of: "42") == nil)
                #expect(told().map(\.path) == Array(repeating: "/proof", count: 5))
                #expect(told().allSatisfy { $0.bearer == nil && $0.body.isEmpty })
            }
        }

        @Test func every_ask_is_proven_first_and_a_new_holder_of_the_port_is_told_nothing() async throws {
            let kernel = try StubKernel.answering(
                served, text: "text-bearer", proving: [otherKey, key], holding: key)
            #expect(await everyAsk(kernel) == Array(repeating: nil, count: 4))
            #expect(
                told().map(\.path) == [
                    "/proof", "/health", "/proof", "/ump/memory/42", "/proof", "/ump/remember", "/proof",
                    "/ump/memory/42",
                ])
            #expect(told().map { $0.bearer != nil } == [false, true, false, true, false, true, false, true])
            StubKernel.key.withLock { $0 = nil }
            StubKernel.told.withLock { $0 = [] }
            #expect(await everyAsk(kernel) == Array(repeating: .kernelDown, count: 4))
            #expect(told().allSatisfy { $0.bearer == nil })
            StubKernel.key.withLock { $0 = key }
            #expect(await everyAsk(kernel) == Array(repeating: nil, count: 4))
        }

        @Test func what_opens_the_kernel_is_sent_on_the_connection_that_was_proven() async throws {
            let kernel = try StubKernel.answering(served, text: "text-bearer", proving: [key], holding: key)
            #expect(await everyAsk(kernel) == Array(repeating: nil, count: 4))
            #expect(told().map(\.connection) == [1, 1, 2, 2, 3, 3, 4, 4])
            var answers = served
            answers["/proof"] = .init(closing: true)
            let leaving = try StubKernel.answering(answers, text: "text-bearer", proving: [key], holding: key)
            #expect(await everyAsk(leaving) == Array(repeating: .kernelDown, count: 4))
            #expect(told().map(\.path) == Array(repeating: "/proof", count: 4))
            #expect(StubKernel.connections.withLock { $0 } == 4)
        }

        @Test func nobody_there_and_nobody_answering_are_both_told_in_time() async throws {
            let clock = ContinuousClock()
            let took = try await clock.measure {
                #expect(await everyAsk(try StubKernel.gone(proving: [key])) == Array(repeating: .kernelDown, count: 4))
                let mute = try StubKernel.answering(["/health": .init(silent: true)])
                await #expect(throws: SurfaceRefusal.kernelDown) { try await mute.ask("/health", waiting: 0.2) }
            }
            #expect(took < .seconds(5))
        }

        @Test func the_users_own_kernel_is_asked_for_no_proof() async throws {
            let kernel = try StubKernel.answering(served, text: "text-bearer")
            #expect(await everyAsk(kernel) == Array(repeating: nil, count: 4))
            #expect(told().map(\.path) == ["/health", "/ump/memory/42", "/ump/remember", "/ump/memory/42"])
            #expect(told().allSatisfy { $0.bearer != nil })
        }

        @Test func the_proof_is_the_same_one_the_kernel_answers() throws {
            let proof = try #require(KernelProof([key]))
            #expect(proof.accepts(proofOn8765, for: nonce, on: 8765))
            #expect(proof.accepts(proofOn8766, for: nonce, on: 8766))
            #expect(!proof.accepts(proofOn8765, for: nonce, on: 8766))
            #expect(!proof.accepts(proofOn8765, for: key, on: 8765))
            #expect(!proof.accepts(proofOn8765.uppercased(), for: nonce, on: 8765))
            #expect(!proof.accepts("", for: nonce, on: 8765))
            let fresh = (KernelProof.nonce(), KernelProof.nonce())
            #expect(fresh.0 != fresh.1 && fresh.0.utf8.count == 64)
            #expect(KernelProof([fresh.0]) != nil, "a nonce is 64 hexadecimal digits")
            for broken in [[], ["short"], [key, ""], [key.uppercased()], 7, key] as [Any] {
                #expect(KernelProof(broken) == nil, "\(broken)")
            }
        }
    }
}
