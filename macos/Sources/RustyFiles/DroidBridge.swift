import AppKit

extension Notification.Name {
    static let rfDroidBridgeChanged = Notification.Name("rustyfiles.droidbridgeChanged")
}

/// rustyfiles' macOS host adapter for DroidBridge (`altafpasha/droidbridge`), the USB MTP
/// Android file manager add-on. Starts `droidbridge serve --data <dir> --downloads <dir>`,
/// discovers `rpc.json`, talks loopback JSON-RPC 2.0, exposes connected phones in the sidebar,
/// and tracks transfers as Status Center cards.
enum DroidBridge {
    static let id = "droidbridge"

    static var dataDir: URL {
        FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("rustyfiles", isDirectory: true)
            .appendingPathComponent("droidbridge", isDirectory: true)
    }

    static var isInstalled: Bool { Addons.installed(id) != nil }

    struct Device: Codable, Equatable, Sendable {
        let id: String
        let name: String
        let manufacturer: String?
        let model: String?
        let serial_number: String?
        let vendor_id: UInt16
        let product_id: UInt16
        let location_id: UInt64
        let usb_speed: String?
        let state: String
        let status_message: String?
    }

    struct Storage: Codable, Equatable, Sendable {
        let storage_key: String
        let storage_id: UInt32
        let description: String
        let volume_identifier: String
        let total_capacity: UInt64
        let free_space: UInt64
        let is_writable: Bool
        let storage_type: String
        let filesystem_type: String
    }

    struct DeviceDetails: Codable, Equatable, Sendable {
        let device: Device
        let storages: [Storage]
        let can_upload: Bool
        let can_delete: Bool
        let can_rename: Bool
        let can_create_folder: Bool
    }

    struct Entry: Codable, Equatable, Sendable {
        let path: String
        let storage_key: String
        let name: String
        let kind: String
        let size: UInt64
        let modified_unix_ms: Int64?
        let created_unix_ms: Int64?
        let format_code: UInt16
        let mime_hint: String?

        var isDir: Bool { kind == "directory" }
    }

    struct TransferInfo: Codable, Equatable, Sendable {
        let id: String
        let device_id: String
        let direction: String
        let local_path: String
        let remote_path: String
        let filename: String
        let source_label: String?
        let destination_label: String?
        let cut: Bool?
        let verified: Bool?
        let source_deleted: Bool?
        let warning: String?
        let bytes_transferred: UInt64
        let total_bytes: UInt64?
        let speed_bps: UInt64
        let eta_seconds: UInt64?
        let state: String
        let error: String?
    }

    struct ConflictProbeItem: Codable, Equatable, Sendable {
        let name: String
        let source_is_dir: Bool
        let destination_exists: Bool
        let destination_is_dir: Bool
    }

    struct PasteReply: Codable, Equatable, Sendable {
        let transfers: [TransferInfo]
        let created_dirs: Int
        let skipped: Int
        let warnings: [String]
    }

    // MARK: - Cross-transport Pasteboard Clipboard

    struct ClipboardEntry: Codable, Equatable, Sendable {
        let path: String
        let name: String
        let isDir: Bool
        let size: UInt64
    }

    struct ClipboardPayload: Codable, Equatable, Sendable {
        let deviceId: String
        let items: [ClipboardEntry]
        let cut: Bool
    }

    private static let pasteboardType = NSPasteboard.PasteboardType("com.rustyfiles.droidbridge.clipboard")

    static func copyToClipboard(_ entries: [Entry], deviceId: String, cut: Bool) {
        guard !entries.isEmpty else { return }
        let payload = ClipboardPayload(
            deviceId: deviceId,
            items: entries.map { ClipboardEntry(path: $0.path, name: $0.name, isDir: $0.isDir, size: $0.size) },
            cut: cut
        )
        guard let data = try? JSONEncoder().encode(payload) else { return }
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setData(data, forType: pasteboardType)
    }

    static func readClipboard() -> ClipboardPayload? {
        guard let data = NSPasteboard.general.data(forType: pasteboardType) else { return nil }
        return try? JSONDecoder().decode(ClipboardPayload.self, from: data)
    }

