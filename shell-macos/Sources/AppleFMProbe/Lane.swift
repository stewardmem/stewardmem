public actor Lane {
    public static let maxWaiting = 32

    public typealias Work = @Sendable () async -> Void

    private var waiting: [(id: String, work: Work)] = []
    private var running: (id: String, task: Task<Void, Never>)?

    public init() {}

    public func add(_ id: String, _ work: @escaping Work) -> Bool {
        guard waiting.count < Self.maxWaiting else { return false }
        waiting.append((id, work))
        startNext()
        return true
    }

    public func cancel(_ id: String) -> Bool {
        if let running, running.id == id {
            running.task.cancel()
            return false
        }
        guard let place = waiting.firstIndex(where: { $0.id == id }) else { return false }
        waiting.remove(at: place)
        return true
    }

    public func drain() async {
        while let running {
            await running.task.value
        }
    }

    private func startNext() {
        guard running == nil, !waiting.isEmpty else { return }
        let next = waiting.removeFirst()
        running = (
            next.id,
            Task {
                await next.work()
                running = nil
                startNext()
            }
        )
    }
}
