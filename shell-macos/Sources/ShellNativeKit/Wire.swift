import CFNetwork
import Foundation
import Network

private let maxHeadBytes = 16 * 1024
private let maxReadBytes = 64 * 1024
private let wires = DispatchQueue(label: "stewardmem.surface.wire")

struct Wire: Sendable {
    private let port: Int
    private let connection: NWConnection

    static func open<Told: Sendable>(
        on port: Int, within wait: TimeInterval, _ work: @Sendable (Wire) async throws -> Told
    ) async throws -> Told {
        guard let address = NWEndpoint.Port(rawValue: UInt16(clamping: port)) else { throw SurfaceRefusal.refused }
        let settings = NWParameters.tcp
        settings.requiredInterfaceType = .loopback
        settings.preferNoProxies = true
        let connection = NWConnection(host: "127.0.0.1", port: address, using: settings)
        connection.stateUpdateHandler = { [weak connection] state in
            if case .waiting = state { connection?.cancel() }
        }
        connection.start(queue: wires)
        let late = Task {
            try await Task.sleep(for: .seconds(wait))
            connection.cancel()
        }
        defer {
            late.cancel()
            connection.cancel()
        }
        return try await withTaskCancellationHandler {
            try await work(Wire(port: port, connection: connection))
        } onCancel: {
            connection.cancel()
        }
    }

    func ask(
        _ path: String, _ body: Data? = nil, as bearer: String? = nil, upTo cap: Int
    ) async throws -> (status: Int, body: Data) {
        try await send(request(path, body, bearer))
        let answer = CFHTTPMessageCreateEmpty(nil, false).takeRetainedValue()
        var read = 0
        while !CFHTTPMessageIsHeaderComplete(answer) {
            guard read < maxHeadBytes else { throw SurfaceRefusal.refused }
            let more = try await receive()
            read += more.count
            guard CFHTTPMessageAppendBytes(answer, [UInt8](more), more.count) else { throw SurfaceRefusal.refused }
        }
        func field(_ name: String) -> String? {
            CFHTTPMessageCopyHeaderFieldValue(answer, name as CFString)?.takeRetainedValue() as String?
        }
        guard field("Transfer-Encoding") == nil, let length = field("Content-Length").flatMap(Int.init),
            (0...cap).contains(length)
        else { throw SurfaceRefusal.refused }
        var told = CFHTTPMessageCopyBody(answer)?.takeRetainedValue() as Data? ?? Data()
        while told.count < length { told.append(try await receive()) }
        guard told.count == length else { throw SurfaceRefusal.refused }
        return (CFHTTPMessageGetResponseStatusCode(answer), told)
    }

    private func request(_ path: String, _ body: Data?, _ bearer: String?) throws -> Data {
        guard let url = URL(string: "http://127.0.0.1:\(port)\(path)") else { throw SurfaceRefusal.refused }
        let method = body == nil ? "GET" : "POST"
        let asked = CFHTTPMessageCreateRequest(nil, method as CFString, url as CFURL, kCFHTTPVersion1_1)
            .takeRetainedValue()
        var fields = ["Host": "127.0.0.1:\(port)"]
        fields["Authorization"] = bearer.map { "Bearer \($0)" }
        if let body {
            fields["Content-Type"] = "application/json"
            fields["Content-Length"] = String(body.count)
            CFHTTPMessageSetBody(asked, body as CFData)
        }
        for (name, value) in fields { CFHTTPMessageSetHeaderFieldValue(asked, name as CFString, value as CFString) }
        guard let written = CFHTTPMessageCopySerializedMessage(asked)?.takeRetainedValue() else {
            throw SurfaceRefusal.refused
        }
        return written as Data
    }

    private func send(_ words: Data) async throws {
        try await withCheckedThrowingContinuation { (sent: CheckedContinuation<Void, any Error>) in
            connection.send(
                content: words,
                completion: .contentProcessed { error in
                    sent.resume(with: error == nil ? .success(()) : .failure(SurfaceRefusal.kernelDown))
                })
        }
    }

    private func receive() async throws -> Data {
        try await withCheckedThrowingContinuation { (heard: CheckedContinuation<Data, any Error>) in
            connection.receive(minimumIncompleteLength: 1, maximumLength: maxReadBytes) { words, _, _, _ in
                guard let words, !words.isEmpty else { return heard.resume(throwing: SurfaceRefusal.kernelDown) }
                heard.resume(returning: words)
            }
        }
    }
}
