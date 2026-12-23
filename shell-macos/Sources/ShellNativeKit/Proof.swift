import CryptoKit
import Foundation

private let proofLabel = "brain-kernel-proof-v1"
private let keyBytes = 32

private func bytes(ofHex text: String) -> [UInt8]? {
    let digits = text.utf8.compactMap { digit -> UInt8? in
        switch digit {
        case 0x30...0x39: digit - 0x30
        case 0x61...0x66: digit - 0x61 + 10
        default: nil
        }
    }
    guard digits.count == text.utf8.count, digits.count == keyBytes * 2 else { return nil }
    return stride(from: 0, to: digits.count, by: 2).map { digits[$0] << 4 | digits[$0 + 1] }
}

struct KernelProof: Sendable {
    private let keys: [SymmetricKey]

    init?(_ told: Any) {
        guard let texts = told as? [String], (1...4).contains(texts.count),
            texts.allSatisfy({ bytes(ofHex: $0) != nil })
        else { return nil }
        keys = texts.map { SymmetricKey(data: Data($0.utf8)) }
    }

    static func nonce() -> String {
        SymmetricKey(size: .bits256).withUnsafeBytes { random in
            random.map { byte in
                let hex = String(byte, radix: 16)
                return byte < 16 ? "0" + hex : hex
            }.joined()
        }
    }

    func accepts(_ proof: String, for nonce: String, on port: Int) -> Bool {
        guard let told = bytes(ofHex: proof) else { return false }
        let asked = Data("\(proofLabel)\n\(port)\n\(nonce)".utf8)
        return keys.contains { HMAC<SHA256>.isValidAuthenticationCode(told, authenticating: asked, using: $0) }
    }
}
