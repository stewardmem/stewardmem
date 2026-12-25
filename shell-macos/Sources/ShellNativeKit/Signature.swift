import Foundation
import Security

private let readFailures = OSStatus(100_001)...OSStatus(100_255)
private let maxNameBytes = 128

let signatureOperations = ["signature.check"]

enum Signature: String {
    case valid, wrong, unreadable
    case noTeam = "no_team"
}

private struct Unread: Error {}

private struct Signer {
    let name: String?
    let team: String?

    init(of code: SecStaticCode) throws {
        var told: CFDictionary?
        guard SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &told) == errSecSuccess,
            let told = told as? [String: Any]
        else { throw Unread() }
        name = told[kSecCodeInfoIdentifier as String] as? String
        team = told[kSecCodeInfoTeamIdentifier as String] as? String
    }

    static func ofThisApp() throws -> Signer {
        var running: SecCode?
        var onDisk: SecStaticCode?
        guard SecCodeCopySelf([], &running) == errSecSuccess, let running,
            SecCodeCopyStaticCode(running, [], &onDisk) == errSecSuccess, let onDisk
        else { throw Unread() }
        return try Signer(of: onDisk)
    }
}

private func judged(_ status: OSStatus) -> Signature {
    switch status {
    case errSecSuccess: .valid
    case errSecCSStaticCodeNotFound, readFailures: .unreadable
    default: .wrong
    }
}

func signature(of path: String, named name: String, by team: String?) -> Signature {
    guard let team else { return .noTeam }
    var code: SecStaticCode?
    var fromApple: SecRequirement?
    let opened = SecStaticCodeCreateWithPath(URL(filePath: path) as CFURL, [], &code)
    guard let code else { return judged(opened) }
    guard SecRequirementCreateWithString("anchor apple generic" as CFString, [], &fromApple) == errSecSuccess
    else { return .unreadable }
    let everySlice = SecCSFlags(rawValue: kSecCSCheckAllArchitectures)
    let checked = judged(SecStaticCodeCheckValidity(code, [everySlice, .noNetworkAccess], fromApple))
    guard checked == .valid else { return checked }
    guard let signer = try? Signer(of: code) else { return .unreadable }
    return signer.name == name && signer.team == team ? .valid : .wrong
}

func performSignature(_ args: [String: Any]) throws -> [String: Any] {
    let path = try text(args, "path", maxPathBytes)
    let name = try text(args, "name", maxNameBytes)
    guard args.count == 2, path.hasPrefix("/") else {
        throw refusal("native_args_invalid", "an absolute path and a name are needed")
    }
    guard let own = try? Signer.ofThisApp() else { return ["verdict": Signature.unreadable.rawValue] }
    return ["verdict": signature(of: path, named: name, by: own.team).rawValue]
}
