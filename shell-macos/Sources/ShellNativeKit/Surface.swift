import Foundation
import Synchronization

private let maxKernelBytes = 1024 * 1024
private let maxBearerBytes = 4_096
private let maxProofBytes = 256
private let answerWait: TimeInterval = 10
private let healthWait: TimeInterval = 2
private let startWait = Duration.seconds(10)

let surfaceOperations = ["surface.configure", "surface.forget", "surface.off"]

let redacted = "[redacted]"

struct SurfaceRefusal: Error, Equatable, CustomLocalizedStringResourceConvertible {
    let code: String
    let localizedStringResource: LocalizedStringResource

    static let kernelDown = SurfaceRefusal(
        code: "surface_kernel_down", localizedStringResource: "StewardMem is still starting. Try again in a moment.")
    static let off = SurfaceRefusal(
        code: "surface_off",
        localizedStringResource:
            "Shortcuts and Siri are turned off for StewardMem. You can turn them on in its settings.")
    static let refused = SurfaceRefusal(
        code: "surface_refused", localizedStringResource: "StewardMem could not do that. Open StewardMem and try there.")
    static let empty = SurfaceRefusal(
        code: "surface_refused", localizedStringResource: "There is nothing to save.")
    static let tooLong = SurfaceRefusal(
        code: "surface_refused", localizedStringResource: "That is too long to save as one note.")
    static let notText = SurfaceRefusal(
        code: "surface_refused", localizedStringResource: "Only text files can be saved this way.")
    static let noModel = SurfaceRefusal(
        code: "surface_refused",
        localizedStringResource:
            "Nothing was saved: StewardMem's search model is not ready. Its settings say why.")
}

private func isBearer(_ bearer: String) -> Bool {
    (1...maxBearerBytes).contains(bearer.utf8.count) && bearer.utf8.allSatisfy { (0x21...0x7E).contains($0) }
}

private final class StayPut: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _: URLSession, task _: URLSessionTask, willPerformHTTPRedirection _: HTTPURLResponse,
        newRequest _: URLRequest
    ) async -> URLRequest? { nil }
}

struct Surface: Sendable {
    static let current = Mutex<Result<Surface, SurfaceRefusal>?>(nil)

    private let port: Int
    private let bearer: String
    private let textBearer: String?
    private let proof: KernelProof?
    private let session: URLSession

    init(_ args: [String: Any], through protocols: [AnyClass] = []) throws {
        guard let port = args["port"] as? Int, (1...65_535).contains(port),
            let bearer = args["bearer"] as? String, isBearer(bearer)
        else { throw refusal("native_args_invalid", "a port and a bearer are needed") }
        self.port = port
        let text = args["text_bearer"] as? String
        guard args["text_bearer"] == nil || text.map(isBearer) == true else {
            throw refusal("native_args_invalid", "the text bearer is not one word")
        }
        proof = args["proof_keys"].flatMap(KernelProof.init)
        guard args["proof_keys"] == nil || proof != nil else {
            throw refusal("native_args_invalid", "a proof key is 64 hexadecimal digits")
        }
        self.bearer = bearer
        textBearer = text
        let settings = URLSessionConfiguration.ephemeral
        settings.protocolClasses = protocols + (settings.protocolClasses ?? [])
        settings.connectionProxyDictionary = [:]
        settings.timeoutIntervalForRequest = answerWait
        settings.timeoutIntervalForResource = answerWait
        session = URLSession(configuration: settings)
    }

    static func ready(
        within wait: Duration = startWait, every pause: Duration = .milliseconds(250)
    ) async throws -> Surface {
        let end = ContinuousClock.now + wait
        repeat {
            if let surface = try current.withLock({ $0 })?.get(),
                (try? await surface.ask("/health", waiting: healthWait)) != nil
            {
                return surface
            }
            try await Task.sleep(for: pause)
        } while ContinuousClock.now < end
        throw SurfaceRefusal.kernelDown
    }

    func text(of record: String) async -> String? {
        guard let textBearer,
            let answer = try? await ask("/ump/memory/\(record)", as: textBearer),
            let body = (answer["record"] as? [String: Any])?["body"] as? [String: Any]
        else { return nil }
        return body["text"] as? String
    }

    func ask(
        _ path: String, _ body: [String: Any]? = nil, as other: String? = nil,
        waiting wait: TimeInterval = answerWait
    ) async throws -> [String: Any]? {
        var request = try request(for: path, waiting: wait)
        if let body {
            request.httpMethod = "POST"
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        try await prove(waiting: wait)
        request.setValue("Bearer \(other ?? bearer)", forHTTPHeaderField: "Authorization")
        let (status, told) = try await send(request, upTo: maxKernelBytes)
        if status == 404 { return nil }
        if status == 503, isMissingModel(told) { throw SurfaceRefusal.noModel }
        guard let status, (200..<300).contains(status),
            let answer = try? JSONSerialization.jsonObject(with: told) as? [String: Any]
        else { throw SurfaceRefusal.refused }
        return answer
    }

    private func prove(waiting wait: TimeInterval) async throws {
        guard let proof else { return }
        let nonce = KernelProof.nonce()
        let asked = try request(for: "/proof?nonce=\(nonce)", waiting: wait)
        guard let (status, told) = try? await send(asked, upTo: maxProofBytes), status == 200,
            let answer = try? JSONSerialization.jsonObject(with: told) as? [String: Any],
            let proven = answer["proof"] as? String, proof.accepts(proven, for: nonce, on: port)
        else { throw SurfaceRefusal.kernelDown }
    }

    private func request(for path: String, waiting wait: TimeInterval) throws -> URLRequest {
        guard let url = URL(string: "http://127.0.0.1:\(port)\(path)") else { throw SurfaceRefusal.refused }
        return URLRequest(url: url, timeoutInterval: wait)
    }

    private func send(_ request: URLRequest, upTo cap: Int) async throws -> (Int?, Data) {
        var told = Data()
        do {
            let (bytes, response) = try await session.bytes(for: request, delegate: StayPut())
            for try await byte in bytes {
                guard told.count < cap else { throw SurfaceRefusal.refused }
                told.append(byte)
            }
            return ((response as? HTTPURLResponse)?.statusCode, told)
        } catch is URLError {
            throw SurfaceRefusal.kernelDown
        }
    }
}

func performSurface(_ op: String, _ args: [String: Any]) throws -> [String: Any] {
    if op == "surface.forget" {
        Surface.current.withLock { if case .success = $0 { $0 = nil } }
        return [:]
    }
    let told: Result<Surface, SurfaceRefusal> =
        op == "surface.off" ? .failure(.off) : .success(try Surface(args))
    Surface.current.withLock { $0 = told }
    return [:]
}

func isMissingModel(_ told: Data) -> Bool {
    let answer = try? JSONSerialization.jsonObject(with: told) as? [String: Any]
    return (answer?["error"] as? [String: Any])?["code"] as? String == "model_not_ready"
}
