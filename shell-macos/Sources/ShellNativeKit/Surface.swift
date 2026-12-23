import Foundation
import Synchronization

private let maxKernelBytes = 1024 * 1024
private let maxBearerBytes = 4_096
private let answerWait: TimeInterval = 10

let surfaceOperations = ["surface.configure"]

let kernelDown = refusal("surface_kernel_down", "StewardMem's kernel does not answer")
let kernelRefused = refusal("surface_refused", "StewardMem's kernel refused the request")

private final class StayPut: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _: URLSession, task _: URLSessionTask, willPerformHTTPRedirection _: HTTPURLResponse,
        newRequest _: URLRequest
    ) async -> URLRequest? { nil }
}

struct Surface: Sendable {
    static let current = Mutex<Surface?>(nil)

    private let port: Int
    private let bearer: String
    private let session: URLSession

    init(_ args: [String: Any], through protocols: [AnyClass] = []) throws {
        guard let port = args["port"] as? Int, (1...65_535).contains(port),
            let bearer = args["bearer"] as? String, (1...maxBearerBytes).contains(bearer.utf8.count),
            bearer.utf8.allSatisfy({ (0x21...0x7E).contains($0) })
        else { throw refusal("native_args_invalid", "a port and a bearer are needed") }
        self.port = port
        self.bearer = bearer
        let settings = URLSessionConfiguration.ephemeral
        settings.protocolClasses = protocols + (settings.protocolClasses ?? [])
        settings.connectionProxyDictionary = [:]
        settings.timeoutIntervalForRequest = answerWait
        settings.timeoutIntervalForResource = answerWait
        session = URLSession(configuration: settings)
    }

    static func held() throws -> Surface {
        guard let surface = current.withLock({ $0 }) else { throw kernelDown }
        return surface
    }

    func ask(_ path: String, _ body: [String: Any]? = nil) async throws -> [String: Any]? {
        guard let url = URL(string: "http://127.0.0.1:\(port)\(path)") else { throw kernelRefused }
        var request = URLRequest(url: url)
        request.setValue("Bearer \(bearer)", forHTTPHeaderField: "Authorization")
        if let body {
            request.httpMethod = "POST"
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        let status: Int?
        var told = Data()
        do {
            let (bytes, response) = try await session.bytes(for: request, delegate: StayPut())
            status = (response as? HTTPURLResponse)?.statusCode
            for try await byte in bytes {
                guard told.count < maxKernelBytes else { throw kernelRefused }
                told.append(byte)
            }
        } catch is URLError {
            throw kernelDown
        }
        if status == 404 { return nil }
        guard let status, (200..<300).contains(status),
            let answer = try? JSONSerialization.jsonObject(with: told) as? [String: Any]
        else { throw kernelRefused }
        return answer
    }
}

func performSurface(_ args: [String: Any]) throws -> [String: Any] {
    let surface = try Surface(args)
    Surface.current.withLock { $0 = surface }
    return [:]
}