    static var hasClipboardItems: Bool {
        NSPasteboard.general.data(forType: pasteboardType) != nil
    }

    static func clearClipboardIfOwned() {
        if hasClipboardItems {
            NSPasteboard.general.clearContents()
        }
    }

    static func isCutPath(_ path: String, deviceId: String) -> Bool {
        guard let payload = readClipboard(), payload.cut, payload.deviceId == deviceId else { return false }
        return payload.items.contains { $0.path == path }
    }

    // MARK: - URL routing (`rustyfiles:droidbridge?device=<id>&path=<path>`)

    struct Target: Equatable, Sendable {
        let deviceId: String
        let path: String?
    }

    static func tabURL(deviceId: String, path: String? = nil) -> URL {
        var c = URLComponents()
        c.scheme = "rustyfiles"
        c.path = "droidbridge"
        var items = [URLQueryItem(name: "device", value: deviceId)]
        if let path, !path.isEmpty {
            items.append(URLQueryItem(name: "path", value: path))
        }
        c.queryItems = items
        return c.url!
    }

    static func parseURL(_ url: URL) -> Target? {
        guard url.scheme == "rustyfiles",
            let c = URLComponents(url: url, resolvingAgainstBaseURL: false),
            c.path == "droidbridge",
            let dev = c.queryItems?.first(where: { $0.name == "device" })?.value,
            !dev.isEmpty
        else { return nil }
        let path = c.queryItems?.first(where: { $0.name == "path" })?.value
        return Target(deviceId: dev, path: path)
    }

    // MARK: - Loopback JSON-RPC Client

    struct Rpc: Sendable {
        let port: Int
        let token: String

        func callRaw(_ method: String, _ arg: [String: Any] = [:]) throws -> Data {
            let body: [String: Any] = [
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": ["token:\(token)", arg],
            ]
            var request = URLRequest(url: URL(string: "http://127.0.0.1:\(port)/jsonrpc")!, timeoutInterval: 20)
            request.httpMethod = "POST"
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
            let done = DispatchSemaphore(value: 0)
            nonisolated(unsafe) var answer: Result<Data, Error> = .failure(URLError(.unknown))
            URLSession.shared.dataTask(with: request) { data, _, error in
                answer = data.map { .success($0) } ?? .failure(error ?? URLError(.badServerResponse))
                done.signal()
            }.resume()
            done.wait()
            let data = try answer.get()
            let json = try JSONSerialization.jsonObject(with: data) as? [String: Any] ?? [:]
            if let e = json["error"] as? [String: Any] {
                throw FileOps.Failure(message: e["message"] as? String ?? "DroidBridge error")
            }
            let resultObj = json["result"] ?? NSNull()
            return try JSONSerialization.data(withJSONObject: resultObj)
        }

        func call<T: Decodable>(_ method: String, _ arg: [String: Any] = [:], as type: T.Type = T.self) throws -> T {
            let raw = try callRaw(method, arg)
            return try JSONDecoder().decode(T.self, from: raw)
        }
    }

    private static func readRpc() -> Rpc? {
        guard let data = try? Data(contentsOf: dataDir.appendingPathComponent("rpc.json")),
            let v = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
            let port = v["port"] as? Int,
            let token = v["token"] as? String
        else { return nil }
        return Rpc(port: port, token: token)
    }

    private static func answers(_ r: Rpc) -> Bool {
        (try? r.callRaw("db.getVersion")) != nil
    }

    nonisolated static func running() -> Rpc? {
        readRpc().flatMap { answers($0) ? $0 : nil }
    }

    private static let connectLock = NSLock()

    /// Writes `host.json` beside the installed binary so launching `DroidBridge.app` directly
    /// shares RustyFiles' `dataDir` & `downloads` instead of spawning a second competing daemon.
    nonisolated static func registerHost() {
        guard let program = Addons.program(id) else { return }
        let fm = FileManager.default
        let downloads = fm.urls(for: .downloadsDirectory, in: .userDomainMask).first ?? dataDir
        let host: [String: Any] = ["data": dataDir.path, "downloads": downloads.path]
        if let d = try? JSONSerialization.data(withJSONObject: host, options: [.prettyPrinted, .withoutEscapingSlashes]) {
            try? d.write(to: program.deletingLastPathComponent().appendingPathComponent("host.json"), options: .atomic)
        }
    }

