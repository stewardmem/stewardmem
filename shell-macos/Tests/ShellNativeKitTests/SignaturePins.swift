import Foundation
import Testing

@testable import ShellNativeKit

private func told(_ tool: String, _ arguments: [String]) throws -> String {
    let process = Process()
    process.executableURL = URL(filePath: tool)
    process.arguments = arguments
    let pipe = Pipe()
    process.standardOutput = pipe
    process.standardError = pipe
    try process.run()
    let text = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
    process.waitUntilExit()
    return text
}

private func field(_ name: String, of code: String) throws -> String? {
    try told("/usr/bin/codesign", ["-dv", code]).split(separator: "\n")
        .first { $0.hasPrefix(name + "=") }
        .map { String($0.dropFirst(name.count + 1)) }
}

private func call(_ args: [String: Any]) throws -> [String: Any] {
    let json = String(decoding: try JSONSerialization.data(withJSONObject: args), as: UTF8.self)
    var out: UnsafeMutablePointer<CChar>?
    #expect(smnCall("signature.check", json, &out) == 0)
    defer { smnFree(out) }
    let text = String(cString: try #require(out))
    return try #require(JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any])
}

@Suite struct SignaturePins {
    private let path: String
    private let name: String
    private let team: String
    private let folder = FileManager.default.temporaryDirectory.appending(path: "sig-\(UUID().uuidString)")

    init() throws {
        path = try told("/usr/bin/xcrun", ["-f", "SetFile"]).trimmingCharacters(in: .whitespacesAndNewlines)
        name = try #require(try field("Identifier", of: path))
        team = try #require(try field("TeamIdentifier", of: path))
        try #require(team.count == 10)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    private func copy(_ change: (inout Data) throws -> Void = { _ in }) throws -> String {
        var bytes = try Data(contentsOf: URL(filePath: path))
        try change(&bytes)
        let made = folder.appending(path: UUID().uuidString)
        try bytes.write(to: made)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: made.path)
        return made.path
    }

    private func signedAgain(_ claims: String...) throws -> String {
        let made = try copy()
        _ = try told("/usr/bin/codesign", ["-f", "-s", "-", "-i", name] + claims + [made])
        #expect(try field("Signature", of: made) == "adhoc")
        return made
    }

    private func answer(_ path: String, _ name: String? = nil, _ team: String? = nil) -> Signature {
        signature(of: path, named: name ?? self.name, by: team ?? self.team)
    }

    private func forget() { try? FileManager.default.removeItem(at: folder) }

    @Test func a_same_version_swap_trips_the_signature_gate() throws {
        defer { forget() }
        #expect(answer(path) == .valid)
        #expect(answer(try copy()) == .valid)
        #expect(answer(try signedAgain()) == .wrong)
        let claimed = try signedAgain("--team-identifier", team)
        #expect(try field("TeamIdentifier", of: claimed) == team)
        #expect(answer(claimed) == .wrong)
        #expect(answer(try copy { $0[$0.count / 4] ^= 1 }) == .wrong)
        #expect(answer(try copy { $0 = Data("#!/bin/sh\n".utf8) }) == .wrong)
    }

    @Test func a_program_signed_under_another_name_refuses() throws {
        defer { forget() }
        #expect(answer(path, "brain-server") == .wrong)
        #expect(answer(path, name.uppercased()) == .wrong)
    }

    @Test func a_program_of_another_team_refuses() throws {
        defer { forget() }
        let ours = "JHB4UNPL3G"
        #expect(answer(path, name, ours) == .wrong)
        #expect(answer("/bin/ls", "com.apple.ls") == .wrong)
        let claims = try copy { bytes in
            let place = try #require(bytes.range(of: Data(team.utf8)))
            bytes.replaceSubrange(place, with: Data(ours.utf8))
        }
        #expect(try field("TeamIdentifier", of: claims) == ours)
        #expect(answer(claims, name, ours) == .wrong)
    }

    @Test func a_program_that_cannot_be_read_refuses() throws {
        defer { forget() }
        #expect(answer(folder.appending(path: "absent").path) == .unreadable)
        let locked = try copy()
        try FileManager.default.setAttributes([.posixPermissions: 0], ofItemAtPath: locked)
        #expect(answer(locked) == .unreadable)
    }

    @Test func the_running_app_is_judged_by_its_own_signature() throws {
        defer { forget() }
        let own = try field("TeamIdentifier", of: String(ProcessInfo.processInfo.processIdentifier))
        #expect(signature(of: try signedAgain(), named: name, by: nil) == .noTeam)
        let answered = try call(["path": try signedAgain(), "name": name])
        let verdict = (answered["value"] as? [String: Any])?["verdict"] as? String
        #expect(verdict == (own == "not set" ? "no_team" : "wrong"))
    }

    @Test func a_check_needs_a_path_and_a_name_and_nothing_else() throws {
        defer { forget() }
        for args in [
            [:], ["path": path], ["name": name], ["path": "SetFile", "name": name], ["path": path, "name": ""],
            ["path": path, "name": name, "team": team], ["path": path, "name": 1],
        ] as [[String: Any]] {
            #expect(try call(args)["code"] as? String == "native_args_invalid")
        }
    }
}
