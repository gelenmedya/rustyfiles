import Foundation

/// Result of resolving a Finder alias without showing UI or mounting unavailable volumes.
enum FinderAliasResolution: Equatable, Sendable {
    case notAlias
    case folder(URL)
    case file(URL)
    case broken

    var folderURL: URL? {
        if case .folder(let url) = self { return url }
        return nil
    }
}

/// A Finder alias is a small file of its own, not a symbolic link, so the listing sees a file and
/// opening it handed it to Finder, which showed the folder there (issue 2344).
enum FinderAlias {
    private static let datalessFlag: UInt32 = 0x4000_0000

    /// Returns true when `url` is marked online-only (`SF_DATALESS`) by macOS File Provider.
    static func isDataless(_ url: URL, flagsProvider: ((String) -> UInt32?)? = nil) -> Bool {
        if let flagsProvider {
            return (flagsProvider(url.path) ?? 0) & datalessFlag != 0
        }
        var st = stat()
        return lstat(url.path, &st) == 0 && (st.st_flags & datalessFlag) != 0
    }

    /// Classifies and resolves a Finder alias without UI, automatic volume mounting, or
    /// materializing dataless cloud files. Symbolic links return `.notAlias`.
    static func resolve(_ url: URL, flagsProvider: ((String) -> UInt32?)? = nil) -> FinderAliasResolution {
        if isDataless(url, flagsProvider: flagsProvider) {
            return .notAlias
        }
        guard let v = try? url.resourceValues(forKeys: [.isAliasFileKey, .isSymbolicLinkKey]) else {
            return .notAlias
        }
        if v.isSymbolicLink == true || v.isAliasFile != true {
            return .notAlias
        }
        guard let target = try? URL(resolvingAliasFileAt: url, options: [.withoutUI, .withoutMounting]),
              let t = try? target.resourceValues(forKeys: [.isDirectoryKey, .isPackageKey])
        else { return .broken }
        if t.isDirectory == true, t.isPackage != true {
            return .folder(target)
        }
        return .file(target)
    }

    /// The folder an alias points to, or nil: not an alias, a file's alias, a package, or one that
    /// cannot be resolved without asking or mounting a disk (that one still goes to Finder).
    static func folder(_ url: URL) -> URL? {
        resolve(url).folderURL
    }

    /// What an alias or a symbolic link points to, file or folder, for Show Original (issue 3774):
    /// nil for anything else, or when the original is gone or would need a disk mounted.
    static func original(_ url: URL) -> URL? {
        if isDataless(url) { return nil }
        guard let v = try? url.resourceValues(forKeys: [.isAliasFileKey, .isSymbolicLinkKey]),
            v.isAliasFile == true || v.isSymbolicLink == true,
            let target = try? URL(resolvingAliasFileAt: url, options: [.withoutUI, .withoutMounting]),
            target.standardizedFileURL != url.standardizedFileURL,
            FileManager.default.fileExists(atPath: target.path)
        else { return nil }
        return target
    }
}

/// Bounded main-actor cache and bounded-concurrency async resolver for Finder aliases so UI
/// rendering, selection, and open actions never block the main thread or starve Swift's
/// cooperative thread pool on unavailable disks or network shares (issue 7647).
@MainActor
final class FinderAliasCache {
    static let shared = FinderAliasCache()

    typealias Resolver = @Sendable (URL) async -> FinderAliasResolution

    nonisolated static let resolveQueue: OperationQueue = {
        let q = OperationQueue()
        q.name = "rustyfiles.finder-alias"
        q.maxConcurrentOperationCount = 4
        q.qualityOfService = .utility
        return q
    }()

    private let maxEntries: Int
    private let resolver: Resolver
    private var entries: [String: FinderAliasResolution] = [:]
    private var order: [String] = []
    private var pending: [String: (id: UInt64, callbacks: [(FinderAliasResolution) -> Void])] = [:]
    private var runningPaths: Set<String> = []
    private var waitingRestart: [String: (url: URL, key: String, callbacks: [(FinderAliasResolution) -> Void])] = [:]
    private var nextTaskID: UInt64 = 0

