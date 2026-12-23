import Foundation

enum Frame {
    case whole(Data)
    case overCap
}

struct Frames {
    static let maxBytes = 1024 * 1024

    private var bytes = FileHandle.standardInput.bytes.makeAsyncIterator()
    private var skipsToNextFrame = false

    mutating func next() async throws -> Frame? {
        var frame: [UInt8] = []
        while let byte = try await bytes.next() {
            if byte == 0x0A {
                if frame.isEmpty {
                    skipsToNextFrame = false
                    continue
                }
                return .whole(Data(frame))
            }
            if skipsToNextFrame { continue }
            if frame.count == Self.maxBytes {
                skipsToNextFrame = true
                return .overCap
            }
            frame.append(byte)
        }
        return frame.isEmpty ? nil : .whole(Data(frame))
    }
}
