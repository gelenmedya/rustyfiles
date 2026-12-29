import AppKit
import Network

extension Notification.Name {
    /// The saved servers, or which of them answer, changed: the sidebar draws them again.
    static let rfServersChanged = Notification.Name("rfServersChanged")
}

/// Which of the sidebar's servers answer: each one's port is tried when it is first shown, when
/// the network changes (another Wi-Fi) and every 30 s (a server switched off).
@MainActor
final class ServerStatus {
    static let shared = ServerStatus()

    private var watched: [String: URL] = [:]
    private var offline: Set<String> = []
    private var probes: [String: NWConnection] = [:]
    private let monitor = NWPathMonitor()

    private init() {
        monitor.pathUpdateHandler = { _ in Task { @MainActor in ServerStatus.shared.checkAll() } }
        monitor.start(queue: .main)
        Timer.scheduledTimer(withTimeInterval: 30, repeats: true) { _ in
            MainActor.assumeIsolated { ServerStatus.shared.checkAll() }
        }
    }

    func isOffline(_ url: URL) -> Bool { offline.contains(ConnectServer.key(url)) }

    func watch(_ urls: [URL]) {
        let new = Dictionary(urls.map { (ConnectServer.key($0), $0) }, uniquingKeysWith: { a, _ in a })
        let added = new.filter { watched[$0.key] == nil }
        watched = new
        added.forEach { probe($0.key, $0.value) }
    }

    func checkAll() { watched.forEach { probe($0.key, $0.value) } }

    private func probe(_ key: String, _ url: URL) {
        let ports = ["smb": 445, "cifs": 445, "afp": 548, "nfs": 2049, "ftp": 21, "http": 80, "https": 443]
        // an unknown kind of address is never marked
        guard let host = url.host, let number = url.port ?? ports[url.scheme?.lowercased() ?? ""],
            let port = UInt16(exactly: number).flatMap(NWEndpoint.Port.init(rawValue:))
        else { return }
        probes[key]?.cancel()
        let c = NWConnection(host: NWEndpoint.Host(host), port: port, using: .tcp)
        probes[key] = c
        let finish: @MainActor (Bool) -> Void = { [weak self] ok in
            // a later probe of the same server replaces this one's answer
            guard let self, self.probes[key] === c else { return }
            self.probes[key] = nil
            // Local Network access denied says nothing about the server: no mark
            let ok = ok || c.currentPath?.unsatisfiedReason == .localNetworkDenied
            c.cancel()
            let changed = ok ? self.offline.remove(key) != nil : self.offline.insert(key).inserted
            if changed { NotificationCenter.default.post(name: .rfServersChanged, object: nil) }
        }
        c.stateUpdateHandler = { state in
            MainActor.assumeIsolated {
                switch state {
                case .ready: finish(true)
                case .waiting, .failed: finish(false)
                default: break
                }
            }
        }
        c.start(queue: .main)
        DispatchQueue.main.asyncAfter(deadline: .now() + 5) { MainActor.assumeIsolated { finish(false) } }
    }
}
