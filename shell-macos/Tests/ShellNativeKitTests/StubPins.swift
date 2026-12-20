import Testing

import ShellNativeKit27Stub
#if !SHELL_NATIVE_KIT_STUB
import ShellNativeKit27
#endif

@testable import ShellNativeKit

@Suite struct StubPins {
    @Test func every_operation_of_the_stub_names_what_is_missing() {
        #expect(!ShellNativeKit27Stub.Kit27.liveActivities)
        #expect(ShellNativeKit27Stub.Kit27.needsMacOS273)
        for op in ShellNativeKit27Stub.Kit27.operations {
            let refused = answered { try ShellNativeKit27Stub.Kit27.run(op, [:]) }
            #expect(refused["code"] as? String == "needs_macos_27_3", "\(op)")
        }
    }

    #if !SHELL_NATIVE_KIT_STUB
    @Test func the_twins_answer_to_the_same_names() {
        #expect(ShellNativeKit27Stub.Kit27.operations == ShellNativeKit27.Kit27.operations)
        #expect(ShellNativeKit27.Kit27.operations == [
            "activity.start", "activity.update", "activity.end", "activity.end_all", "activity.list",
        ])
    }
    #endif

    @Test func the_kit_hands_them_on_and_its_own_names_stay_apart() {
        for op in ShellNativeKit27Stub.Kit27.operations {
            let code = answered { try perform(op, [:]) }["code"] as? String
            #expect(["needs_macos_27_3", "native_unavailable"].contains(code), "\(op)")
            #expect(!ownOperations.contains(op))
        }
    }
}
