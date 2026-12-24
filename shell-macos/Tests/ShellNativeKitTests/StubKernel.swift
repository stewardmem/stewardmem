import CFNetwork
import CryptoKit
import Foundation
import Network
import Synchronization

@testable import ShellNativeKit

struct Told: Sendable {
    let path: String
    let bearer: String?
    let body: Data
    let connection: Int
}

enum StubKernel {
    struct Answer: Sendable {
        var status = 200
        var body = Data()
        var redirect: String?
        var down = false
        var silent = false
        var closing = false
    }

    static let told = Mutex<[Told]>([])
    static let answers = Mutex<[String: Answer]>([:])
    static let key = Mutex<String?>(nil)
    static let connections = Mutex(0)

    private static let queue = DispatchQueue(label: "stub-kernel")
    private static let listener = Result { try listening() }

    static func answering(
        _ answers: [String: Answer], text: String? = nil, proving: [String]? = nil, holding: String? = nil
    ) throws -> Surface {
        key.withLock { $0 = holding }
        told.withLock { $0 = [] }
        connections.withLock { $0 = 0 }
        Self.answers.withLock { $0 = answers }
        return try surface(on: port(of: listener.get()), text: text, proving: proving)
    }

    static func gone(proving: [String]? = nil) throws -> Surface {
        let left = try listening()
        let port = port(of: left)
        let closed = DispatchSemaphore(value: 0)
        left.stateUpdateHandler = { if case .cancelled = $0 { closed.signal() } }
        left.cancel()
        guard closed.wait(timeout: .now() + 5) == .success else { throw POSIXError(.ETIMEDOUT) }
        return try surface(on: port, text: nil, proving: proving)
    }

    private static func surface(on port: Int, text: String?, proving: [String]?) throws -> Surface {
        var args: [String: Any] = ["port": port, "bearer": "surface-bearer"]
        args["text_bearer"] = text
        args["proof_keys"] = proving
        return try Surface(args)
    }

    private static func port(of listener: NWListener) -> Int { Int(listener.port?.rawValue ?? 0) }

    private static func listening() throws -> NWListener {
        let settings = NWParameters.tcp
        settings.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        let listener = try NWListener(using: settings)
        let ready = DispatchSemaphore(value: 0)
        listener.stateUpdateHandler = { if case .ready = $0 { ready.signal() } }
        listener.newConnectionHandler = { connection in
            let number = connections.withLock { count in
                count += 1
                return count
            }
            connection.start(queue: queue)
            serve(connection, number, Data())
        }
        listener.start(queue: queue)
        guard ready.wait(timeout: .now() + 5) == .success else { throw POSIXError(.ETIMEDOUT) }
        return listener
    }

    private static func serve(_ connection: NWConnection, _ number: Int, _ read: Data) {
        guard let (url, bearer, body) = asked(in: read) else {
            connection.receive(minimumIncompleteLength: 1, maximumLength: 64 * 1024) { more, _, _, _ in
                guard let more, !more.isEmpty else { return connection.cancel() }
                serve(connection, number, read + more)
            }
            return
        }
        told.withLock { $0.append(Told(path: url.path, bearer: bearer, body: body, connection: number)) }
        let known = answers.withLock { $0[url.path] }
        let answer = proof(for: url).map { proven in
            Answer(body: proven, closing: known?.closing ?? false)
        } ?? known ?? Answer(status: 404)
        if answer.silent { return }
        guard !answer.down else { return connection.cancel() }
        connection.send(
            content: written(answer),
            completion: .contentProcessed { _ in
                if answer.closing { return connection.cancel() }
                serve(connection, number, Data())
            })
    }

    private static func asked(in read: Data) -> (URL, bearer: String?, body: Data)? {
        let asked = CFHTTPMessageCreateEmpty(nil, true).takeRetainedValue()
        guard !read.isEmpty, CFHTTPMessageAppendBytes(asked, [UInt8](read), read.count),
            CFHTTPMessageIsHeaderComplete(asked),
            let url = CFHTTPMessageCopyRequestURL(asked)?.takeRetainedValue() as URL?
        else { return nil }
        func field(_ name: String) -> String? {
            CFHTTPMessageCopyHeaderFieldValue(asked, name as CFString)?.takeRetainedValue() as String?
        }
        let body = CFHTTPMessageCopyBody(asked)?.takeRetainedValue() as Data? ?? Data()
        guard body.count == field("Content-Length").flatMap(Int.init) ?? 0 else { return nil }
        return (url, field("Authorization"), body)
    }

    private static func proof(for url: URL) -> Data? {
        guard url.path == "/proof", let key = key.withLock({ $0 }), let port = try? port(of: listener.get()),
            let nonce = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.first?.value
        else { return nil }
        let told = Data("brain-kernel-proof-v1\n\(port)\n\(nonce)".utf8)
        let mac = HMAC<SHA256>.authenticationCode(for: told, using: SymmetricKey(data: Data(key.utf8)))
        return Data("{\"proof\":\"\(mac.map { String(format: "%02x", $0) }.joined())\"}".utf8)
    }

    private static func written(_ answer: Answer) -> Data {
        var head = "HTTP/1.1 \(answer.status) Told\r\nContent-Length: \(answer.body.count)\r\n"
        if let redirect = answer.redirect { head += "Location: \(redirect)\r\n" }
        return Data("\(head)\r\n".utf8) + answer.body
    }
}