    static func connect() throws -> Rpc {
        connectLock.lock()
        defer { connectLock.unlock() }
        registerHost()
        if let r = readRpc(), answers(r) { return r }
        guard let program = Addons.program(id) else {
            throw FileOps.Failure(message: String(localized: "DroidBridge is not installed: Settings › Add-ons installs it."))
        }
        let fm = FileManager.default
        try? fm.createDirectory(at: dataDir, withIntermediateDirectories: true)
        try? fm.removeItem(at: dataDir.appendingPathComponent("rpc.json"))
        let downloads = fm.urls(for: .downloadsDirectory, in: .userDomainMask).first ?? dataDir
        let p = Process()
        p.executableURL = program
        p.arguments = ["serve", "--data", dataDir.path, "--downloads", downloads.path]
        p.standardInput = FileHandle.nullDevice
        let errPipe = Pipe()
        p.standardOutput = FileHandle.nullDevice
        p.standardError = errPipe
        try p.run()
        let until = Date().addingTimeInterval(15)
        while Date() < until {
            if !p.isRunning {
                let errText = String(data: errPipe.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
                throw FileOps.Failure(message: "DroidBridge exited early (\(p.terminationStatus)): \(errText.trimmingCharacters(in: .whitespacesAndNewlines))")
            }
            if let r = readRpc(), answers(r) {
                errPipe.fileHandleForReading.closeFile()
                return r
            }
            Thread.sleep(forTimeInterval: 0.15)
        }
        errPipe.fileHandleForReading.closeFile()
        if let r = readRpc() {
            do {
                _ = try r.callRaw("db.getVersion")
                return r
            } catch {
                throw FileOps.Failure(message: "DroidBridge RPC failed on port \(r.port): \(error.localizedDescription)")
            }
        }
        throw FileOps.Failure(message: String(localized: "DroidBridge did not start."))
    }

    nonisolated static func shutdownIfRunning() {
        if let r = running() {
            _ = try? r.callRaw("db.shutdown")
        }
    }

    // MARK: - Device Monitoring for Sidebar

    @MainActor private(set) static var devices: [Device] = []
    @MainActor private static var monitorTimer: Timer?
    @MainActor private static var polling = false

    @MainActor
    static func startMonitor() {
        guard isInstalled else {
            stopMonitor()
            return
        }
        refreshDevicesNow()
        guard monitorTimer == nil else { return }
        monitorTimer = Timer.scheduledTimer(withTimeInterval: 3.0, repeats: true) { _ in
            MainActor.assumeIsolated { refreshDevicesNow() }
        }
    }

    @MainActor
    static func stopMonitor() {
        monitorTimer?.invalidate()
        monitorTimer = nil
        if !devices.isEmpty {
            devices = []
            NotificationCenter.default.post(name: .rfDroidBridgeChanged, object: nil)
        }
        DispatchQueue.global(qos: .utility).async {
            DroidBridge.shutdownIfRunning()
        }
    }

    @MainActor
    static func refreshDevicesNow() {
        guard isInstalled, !polling else { return }
        polling = true
        Task.detached(priority: .utility) {
            let list: [Device] = (try? connect().call("db.refreshDevices", as: [Device].self)) ?? []
            await MainActor.run {
                polling = false
                let visible = list.filter { $0.state != "disconnected" }
                if visible != devices {
                    devices = visible
                    NotificationCenter.default.post(name: .rfDroidBridgeChanged, object: nil)
                }
            }
        }
    }

    // MARK: - Transfers via Status Center

    @MainActor
    static func download(deviceId: String, remotePath: String, name: String, into folder: URL, onDone: (@MainActor () -> Void)? = nil) {
        final class Flag: @unchecked Sendable { var cancelled = false }
        let flag = Flag()
        let card = StatusCenter.shared.add(title: String(localized: "Android: Downloading \(name)"), folder: folder, cancel: { flag.cancelled = true })
        let localTarget = folder.appendingPathComponent(name).path
        runTransfer(card: card, flag: { flag.cancelled }, start: { rpc in
            try rpc.call("db.download", [
                "device_id": deviceId,
                "remote_path": remotePath,
                "local_path": localTarget,
                "conflict_policy": "rename",
            ], as: TransferInfo.self)
        }, onDone: onDone)
    }

    @MainActor
    static func upload(deviceId: String, localURL: URL, remoteDir: String, onDone: (@MainActor () -> Void)? = nil) {
        final class Flag: @unchecked Sendable { var cancelled = false }
        let flag = Flag()
        let name = localURL.lastPathComponent
        let card = StatusCenter.shared.add(title: String(localized: "Android: Uploading \(name)"), folder: nil, cancel: { flag.cancelled = true })
        let remotePath = "\(remoteDir)/\(name)"
        runTransfer(card: card, flag: { flag.cancelled }, start: { rpc in
            try rpc.call("db.upload", [
                "device_id": deviceId,
                "local_path": localURL.path,
                "remote_path": remotePath,
                "conflict_policy": "rename",
            ], as: TransferInfo.self)
        }, onDone: onDone)
    }

    @MainActor
    static func pasteAndroidClipboard(
        intoLocalDir destDir: URL,
        forceMove: Bool = false,
        window: NSWindow?,
        onDone: (@MainActor () -> Void)? = nil
    ) {
        guard let payload = readClipboard(), !payload.items.isEmpty else { return }
        let cut = payload.cut || forceMove
        let wireItems: [[String: Any]] = payload.items.map {
            ["transport": "android", "device_id": payload.deviceId, "path": $0.path]
        }
        let wireDest: [String: Any] = ["transport": "local", "path": destDir.path]
        paste(
            items: wireItems,
            destination: wireDest,
            destinationLabel: destDir.lastPathComponent,
            cut: cut,
            folderForCard: destDir,
            window: window,
            onAccepted: {
                if payload.cut { clearClipboardIfOwned() }
            },
            onDone: onDone
        )
    }

    @MainActor
    static func paste(
        items: [[String: Any]],
        destination: [String: Any],
        destinationLabel: String,
        cut: Bool,
        folderForCard: URL?,
        window: NSWindow?,
        onAccepted: (@MainActor () -> Void)? = nil,
        onDone: (@MainActor () -> Void)? = nil
    ) {
        guard !items.isEmpty else { return }
        let safeItems = SendableJSON(value: items)
        let safeDest = SendableJSON(value: destination)
        Task.detached(priority: .userInitiated) {
            do {
                let rpc = try connect()
                let conflicts = try rpc.call("db.probeConflicts", [
                    "items": safeItems.value,
                    "destination": safeDest.value,
                    "cut": cut,
                    "conflict_policy": "fail",
                ], as: [ConflictProbeItem].self)

                var chosenPolicy = "rename"
                if !conflicts.isEmpty {
                    let choice = await MainActor.run {
                        promptConflictChoice(conflicts: conflicts, destinationLabel: destinationLabel, cut: cut)
                    }
                    guard let choice else { return }
                    chosenPolicy = choice
                }

                await MainActor.run { onAccepted?() }

                let reply = try rpc.call("db.paste", [
                    "items": safeItems.value,
                    "destination": safeDest.value,
                    "cut": cut,
                    "conflict_policy": chosenPolicy,
                ], as: PasteReply.self)

                await MainActor.run {
                    if reply.transfers.isEmpty {
                        onDone?()
                        return
                    }
                    final class BatchTracker: @unchecked Sendable {
                        var remaining: Int
                        let onDone: (@MainActor () -> Void)?
                        init(count: Int, onDone: (@MainActor () -> Void)?) {
                            self.remaining = count
                            self.onDone = onDone
                        }
                    }
                    let tracker = BatchTracker(count: reply.transfers.count, onDone: onDone)
                    for tx in reply.transfers {
                        final class Flag: @unchecked Sendable { var cancelled = false }
                        let flag = Flag()
                        let verb = (tx.cut == true) ? String(localized: "Moving") : String(localized: "Copying")
                        let card = StatusCenter.shared.add(
                            title: "Android: \(verb) \(tx.filename)",
                            folder: folderForCard,
                            cancel: { flag.cancelled = true }
                        )
                        trackTransfer(card: card, flag: { flag.cancelled }, initialInfo: tx) {
                            tracker.remaining -= 1
                            if tracker.remaining <= 0 {
                                tracker.onDone?()
                            }
                        }
                    }
                }
            } catch {
                let msg = error.localizedDescription
                await MainActor.run {
                    let card = StatusCenter.shared.add(title: String(localized: "Android: Paste failed"), folder: folderForCard, cancel: nil)
                    card.fail(msg)
                }
            }
        }
    }

    @MainActor
    private static func promptConflictChoice(conflicts: [ConflictProbeItem], destinationLabel: String, cut: Bool) -> String? {
        let a = NSAlert()
        let first = conflicts.first?.name ?? "item"
        a.messageText = cut ? String(localized: "Move conflict") : String(localized: "Copy conflict")
        if conflicts.count == 1 {
            a.informativeText = String(localized: "An item named “\(first)” already exists in \(destinationLabel).")
        } else {
            a.informativeText = String(localized: "\(conflicts.count) conflicting items (starting with “\(first)”) already exist in \(destinationLabel).")
        }
        a.addButton(withTitle: String(localized: "Replace"))
        a.addButton(withTitle: String(localized: "Keep Both"))
        a.addButton(withTitle: String(localized: "Skip"))
        a.addButton(withTitle: String(localized: "Cancel"))
        switch a.runModal() {
        case .alertFirstButtonReturn: return "overwrite"
        case .alertSecondButtonReturn: return "rename"
        case .alertThirdButtonReturn: return "skip"
        default: return nil
        }
    }

    @MainActor
    private static func trackTransfer(
        card: StatusCenter.Card,
        flag: @escaping @Sendable () -> Bool,
        initialInfo: TransferInfo,
        onDone: (@MainActor () -> Void)?
    ) {
        runTransfer(card: card, flag: flag, start: { _ in initialInfo }, onDone: onDone)
    }

    private struct SendableJSON: @unchecked Sendable {
        let value: Any
    }

    @MainActor
    private static func runTransfer(
        card: StatusCenter.Card,
        flag: @escaping @Sendable () -> Bool,
        start: @escaping @Sendable (Rpc) throws -> TransferInfo,
        onDone: (@MainActor () -> Void)?
    ) {
        Task.detached(priority: .utility) {
            func onMain(_ body: @escaping @MainActor () -> Void) { DispatchQueue.main.async { MainActor.assumeIsolated(body) } }
            do {
                let rpc = try connect()
                var info = try start(rpc)
                var cancelSent = false
                while true {
                    if flag(), !cancelSent {
                        cancelSent = true
                        _ = try? rpc.callRaw("db.cancelTransfer", ["transfer_id": info.id])
                    }
                    let doneBytes = info.bytes_transferred
                    let totalBytes = max(info.total_bytes ?? doneBytes, doneBytes)
                    onMain { card.update(done: doneBytes, total: totalBytes) }

                    switch info.state {
                    case "completed":
                        if let warn = info.warning, !warn.isEmpty {
                            onMain { card.fail(warn); onDone?() }
                        } else {
                            onMain { card.succeed(); onDone?() }
                        }
                        return
                    case "cancelled":
                        onMain { card.cancelled(); onDone?() }
                        return
                    case "failed":
                        let msg = info.error ?? String(localized: "Transfer failed.")
                        onMain { card.fail(msg); onDone?() }
                        return
                    default:
                        break
                    }
                    try await Task.sleep(for: .milliseconds(250))
                    info = try rpc.call("db.getTransfer", ["transfer_id": info.id], as: TransferInfo.self)
                }
            } catch {
                let msg = error.localizedDescription
                onMain { card.fail(msg) }
            }
        }
    }
}
