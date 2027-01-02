// From macos: swiftc Sources/RustyFiles/FinderAlias.swift Tests/FinderAliasTests.swift -o alias-test && ./alias-test
import Foundation

@main
@MainActor
struct FinderAliasTests {
    static func main() async throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("rf-alias-tests-\(UUID().uuidString)")
        defer { try? fm.removeItem(at: root) }

        let docs = root.appendingPathComponent("Documents")
        let regularDir = docs.appendingPathComponent("RegularFolder")
        let targetDir = root.appendingPathComponent("TargetFolder")
        let otherTargetDir = root.appendingPathComponent("OtherTargetFolder")
        let packageDir = root.appendingPathComponent("Bundle.app")
        let regularFile = docs.appendingPathComponent("plain.txt")
        let targetFile = root.appendingPathComponent("target.txt")
        let brokenTarget = root.appendingPathComponent("DeletedTarget")

        for dir in [regularDir, targetDir, otherTargetDir, packageDir, brokenTarget] {
            try fm.createDirectory(at: dir, withIntermediateDirectories: true)
        }
        try Data("plain".utf8).write(to: regularFile)
        try Data("target".utf8).write(to: targetFile)

        func makeBookmarkAlias(to target: URL, at aliasURL: URL) throws {
            let data = try target.bookmarkData(options: [.suitableForBookmarkFile], includingResourceValuesForKeys: nil, relativeTo: nil)
            try URL.writeBookmarkData(data, to: aliasURL)
        }

        let dirAlias = docs.appendingPathComponent("TargetFolderAlias")
        let fileAlias = docs.appendingPathComponent("TargetFileAlias")
        let packageAlias = docs.appendingPathComponent("PackageAlias")
        let brokenAlias = docs.appendingPathComponent("BrokenAlias")
        let dirSymlink = docs.appendingPathComponent("DirSymlink")
        let fileSymlink = docs.appendingPathComponent("FileSymlink")

        try makeBookmarkAlias(to: targetDir, at: dirAlias)
        try makeBookmarkAlias(to: targetFile, at: fileAlias)
        try makeBookmarkAlias(to: packageDir, at: packageAlias)
        try makeBookmarkAlias(to: brokenTarget, at: brokenAlias)
        try fm.removeItem(at: brokenTarget)
        try fm.createSymbolicLink(at: dirSymlink, withDestinationURL: targetDir)
        try fm.createSymbolicLink(at: fileSymlink, withDestinationURL: targetFile)

        // 1. Classification: regular items, aliases, packages, broken alias, dataless files, and symlinks
        precondition(FinderAlias.resolve(regularDir) == .notAlias)
        precondition(FinderAlias.resolve(regularFile) == .notAlias)
        precondition(FinderAlias.resolve(dirSymlink) == .notAlias, "symlinks must not be misclassified as Finder aliases")
        precondition(FinderAlias.resolve(fileSymlink) == .notAlias)
        precondition(FinderAlias.resolve(dirAlias, flagsProvider: { _ in 0x4000_0000 }) == .notAlias,
                     "dataless online-only items must skip alias resolution")
        precondition(FinderAlias.resolve(brokenAlias) == .broken)
        precondition(FinderAlias.resolve(fileAlias).folderURL == nil)
        if case .file(let resolvedFile) = FinderAlias.resolve(fileAlias) {
            precondition(resolvedFile.standardizedFileURL == targetFile.standardizedFileURL)
        } else {
            preconditionFailure("expected .file for fileAlias")
        }
        precondition(FinderAlias.resolve(packageAlias).folderURL == nil, "package aliases must not open as columns")
        precondition(FinderAlias.resolve(dirAlias).folderURL?.standardizedFileURL == targetDir.standardizedFileURL)

        // 2. Async resolution off main thread + coalescing + cache hit
        let liveCache = FinderAliasCache(maxEntries: 16)
        let key = FinderAliasCache.key(dirAlias.path, size: 100, modifiedMs: 1000)
        precondition(liveCache.cached(key) == nil)
        var callCount = 0
        liveCache.request(dirAlias, key: key) { res in
            precondition(res.folderURL?.standardizedFileURL == targetDir.standardizedFileURL)
            callCount += 1
        }
        liveCache.request(dirAlias, key: key) { res in
            precondition(res.folderURL?.standardizedFileURL == targetDir.standardizedFileURL)
            callCount += 1
        }
        let deadline = Date().addingTimeInterval(3)
        while callCount < 2 && Date() < deadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        precondition(callCount == 2, "coalesced requests must both complete")
        precondition(liveCache.cached(key)?.folderURL?.standardizedFileURL == targetDir.standardizedFileURL)

        // 3. Target changed after resolution (key bump & explicit invalidation)
        try makeBookmarkAlias(to: otherTargetDir, at: dirAlias)
        let updatedKey = FinderAliasCache.key(dirAlias.path, size: 101, modifiedMs: 2000)
        precondition(liveCache.cached(updatedKey) == nil, "changed size/mtime key must miss cache")
        liveCache.invalidate(path: dirAlias.path)
        precondition(liveCache.cached(key) == nil, "invalidate(path:) must purge older key")