    init(
        maxEntries: Int = 2048,
        resolver: @escaping Resolver = { url in
            await withCheckedContinuation { continuation in
                resolveQueue.addOperation {
                    continuation.resume(returning: FinderAlias.resolve(url))
                }
            }
        }
    ) {
        self.maxEntries = max(1, maxEntries)
        self.resolver = resolver
    }

    nonisolated static func key(_ path: String, size: UInt64, modifiedMs: Int64) -> String {
        "\(path)\u{0}\(size)\u{0}\(modifiedMs)"
    }

    private static func path(of key: String) -> String {
        guard let end = key.firstIndex(of: "\u{0}") else { return key }
        return String(key[..<end])
    }

    var count: Int { entries.count }

    func cached(_ key: String) -> FinderAliasResolution? {
        entries[key]
    }

    func request(_ url: URL, key: String, done: @escaping (FinderAliasResolution) -> Void) {
        if let hit = entries[key] {
            done(hit)
            return
        }
        if var existing = pending[key] {
            existing.callbacks.append(done)
            pending[key] = existing
            return
        }
        let itemPath = Self.path(of: key)
        if runningPaths.contains(itemPath) {
            if var queued = waitingRestart[itemPath], queued.key == key {
                queued.url = url
                queued.callbacks.append(done)
                waitingRestart[itemPath] = queued
            } else {
                waitingRestart[itemPath] = (url: url, key: key, callbacks: [done])
            }
            return
        }
        start(url: url, key: key, path: itemPath, callbacks: [done])
    }

    private func start(url: URL, key: String, path: String, callbacks: [(FinderAliasResolution) -> Void]) {
        nextTaskID += 1
        let taskID = nextTaskID
        pending[key] = (id: taskID, callbacks: callbacks)
        runningPaths.insert(path)
        let resolve = resolver
        Task { @MainActor [weak self] in
            let result = await resolve(url)
            guard let self else { return }
            self.runningPaths.remove(path)
            if let active = self.pending[key], active.id == taskID {
                self.pending.removeValue(forKey: key)
                self.store(result, forKey: key)
                for cb in active.callbacks { cb(result) }
            }
            if let restart = self.waitingRestart.removeValue(forKey: path), !self.runningPaths.contains(path) {
                self.start(url: restart.url, key: restart.key, path: path, callbacks: restart.callbacks)
            }
        }
    }

    private func store(_ result: FinderAliasResolution, forKey key: String) {
        if entries[key] == nil {
            if order.count >= maxEntries {
                let oldest = order.removeFirst()
                entries.removeValue(forKey: oldest)
            }
            order.append(key)
        }
        entries[key] = result
    }

    func invalidate(path: String) {
        let prefix = path + "\u{0}"
        for k in entries.keys where k.hasPrefix(prefix) { entries.removeValue(forKey: k) }
        order.removeAll { $0.hasPrefix(prefix) }
        for k in pending.keys where k.hasPrefix(prefix) { pending.removeValue(forKey: k) }
        waitingRestart.removeValue(forKey: path)
    }

    func forget(under prefix: String) {
        var base = prefix
        while base.count > 1, base.hasSuffix("/") { base.removeLast() }
        let sep = base == "/" ? "/" : base + "/"
        let matches: (String) -> Bool = { k in
            let p = Self.path(of: k)
            return p == base || p.hasPrefix(sep)
        }
        for k in entries.keys where matches(k) { entries.removeValue(forKey: k) }
        order.removeAll(where: matches)
        for k in pending.keys where matches(k) { pending.removeValue(forKey: k) }
        for p in waitingRestart.keys where p == base || p.hasPrefix(sep) { waitingRestart.removeValue(forKey: p) }
    }

    func clear() {
        entries.removeAll()
        order.removeAll()
        pending.removeAll()
        waitingRestart.removeAll()
    }
}
