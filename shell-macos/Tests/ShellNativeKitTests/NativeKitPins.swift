import Foundation
import Testing

@testable import ShellNativeKit

private func call(_ op: String?, _ args: [CChar]?) -> (status: Int32, answer: [String: Any]) {
    var out: UnsafeMutablePointer<CChar>?
    let status = op.map { $0.withCString { smnCall($0, args, &out) } } ?? smnCall(nil, args, &out)
    defer { smnFree(out) }
    let text = out.map { String(cString: $0) } ?? "{}"
    return (status, (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any] ?? [:])
}

private func json(_ text: String) -> [CChar] { Array(text.utf8CString) }

@Suite(.serialized) struct NativeKitPins {
    @Test func an_unknown_operation_is_refused_by_name() {
        for op in ["activity.launch", "", "CAPABILITIES", nil] {
            let (status, answer) = call(op, json("{}"))
            #expect(status == 0)
            #expect(answer["ok"] as? Bool == false)
            #expect(answer["code"] as? String == "native_operation_unknown")
            #expect(answer["message"] is String)
        }
    }

    @Test func capabilities_answers_two_keys_and_no_other() throws {
        let answer = call("capabilities", json("{}")).answer
        #expect(answer["ok"] as? Bool == true)
        let value = try #require(answer["value"] as? [String: Any])
        #expect(Set(value.keys) == ["live_activities", "needs_macos_27_3"])
        #expect(value.values.allSatisfy { $0 is Bool })
        if value["needs_macos_27_3"] as? Bool == true { #expect(value["live_activities"] as? Bool == false) }
    }

    @Test func arguments_that_are_not_an_object_are_refused() {
        let wrong: [[CChar]?] = [
            nil, json(""), json("[]"), json("7"), json("{"), [CChar(bitPattern: 0xFF), 0],
            json("{\"a\":\"" + String(repeating: "x", count: 64 * 1024) + "\"}"),
        ]
        for args in wrong {
            #expect(call("capabilities", args).answer["code"] as? String == "native_args_invalid")
        }
    }

    @Test func a_thrown_error_comes_back_as_an_answer() {
        let cocoa = answered { throw CocoaError(.fileNoSuchFile) }
        #expect(cocoa["ok"] as? Bool == false)
        #expect(cocoa["code"] as? String == "NSCocoaErrorDomain.4")
        let named = answered { throw refusal("native_unavailable", "not here") }
        #expect(named["code"] as? String == "native_unavailable")
        #expect(named["message"] as? String == "not here")
    }

    @Test func a_missing_out_pointer_is_a_status_and_never_a_write() {
        #expect("capabilities".withCString { smnCall($0, nil, nil) } == 1)
    }

    @Test func every_buffer_handed_out_is_given_back() throws {
        func alive() throws -> Int {
            try #require((call("anchor", json("{}")).answer["value"] as? [String: Any])?["alive"] as? Int)
        }
        #expect(try alive() == 0)
        var held: UnsafeMutablePointer<CChar>?
        #expect("nothing".withCString { smnCall($0, json("{}"), &held) } == 0)
        #expect(try alive() == 1)
        smnFree(held)
        smnFree(nil)
        for _ in 0..<1_000 { _ = call("nothing", json("{}")) }
        #expect(try alive() == 0)
    }
}