        var updatedResult: FinderAliasResolution?
        liveCache.request(dirAlias, key: updatedKey) { updatedResult = $0 }
        let d2 = Date().addingTimeInterval(3)
        while updatedResult == nil && Date() < d2 {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        precondition(updatedResult?.folderURL?.standardizedFileURL == otherTargetDir.standardizedFileURL)

        // 4. Stale async completion discarded when invalidated in-flight; re-request does not spawn duplicate concurrent work
        final class Counter: @unchecked Sendable {
            private let lock = NSLock()
            var invocations = 0
            var active = 0
            var maxActive = 0
            func enter() {
                lock.lock()
                invocations += 1
                active += 1
                maxActive = max(maxActive, active)
                lock.unlock()
            }
            func leave() {
                lock.lock()
                active -= 1
                lock.unlock()
            }
        }
        let staleCounter = Counter()
        let slowCache = FinderAliasCache(maxEntries: 16) { url in
            staleCounter.enter()
            try? await Task.sleep(nanoseconds: 80_000_000)
            staleCounter.leave()
            return url.lastPathComponent == "slowA" ? .folder(targetDir) : .broken
        }
        let slowA = docs.appendingPathComponent("slowA")
        let slowAKey = FinderAliasCache.key(slowA.path, size: 10, modifiedMs: 10)
        let slowAUpdatedKey = FinderAliasCache.key(slowA.path, size: 11, modifiedMs: 20)
        var staleCallbackFired = false
        var restartResult: FinderAliasResolution?
        slowCache.request(slowA, key: slowAKey) { _ in staleCallbackFired = true }
        // Trailing slash in forget(under:) must still match and invalidate slowA.
        slowCache.forget(under: docs.path + "/")
        // Re-requesting with an updated size/mtime key while slowA is still in-flight must wait for
        // completion and still drain when the in-flight key finishes.
        slowCache.request(slowA, key: slowAUpdatedKey) { restartResult = $0 }
        let d3 = Date().addingTimeInterval(2)
        while restartResult == nil && Date() < d3 {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        precondition(!staleCallbackFired, "invalidated in-flight resolution must not deliver stale result")
        precondition(restartResult == .folder(targetDir), "queued post-invalidation request must resolve cleanly after prior run ends")
        precondition(slowCache.cached(slowAUpdatedKey) == .folder(targetDir), "queued restart must populate updated key in cache")
        precondition(staleCounter.maxActive == 1, "re-request while path is in-flight must not execute concurrently")
        precondition(staleCounter.invocations == 2, "queued restart runs exactly once after first finishes")

        // 4b. FinderAliasCache.resolveQueue bounds concurrent resolutions to 4
        precondition(FinderAliasCache.resolveQueue.maxConcurrentOperationCount == 4)
        let sharedBatchDone = Counter()
        let batchStart = Date()
        for i in 0..<8 {
            let u = docs.appendingPathComponent("batch-\(i)")
            let k = FinderAliasCache.key(u.path, size: UInt64(i), modifiedMs: Int64(i))
            FinderAliasCache.shared.request(u, key: k) { _ in sharedBatchDone.enter() }
        }
        while sharedBatchDone.invocations < 8 && Date().timeIntervalSince(batchStart) < 3 {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        precondition(sharedBatchDone.invocations == 8)
        FinderAliasCache.shared.clear()

        // 5. Bounded eviction
        let smallCache = FinderAliasCache(maxEntries: 3) { _ in .notAlias }
        for i in 1...4 {
            let u = docs.appendingPathComponent("item-\(i)")
            let k = FinderAliasCache.key(u.path, size: UInt64(i), modifiedMs: Int64(i))
            var done = false
            smallCache.request(u, key: k) { _ in done = true }
            let d4 = Date().addingTimeInterval(1)
            while !done && Date() < d4 {
                try? await Task.sleep(nanoseconds: 5_000_000)
            }
        }
        precondition(smallCache.count == 3, "cache must remain bounded at maxEntries")
        let evictedKey = FinderAliasCache.key(docs.appendingPathComponent("item-1").path, size: 1, modifiedMs: 1)
        precondition(smallCache.cached(evictedKey) == nil, "oldest cache entry must be evicted")

        // 6. Unavailable / slow volume target simulation returns .broken and is cached
        let offlineCounter = Counter()
        let offlineCache = FinderAliasCache(maxEntries: 8) { _ in
            offlineCounter.invocations += 1
            return .broken
        }
        let offlineAlias = docs.appendingPathComponent("OfflineShareAlias")
        let offlineKey = FinderAliasCache.key(offlineAlias.path, size: 512, modifiedMs: 500)
        var offlineRes1: FinderAliasResolution?
        offlineCache.request(offlineAlias, key: offlineKey) { offlineRes1 = $0 }
        let d5 = Date().addingTimeInterval(1)
        while offlineRes1 == nil && Date() < d5 {
            try? await Task.sleep(nanoseconds: 5_000_000)
        }
        var offlineRes2: FinderAliasResolution?
        offlineCache.request(offlineAlias, key: offlineKey) { offlineRes2 = $0 }
        precondition(offlineRes1 == .broken && offlineRes2 == .broken)
        precondition(offlineCounter.invocations == 1, "broken/unavailable target resolution must be cached to avoid repeated stalls")

        print("PASS FinderAliasTests (classification, async cache, invalidation, stale guard, bounded eviction)")
    }
}
