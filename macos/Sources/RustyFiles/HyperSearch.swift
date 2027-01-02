import AppKit
import UniformTypeIdentifiers

// MARK: - settings

extension AppSettings {
    /// General › Startup › HyperSearch: the search panel and its shortcut, off until it is switched on.
    static var hyperSearch: Bool {
        get { UserDefaults.standard.bool(forKey: "hyperSearch") }
        set {
            UserDefaults.standard.set(newValue, forKey: "hyperSearch")
            GlobalHotKey.apply()
            if newValue { HyperSearchAccess.ask() }
            NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "hyperSearch"])
        }
    }

    /// HyperSearch's shortcut (GlobalHotKey.searchChoices). ⌥Space to start with, the Mac's
    /// form of Alt+Space on Windows.
    static var hyperSearchHotKey: String {
        get {
            let saved = UserDefaults.standard.string(forKey: "hyperSearchHotKey") ?? "opt-space"
            // the shortcut that opens a window took that key since: the first free one
            return saved != globalHotKey ? saved : GlobalHotKey.searchChoices.first { $0.id != globalHotKey }?.id ?? saved
        }
        set {
            UserDefaults.standard.set(newValue, forKey: "hyperSearchHotKey")
            GlobalHotKey.apply()
            NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "hyperSearchHotKey"])
        }
    }

    /// HyperSearch keeps what was opened in it, for Recent and Best match (HyperSearchMemory).
    /// Off until it is switched on, and switching it off deletes what was kept.
    static var hyperSearchRemember: Bool {
        get { UserDefaults.standard.bool(forKey: "hyperSearchRemember") }
        set {
            UserDefaults.standard.set(newValue, forKey: "hyperSearchRemember")
            if !newValue { HyperSearchMemory.wipe() }
            NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "hyperSearchRemember"])
        }
    }

    /// HyperSearch lists Chrome's and Edge's bookmarks (the Windows app's `quick_search_bookmarks`).
    /// Off until it is switched on: macOS keeps a browser's folder from other apps (measured
    /// on macOS 27.2.1: it does not ask, the folder cannot be opened), and rustyfiles reads it
    /// only with Full Disk Access. Where it does not have that yet, System Settings opens at
    /// that list when the switch goes on.
    static var hyperSearchBookmarks: Bool {
        get { UserDefaults.standard.bool(forKey: "hyperSearchBookmarks") }
        set {
            UserDefaults.standard.set(newValue, forKey: "hyperSearchBookmarks")
            HyperSearchBookmarks.changed()
            if newValue { HyperSearchBookmarks.ask() }
            NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "hyperSearchBookmarks"])
        }
    }

    /// HyperSearch lists Safari's bookmarks too. Off until it is switched on: Safari's file is
    /// read only with Full Disk Access, and where rustyfiles does not have it yet, System
    /// Settings opens at that list when the switch goes on.
    static var hyperSearchSafari: Bool {
        get { UserDefaults.standard.bool(forKey: "hyperSearchSafari") }
        set {
            UserDefaults.standard.set(newValue, forKey: "hyperSearchSafari")
            HyperSearchBookmarks.changed()
            if newValue { HyperSearchBookmarks.ask() }
            NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "hyperSearchSafari"])
        }
    }

    /// The search engine of HyperSearch's last row (HyperSearchWeb.engines), Google to start
    /// with, as in the Windows app (`web_search`).
    static var hyperSearchWeb: String {
        get {
            let saved = UserDefaults.standard.string(forKey: "hyperSearchWeb") ?? ""
            return HyperSearchWeb.engines.contains { $0.id == saved } ? saved : "google"
        }
        set {
            UserDefaults.standard.set(newValue, forKey: "hyperSearchWeb")
            NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "hyperSearchWeb"])
        }
    }
}

// MARK: - a question to Spotlight's index

/// One question to the index macOS keeps (Spotlight, through NSMetadataQuery): a condition and
/// where to look. The paths found are handed over in batches as they arrive, on the query's own
/// queue, so nothing waits on the main thread; `stop()` ends it early. It knows nothing about
/// names or about HyperSearch, so a search in file contents can use it the same way.
final class SpotlightQuery: NSObject, @unchecked Sendable {
    private let query = NSMetadataQuery()
    private let queue: OperationQueue
    private let limit: Int
    private let found: ([String], Bool) -> Void
    // both on the queue only
    private var taken = 0
    private var ended = false

    /// `found` gets the paths that are new and whether that was all, on the query's queue. The
    /// search ends by itself after `limit` paths. The scope to start with is the local disks;
    /// the "indexed" one (NSMetadataQueryIndexedLocalComputerScope) finds nothing on macOS 27.2.
    /// Two questions can share one `queue` (it must run one operation at a time), so the one who
    /// asked gets both answers on the same queue.
    init(_ predicate: NSPredicate, scopes: [Any] = [NSMetadataQueryLocalComputerScope], limit: Int, queue: OperationQueue? = nil,
         found: @escaping ([String], Bool) -> Void) {
        self.limit = limit
        self.found = found
        self.queue = queue ?? OperationQueue()
        super.init()
        self.queue.maxConcurrentOperationCount = 1
        query.predicate = predicate
        query.searchScopes = scopes
        query.operationQueue = queue
        // a tenth of a second between batches: the first names show while the rest is gathered
        query.notificationBatchingInterval = 0.1
        for name in [Notification.Name.NSMetadataQueryGatheringProgress, .NSMetadataQueryDidFinishGathering] {
            NotificationCenter.default.addObserver(self, selector: #selector(arrived(_:)), name: name, object: query)
        }
    }

    func start() {
        queue.addOperation { [self] in
            guard !ended, !query.start() else { return }
            ended = true
            found([], true)
        }
    }

    func stop() {
        queue.addOperation { [self] in
            guard !ended else { return }
            ended = true
            query.stop()
        }
    }

    @objc private func arrived(_ note: Notification) {
        guard !ended else { return }
        query.disableUpdates()
        let count = min(query.resultCount, limit)
        var paths: [String] = []
        if count > taken {
            paths.reserveCapacity(count - taken)
            for i in taken..<count {
                if let path = (query.result(at: i) as? NSMetadataItem)?.value(forAttribute: NSMetadataItemPathKey) as? String { paths.append(path) }
            }
            taken = count
        }
        query.enableUpdates()
        let done = note.name == .NSMetadataQueryDidFinishGathering || taken >= limit
        if done {
            ended = true
            query.stop()
        }
        if done || !paths.isEmpty { found(paths, done) }
    }
}

// MARK: - what is asked and what is kept

/// HyperSearch's rules, with no state of their own (the query's queue uses them): the condition
/// Spotlight gets for what was typed, which of its answers are kept, and their order.
enum HyperSearchMatch {
    /// The most answers a search takes from Spotlight ("do" is in 16,000 names on a developer's
    /// Mac), and how many of the best stay in the list.
    static let limit = 5_000
    static let kept = 50

    static func words(_ typed: String) -> [String] {
        typed.split(whereSeparator: \.isWhitespace).map(String.init)
    }

    /// The condition: every typed word somewhere in the name, whatever its case and accents.
    /// nil when nothing is typed.
    static func predicate(_ typed: String) -> NSPredicate? {
        let each = words(typed).map { NSPredicate(format: "kMDItemFSName LIKE[cd] %@", pattern($0)) }
        // NSMetadataQuery throws on an AND of one condition
        return each.isEmpty ? nil : each.count == 1 ? each[0] : NSCompoundPredicate(andPredicateWithSubpredicates: each)
    }

    /// The word anywhere in a name: a typed * or ? is that character, not a wildcard.
    private static func pattern(_ word: String) -> String {
        var plain = ""
        for c in word {
            if c == "\\" || c == "*" || c == "?" { plain.append("\\") }
            plain.append(c)
        }
        return "*" + plain + "*"
    }

    static func fold(_ s: String) -> String { s.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: nil) }

    /// How a name has a word, whatever its case and accents: 3 the name starts with it, 2 a
    /// word of the name starts with it, 1 it is inside, 0 it is not there.
    static func match(_ name: String, _ word: String) -> Int {
        let n = fold(name), w = fold(word)
        var best = 0
        var from = n.startIndex
        while let r = n.range(of: w, range: from..<n.endIndex) {
            if r.lowerBound == n.startIndex { return 3 }
            let before = n[n.index(before: r.lowerBound)]
            best = max(best, before.isLetter || before.isNumber ? 1 : 2)
            from = n.index(after: r.lowerBound)
        }
        return best
    }

    /// Whether the word is the whole name, with or without the extension.
    static func isName(_ name: String, _ word: String) -> Bool {
        let w = fold(word)
        return fold(name) == w || fold((name as NSString).deletingPathExtension) == w
    }

    /// Whether the name has every word. Spotlight splits a word at an apostrophe (and other
    /// signs) and then answers with names that only have the pieces: "it's" found 520 names
    /// with "it" and "s" in them.
    static func named(_ name: String, _ words: [String]) -> Bool {
        words.allSatisfy { match(name, $0) > 0 }
    }

    /// The folders at the top of the disk that are the system's own (Finder hides most of them).
    private static let systemFolders: Set<Substring> = ["System", "Library", "private", "usr", "bin", "sbin", "opt", "cores", "dev", "etc", "tmp", "var"]

    /// Folders of downloaded and generated code, which hold thousands of names and are rarely
    /// searched: the ones the Windows app's index skips (nameindex.rs, SKIP_NAMES) that are not
    /// hidden here anyway.
    private static let codeFolders: Set<Substring> = ["node_modules", "__pycache__"]

    /// Whether a found path is something a person looks for. Left out: the system's folders and
    /// the Library folders (615 of the 994 names with "report" on one Mac), hidden items, what
    /// is inside a package, folders of downloaded code, and apps, which get results of their
    /// own. `isPackage` says whether a folder with that name is a package.
    static func keeps(_ path: String, home: String, isPackage: (String) -> Bool) -> Bool {
        let library = home + "/Library/"
        if path + "/" == library { return false }
        if path.hasPrefix(library) {
            // iCloud Drive and the cloud disks (Dropbox, OneDrive…) are in the Library, and they
            // are the user's own files. An app's folder in iCloud shows what is in its
            // "Documents"; that folder itself is in every one of them and is not a result.
            let inside = path.dropFirst(library.count).split(separator: "/")
            switch inside.first {
            case "CloudStorage": break
            case "Mobile Documents":
                guard inside.count > 1, inside[1] == "com~apple~CloudDocs" || (inside.count > 3 && inside[2] == "Documents") else { return false }
            default: return false
            }
        }
        let parts = path.split(separator: "/")
        guard let first = parts.first, let last = parts.last, !systemFolders.contains(first) else { return false }
        if last.lowercased().hasSuffix(".app") { return false }
        for (i, part) in parts.enumerated() {
            if part.hasPrefix(".") || codeFolders.contains(part) { return false }
            if i < parts.count - 1, isPackage(String(part)) { return false }
        }
        return true
    }

    /// One kept answer with what its place in the list depends on.
    struct Ranked {
        let path: String
        /// The name that is shown: an app's is the one macOS shows.
        let name: String
        let isApp: Bool
        /// `match` for each word, added up.
        let match: Int
        let depth: Int
        /// How many of the words are the whole name.
        let whole: Int
        /// The command palette's measure for each word, added up.
        let score: Int
        /// What use lifts it by: how often and how lately it was opened, and whether it was
        /// chosen for these letters (HyperSearchMemory.Lift).
        var lift = 0
    }

    /// Best first: the apps, then how the name has the words and what use lifts it by, then the
    /// item nearer the top of the disk, then a word that is the whole name, then the palette's
    /// measure, then by path so that the order holds still from one batch to the next. The apps
    /// are a section of their
    /// own above the files, as on Windows (quick_search.rs `Section`): with "settings" typed,
    /// System Settings was behind every settings.gradle.kts, because the file's name starts
    /// with the word and the app's second word does. Nearness comes before the finer measures:
    /// with "do" typed, Documents and Downloads in the home folder were behind every "DO.js"
    /// and "docs" deep inside the projects, and out of the list.
    static func before(_ a: Ranked, _ b: Ranked) -> Bool {
        if a.isApp != b.isApp { return a.isApp }
        // a step of `match` is worth 200 of the lift, as a step of the Windows app's measure is
        // (quick_search.rs `score_folded`: 800 for the name's start, 600 for a word's): one
        // choice for these letters (277) puts the item above one with a better name
        let am = a.match * 200 + a.lift, bm = b.match * 200 + b.lift
        if am != bm { return am > bm }
        if a.depth != b.depth { return a.depth < b.depth }
        if a.whole != b.whole { return a.whole > b.whole }
        if a.score != b.score { return a.score > b.score }
        return a.path.localizedStandardCompare(b.path) == .orderedAscending
    }

    /// The list after a batch: the batch's paths and apps that are kept join the best so far,
    /// in order, and the list is cut to `kept`. `appName` is the name macOS shows for an app.
    static func merge(_ best: [Ranked], with paths: [String], apps: [String] = [], words: [String], home: String,
                      appName: (String) -> String = { ($0 as NSString).lastPathComponent }, lift: (String) -> Int = { _ in 0 },
                      isPackage: (String) -> Bool) -> [Ranked] {
        var all = best
        // `name` is measured against the words, `shown` is listed
        func add(_ path: String, _ name: String, isApp: Bool, shown: String? = nil) {
            all.append(Ranked(
                path: path, name: shown ?? name, isApp: isApp, match: words.reduce(0) { $0 + match(name, $1) }, depth: path.split(separator: "/").count,
                whole: words.filter { isName(name, $0) }.count,
                score: words.reduce(0) { $0 + (CommandPalette.score($1, name) ?? 0) }, lift: lift(path)))
        }
        for path in paths where keeps(path, home: home, isPackage: isPackage) {
            let name = (path as NSString).lastPathComponent
            if named(name, words) { add(path, name, isApp: false) }
        }
        for path in apps {
            // measured by the name macOS shows, or by the file's name when only that one has the
            // words ("calc" finds Calculator.app when macOS shows it as "Kalkulator"); listed by
            // the name macOS shows either way. Each word starts a word of the name, as in
            // Spotlight: the apps go above every file, and "do" inside "Shadowdo" is no reason
            // to put it above Documents.
            let shown = appName(path), file = ((path as NSString).lastPathComponent as NSString).deletingPathExtension
            func starts(_ name: String) -> Bool { words.allSatisfy { match(name, $0) >= 2 } }
            if starts(shown) { add(path, shown, isApp: true) } else if starts(file) { add(path, file, isApp: true, shown: shown) }
        }
        all.sort(by: before)
        return Array(all.prefix(kept))
    }
}

/// The apps HyperSearch lists, kept in memory as the Windows app keeps the Start menu's
/// (quick_search.rs): every typed letter is matched against them at once, and they are in the
/// first list drawn. Asking Spotlight for them on each letter took up to 0.1 s more than the
/// first files did, so the app came in above files that were already on the screen. The
/// folders are read again each time the panel opens, so an app installed since is there.
enum HyperSearchApps {
    private static let lock = NSLock()
    /// Path to the name macOS shows; nil until the folders were read once.
    nonisolated(unsafe) private static var known: [String: String]?

    /// The folders a person starts apps from (what Launchpad lists). Spotlight knows many more
    /// apps (367 on one Mac): helpers inside apps and copies that apps keep in the Library
    /// (Discord, updaters, test builds), 236 of them in /System/Library alone.
    static func roots(home: String) -> [String] {
        ["/Applications", "/System/Applications", "/System/Library/CoreServices/Applications", home + "/Applications"]
    }

    /// The apps in `roots` and in the plain folders inside them (Utilities, "Chrome Apps"), not
    /// inside an app or another package, not in hidden folders. 104 apps in 0.06 s on one Mac.
    static func scan(_ roots: [String], depth: Int = 2) -> [String: String] {
        var found: [String: String] = [:]
        let fm = FileManager.default
        func walk(_ folder: String, _ depth: Int) {
            for name in (try? fm.contentsOfDirectory(atPath: folder)) ?? [] where !name.hasPrefix(".") {
                let path = folder + "/" + name
                if name.lowercased().hasSuffix(".app") {
                    found[path] = fm.displayName(atPath: path)
                } else if depth > 0, let v = try? URL(fileURLWithPath: path).resourceValues(forKeys: [.isDirectoryKey, .isPackageKey]),
                    v.isDirectory == true, v.isPackage != true {
                    walk(path, depth - 1)
                }
            }
        }
        for root in roots { walk(root, depth) }
        return found
    }

    /// The apps of this Mac: the folders' and Finder.
    static func all(home: String) -> [String: String] {
        var apps = scan(roots(home: home))
        let finder = "/System/Library/CoreServices/Finder.app"
        if FileManager.default.fileExists(atPath: finder) { apps[finder] = FileManager.default.displayName(atPath: finder) }
        return apps
    }

    /// The apps as last read; read now (off the main thread) the first time.
    static func current() -> [String: String] {
        lock.lock()
        defer { lock.unlock() }
        if let known { return known }
        let apps = all(home: NSHomeDirectory())
        known = apps
        return apps
    }

    /// Reads the folders again in the background (the panel opened).
    static func refresh() {
        DispatchQueue.global(qos: .utility).async {
            let apps = all(home: NSHomeDirectory())
            lock.lock()
            known = apps
            lock.unlock()
        }
    }
}

// MARK: - what was opened, and for what

/// What HyperSearch remembers, as the Windows app does (quick_search.rs `Use` and `Pick`): how
/// often and how lately each item was opened, and which item was opened after which letters.
/// The use lifts an item in its section, and the items used most fill Recent while nothing is
/// typed. The choices answer what the user means by a few letters: "no" matches Notes and
/// Numbers alike, and the one opened after "no" the last times becomes the first row, under
/// "Best match". A choice counts in full for the letters it was made with, less for a shorter
/// or a longer text that starts the same way, and fades over months. Only kept while
/// `hyperSearchRemember` is on, in Application Support/rustyfiles/hypersearch.json; a row's key
/// is its path. The file is read and written in the background.
@MainActor
enum HyperSearchMemory {
    struct Use: Codable, Equatable, Sendable {
        var count: Int
        /// Seconds since 1970.
        var last: Double
        /// What the row showed: an app's name as macOS shows it.
        var name: String
        var isApp: Bool
        /// The line under a System Settings row's name.
        var detail: String? = nil
    }

    struct Pick: Codable, Equatable, Sendable {
        var count: Int
        var last: Double
    }

    struct Store: Codable, Equatable {
        var uses: [String: Use] = [:]
        /// The folded typed text -> the key of what was opened -> the choice.
        var picks: [String: [String: Pick]] = [:]
    }

    /// The Windows app's numbers (quick_search.rs): how many typed texts are kept and how many
    /// choices under each, how long a typed text is kept (a longer one is a sentence, not a
    /// habit), what a choice is worth for a text that is longer or shorter than the one it was
    /// made with, how many days halve it, and the weight from which an item is the best match:
    /// one choice for these very letters within about two months, or more than one for letters
    /// that start the same way.
    nonisolated static let maxPickTexts = 400, maxPicksPerText = 6, maxPickChars = 48
    nonisolated static let typedMore = 0.6, typedLess = 0.4, halfDays = 60.0, bestMin = 0.5
    /// A long tail of items opened once is not worth keeping.
    nonisolated static let maxUses = 600, keptUses = 500
    nonisolated static let recentCount = 8

    /// The self-test points it into its scratch folder.
    static var file: URL = {
        let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("rustyfiles", isDirectory: true)
        return dir.appendingPathComponent("hypersearch.json")
    }() { didSet { drop() } }

    /// Reads and writes the file, one after the other: the last change is the one on the disk.
    private static let disk = DispatchQueue(label: "rustyfiles.hypersearch.memory")

    /// What may be kept: items on the disk and pages of System Settings. A web address, a
    /// bookmark's too, can hold private parameters, so none is written, and one in an older
    /// file is not taken over.
    nonisolated static func keeps(_ key: String) -> Bool { key.hasPrefix("/") || key.hasPrefix(HyperSearchSettings.scheme) }

    /// The file, entry by entry: one this version cannot read does not cost the others
    /// (quick_search.rs `with_store`). `refused`: the file has keys that may not be kept.
    nonisolated static func decode(_ data: Data) -> (store: Store, refused: Bool) {
        guard let all = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return (Store(), false) }
        var refused = false
        func entries<T: Decodable>(_ any: Any?, _ valid: (T) -> Bool) -> [String: T] {
            var out: [String: T] = [:]
            for (key, value) in (any as? [String: Any]) ?? [:] {
                guard keeps(key) else {
                    refused = true
                    continue
                }
                // `data(withJSONObject:)` ends the app on a null or a lone number instead of throwing
                guard JSONSerialization.isValidJSONObject(value), let data = try? JSONSerialization.data(withJSONObject: value),
                      let entry = try? JSONDecoder().decode(T.self, from: data), valid(entry) else { continue }
                out[key] = entry
            }
            return out
        }
        // (a count outside these has no logarithm, or no room for one more)
        let counts = 1...1_000_000_000
        var s = Store()
        s.uses = entries(all["uses"]) { (u: Use) in counts.contains(u.count) && u.last.isFinite }
        s.picks = ((all["picks"] as? [String: Any]) ?? [:]).compactMapValues { value in
            let chosen = entries(value) { (p: Pick) in counts.contains(p.count) && p.last.isFinite }
            return chosen.isEmpty ? nil : chosen
        }
        return (s, refused)
    }

    /// nil until the file has been read.
    private static var loaded: Store?
    /// Counts the files and wipes: a reading that began before the last one is dropped.
    private static var age = 0
    private static var loading = false
    /// Changes made before the file was read; they are applied to what it has.
    private static var edits: [(inout Store) -> Void] = []

    /// Empty until the file has been read, and while nothing is remembered.
    static var store: Store { AppSettings.hyperSearchRemember ? loaded ?? Store() : Store() }

    /// What is kept is known: the file was read, or nothing is remembered.
    static var ready: Bool { !AppSettings.hyperSearchRemember || loaded != nil }

    /// Reads the file in the background, once; the open panel is told when it is there.
    static func load() {
        guard AppSettings.hyperSearchRemember, loaded == nil, !loading else { return }
        loading = true
        let id = age, source = file
        disk.async {
            let read = (try? Data(contentsOf: source)).map(decode)
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard id == age else { return }
                    var s = read?.store ?? Store()
                    edits.forEach { $0(&s) }
                    let write = !edits.isEmpty || read?.refused == true
                    drop()
                    loaded = s
                    if write { save(s) }
                    HyperSearch.memoryRead()
                }
            }
        }
    }

    private static func change(_ edit: @escaping (inout Store) -> Void) {
        guard AppSettings.hyperSearchRemember else { return }
        guard var s = loaded else {
            edits.append(edit)
            return load()
        }
        edit(&s)
        loaded = s
        save(s)
    }

    private static func save(_ s: Store) {
        let target = file
        disk.async {
            try? FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? JSONEncoder().encode(s).write(to: target, options: .atomic)
        }
    }

    private static func drop() {
        age += 1
        loading = false
        loaded = nil
        edits = []
    }

    /// Nothing is remembered any more: the file goes too.
    static func wipe() {
        drop()
        let target = file
        disk.async { try? FileManager.default.removeItem(at: target) }
    }

    /// What lifts each item for one typed text, handed to the search's queue.
    struct Lift: Sendable {
        var uses: [String: Use] = [:]
        var weights: [String: Double] = [:]
        var now = Date().timeIntervalSince1970

        func callAsFunction(_ key: String) -> Int {
            (uses[key].map { boost($0, now: now) } ?? 0) + (weights[key].map { points($0) } ?? 0)
        }
    }

    static func lift(_ typed: String) -> Lift {
        let s = store, now = Date().timeIntervalSince1970
        return Lift(uses: s.uses, weights: weights(s.picks, pickText(typed), now: now), now: now)
    }

    /// The item was opened after `typed`: its use is counted and the choice is kept.
    static func remember(_ row: HyperSearchRow, typed: String) {
        guard keeps(row.key) else { return }
        let now = Date().timeIntervalSince1970
        change {
            noteUse(&$0.uses, key: row.key, name: row.name, isApp: row.isApp, detail: row.detail, now: now)
            noteChoice(&$0.picks, typed: typed, key: row.key, now: now)
        }
    }

    /// Takes one item (its key) or all of them out of the memory, its use and every choice of
    /// it (the Windows app's issue 1230); no file is touched.
    static func forget(_ key: String?) { change { forget(&$0, key: key) } }

    /// The items used most, for Recent: the strongest first. Whether they are still there is
    /// looked at when their rows are made.
    static func recent() -> [(key: String, use: Use)] {
        let now = Date().timeIntervalSince1970
        return store.uses.map { (key: $0.key, use: $0.value) }.sorted {
            let a = boost($0.use, now: now), b = boost($1.use, now: now)
            return a != b ? a > b : $0.use.last > $1.use.last
        }
    }

    /// How much use lifts an item: it grows with the count and fades over weeks without use.
    nonisolated static func boost(_ u: Use, now: Double) -> Int {
        let days = max(now - u.last, 0) / 86_400
        return Int(min(log1p(Double(u.count)) * 60 / (1 + days / 14), 240))
    }

    /// What a choice's weight lifts an item by in its section: 277 for one fresh choice, more
    /// than a step of `match` (200), up to 800.
    nonisolated static func points(_ weight: Double) -> Int {
        Int(min(log1p(max(weight, 0)) * 400, 800))
    }

    /// The typed text as the choices know it: folded as the matching folds it, without the
    /// spaces around it, and not longer than a habit is.
    nonisolated static func pickText(_ typed: String) -> String {
        String(HyperSearchMatch.fold(typed.trimmingCharacters(in: .whitespacesAndNewlines)).prefix(maxPickChars))
    }

    nonisolated static func noteUse(_ uses: inout [String: Use], key: String, name: String, isApp: Bool, detail: String? = nil, now: Double) {
        var u = uses[key] ?? Use(count: 0, last: 0, name: name, isApp: isApp)
        u.count += 1
        u.last = now
        u.name = name
        u.isApp = isApp
        u.detail = detail
        uses[key] = u
        if uses.count > maxUses {
            let weakest = uses.sorted { (boost($0.value, now: now), $0.value.last) < (boost($1.value, now: now), $1.value.last) }
            for (k, _) in weakest.prefix(uses.count - keptUses) { uses.removeValue(forKey: k) }
        }
    }

    /// Notes that `key` was opened after `typed`; false when nothing was typed, or an address
    /// with a name or a password in it. The weakest choice of a text goes when it has more than
    /// `maxPicksPerText`, and the texts not chosen from for the longest go when there are more
    /// than `maxPickTexts`.
    @discardableResult
    nonisolated static func noteChoice(_ picks: inout [String: [String: Pick]], typed: String, key: String, now: Double) -> Bool {
        let q = pickText(typed)
        guard !q.isEmpty, !HyperSearchWeb.hasLogin(typed) else { return false }
        var chosen = picks[q] ?? [:]
        var p = chosen[key] ?? Pick(count: 0, last: 0)
        p.count += 1
        p.last = now
        chosen[key] = p
        while chosen.count > maxPicksPerText,
              let weakest = chosen.filter({ $0.key != key }).min(by: { ($0.value.count, $0.value.last) < ($1.value.count, $1.value.last) }) {
            chosen.removeValue(forKey: weakest.key)
        }
        picks[q] = chosen
        if picks.count > maxPickTexts {
            let byAge = picks.map { (last: $0.value.values.map(\.last).max() ?? 0, text: $0.key) }.sorted { $0.last < $1.last }
            for old in byAge.prefix(picks.count - maxPickTexts * 9 / 10) { picks.removeValue(forKey: old.text) }
        }
        return true
    }

    /// What the choices say for the folded text `q`: each item chosen for these letters, or for
    /// letters that start the same way, and how much speaks for it.
    nonisolated static func weights(_ picks: [String: [String: Pick]], _ q: String, now: Double) -> [String: Double] {
        var out: [String: Double] = [:]
        guard !q.isEmpty else { return out }
        for (typed, chosen) in picks {
            let closeness = typed == q ? 1 : typed.hasPrefix(q) ? typedMore : q.hasPrefix(typed) ? typedLess : 0
            guard closeness > 0 else { continue }
            for (key, p) in chosen {
                out[key, default: 0] += closeness * Double(p.count) * pow(0.5, max(now - p.last, 0) / 86_400 / halfDays)
            }
        }
        return out
    }

    /// Which of the listed items is the best match: the one the choices speak for most, from
    /// `bestMin` on; of two alike, the one higher in the list.
    nonisolated static func best(_ keys: [String], weights: [String: Double]) -> Int? {
        var found: (index: Int, weight: Double)?
        for (i, key) in keys.enumerated() {
            if let w = weights[key], w >= bestMin, w > (found?.weight ?? 0) { found = (i, w) }
        }
        return found?.index
    }

    nonisolated static func forget(_ s: inout Store, key: String?) {
        guard let key else { return s = Store() }
        s.uses.removeValue(forKey: key)
        for text in Array(s.picks.keys) {
            s.picks[text]?.removeValue(forKey: key)
            if s.picks[text]?.isEmpty == true { s.picks.removeValue(forKey: text) }
        }
    }
}

/// The parts of HyperSearch's list, in their order (quick_search.rs `Section`).
enum HyperSearchSection: Int, Comparable {
    /// (the answer to a calculation has no title: it is above everything else)
    case recent, calc, best, apps, settings, files, bookmarks, web

    static func < (a: Self, b: Self) -> Bool { a.rawValue < b.rawValue }

    var title: String {
        switch self {
        case .recent: String(localized: "Recent")
        case .calc: ""
        case .best: String(localized: "Best match")
        case .apps: String(localized: "Apps")
        case .settings: String(localized: "System Settings")
        case .files: String(localized: "Files and folders")
        case .bookmarks: String(localized: "Bookmarks")
        case .web: String(localized: "Web")
        }
    }
}

// MARK: - System Settings

/// The pages of System Settings and the settings on them, as rows of HyperSearch, as the
/// Windows app lists Windows' Settings (quick_search.rs `Section::Settings`, settings_rows.rs).
/// The catalogue is the one macOS ships: each page is an extension in
/// /System/Library/ExtensionKit/Extensions with its name in the system's language, and most
/// have a .searchTerms file with the settings on the page and the words that find them. It is
/// read once, in the background, when the panel first opens.
enum HyperSearchSettings {
    struct Entry: Equatable, Sendable {
        /// A page's name, or a setting's.
        let name: String
        /// The page a setting is on; empty for a page itself.
        let page: String
        /// The words that find it besides its name, folded.
        let words: [String]
        /// What opens it: x-apple.systempreferences:<page's id>, with ?<anchor> for a setting.
        let link: String
    }

    /// The most rows of System Settings in one list (settings_rows.rs `MAX_SETTINGS`).
    static let most = 4
    /// What a page itself is worth more than a setting with the same match (`PAGE_FIRST`).
    static let pageFirst = 45
    /// A shorter typed word is matched against names only: one letter starts a hundred of the
    /// words (`KEYWORD_QUERY`).
    static let wordsFrom = 3

    static let scheme = "x-apple.systempreferences:"

    private static let lock = NSLock()
    nonisolated(unsafe) private static var known: [Entry]?

    static let icon: NSImage = NSWorkspace.shared.icon(forFile: "/System/Applications/System Settings.app")

    /// The pages in `folder`. A page whose name macOS gives only as a program's name
    /// ("PowerPreferences") is listed under the names its sidebar shows (Battery, Energy), or
    /// not at all.
    static func read(_ folder: String = "/System/Library/ExtensionKit/Extensions") -> [Entry] {
        var out: [Entry] = []
        let languages = Locale.preferredLanguages
        for item in ((try? FileManager.default.contentsOfDirectory(atPath: folder)) ?? []).sorted() where item.hasSuffix(".appex") {
            guard let b = Bundle(path: folder + "/" + item), let info = b.infoDictionary, let id = info["CFBundleIdentifier"] as? String,
                  let ex = info["EXAppExtensionAttributes"] as? [String: Any],
                  ex["EXExtensionPointIdentifier"] as? String == "com.apple.Settings.extension.ui",
                  let s = ex["SettingsExtensionAttributes"] as? [String: Any],
                  s["allowsXAppleSystemPreferencesURLScheme"] as? Bool == true else { continue }
            let link = scheme + id
            let own = (b.localizedInfoDictionary?["CFBundleDisplayName"] ?? info["CFBundleDisplayName"] ?? info["CFBundleName"]) as? String ?? ""
            var names = [own]
            if !own.contains(" "), own.dropFirst().contains(where: \.isUppercase) {
                names = ((s["representations"] as? [[String: Any]]) ?? []).compactMap {
                    guard let key = $0["sidebar-name"] as? String else { return nil }
                    let name = b.localizedString(forKey: key, value: "", table: nil)
                    return name.isEmpty || name == key ? nil : name
                }
            }
            names = names.filter { !$0.isEmpty }
            guard let page = names.first else { continue }
            for name in names { out.append(Entry(name: name, page: "", words: [], link: link)) }
            let localization = Bundle.preferredLocalizations(from: b.localizations, forPreferences: languages).first
            guard let terms = s["searchTermsFileName"] as? String,
                  let url = b.url(forResource: terms, withExtension: "searchTerms", subdirectory: nil, localization: localization),
                  let data = try? Data(contentsOf: url),
                  let anchors = (try? PropertyListSerialization.propertyList(from: data, format: nil)) as? [String: Any] else { continue }
            for (anchor, value) in anchors.sorted(by: { $0.key < $1.key }) {
                for t in ((value as? [String: Any])?["localizableStrings"] as? [[String: Any]]) ?? [] {
                    guard let title = t["title"] as? String, !title.isEmpty else { continue }
                    let words = ((t["index"] as? String) ?? "").split { !$0.isLetter && !$0.isNumber }.map { HyperSearchMatch.fold(String($0)) }
                    out.append(Entry(name: title, page: page, words: Array(Set(words)).sorted(), link: anchor == "Main" ? link : link + "?" + anchor))
                }
            }
        }
        return out
    }

    /// Empty until the catalogue has been read (`warm`), as on Windows: the first search does
    /// not wait for it, and the apps are not held behind it.
    static func current() -> [Entry] {
        lock.lock()
        defer { lock.unlock() }
        return known ?? []
    }

    static func warm() {
        DispatchQueue.global(qos: .utility).async {
            lock.lock()
            let read = known != nil
            lock.unlock()
            guard !read else { return }
            let all = Self.read()
            lock.lock()
            known = all
            lock.unlock()
        }
    }

    /// How well an entry has the typed words, in the Windows app's measure (quick_search.rs
    /// `score_folded`: 800 the name starts with the word, 600 a word of it does, 400 it is
    /// inside): nil when a word is missing. A word not in the name may be one of the entry's
    /// own words, from three letters on, below a name (350 that word, 300 the start of it), as
    /// in settings_rows.rs `rank`. A page itself goes before a setting with the same match.
    static func rank(_ e: Entry, _ typed: [String]) -> Int? {
        var total = 0
        for w in typed {
            let m = HyperSearchMatch.match(e.name, w)
            if m > 0 {
                total += 200 * m + 200
                continue
            }
            let f = HyperSearchMatch.fold(w)
            guard f.count >= wordsFrom else { return nil }
            if e.words.contains(f) {
                total += 350
            } else if e.words.contains(where: { $0.hasPrefix(f) }) {
                total += 300
            } else {
                return nil
            }
        }
        return total + (e.page.isEmpty ? pageFirst : 0)
    }

    /// The best `most` entries for the typed words, with what use lifts each by.
    static func find(_ all: [Entry], _ typed: [String], lift: (String) -> Int = { _ in 0 }) -> [Entry] {
        guard !typed.isEmpty else { return [] }
        var ranked: [(entry: Entry, value: Int)] = []
        for e in all {
            if let r = rank(e, typed) { ranked.append((e, r + lift(e.link))) }
        }
        ranked.sort { a, b in a.value != b.value ? a.value > b.value : a.entry.name.count < b.entry.name.count }
        var seen: Set<String> = [], out: [Entry] = []
        // a page and a setting of the same name once (settings_rows.rs keeps the first)
        for r in ranked where out.count < most && seen.insert(HyperSearchMatch.fold(r.entry.name)).inserted { out.append(r.entry) }
        return out
    }
}

// MARK: - the web, a pasted address and a pasted path

/// What HyperSearch does with the web, as the Windows app does (quick_search.rs `web_url`,
/// `direct_web_url`, `direct_file_path`): the last row looks the typed text up with the search
/// engine of Settings, a whole web address is the only row and opens in the browser, and so
/// is a whole path to a file or a folder that is there, which Spotlight may not have.
enum HyperSearchWeb {
    struct Engine {
        let id: String
        let name: String
        /// The address before the encoded text.
        let before: String
    }

    static let engines = [
        Engine(id: "google", name: "Google", before: "https://www.google.com/search?q="),
        Engine(id: "bing", name: "Bing", before: "https://www.bing.com/search?q="),
        Engine(id: "duckduckgo", name: "DuckDuckGo", before: "https://duckduckgo.com/?q="),
        Engine(id: "brave", name: "Brave Search", before: "https://search.brave.com/search?q="),
        Engine(id: "yandex", name: "Yandex", before: "https://yandex.com/search/?text="),
    ]

    static func engine(_ id: String) -> Engine { engines.first { $0.id == id } ?? engines[0] }

    /// The search's address: letters, digits and - _ . ~ as they are, a space as +, the rest
    /// as %XX of its UTF-8 bytes.
    static func url(_ engine: Engine, _ typed: String) -> String {
        var enc = ""
        for b in typed.utf8 {
            switch b {
            case UInt8(ascii: "A")...UInt8(ascii: "Z"), UInt8(ascii: "a")...UInt8(ascii: "z"), UInt8(ascii: "0")...UInt8(ascii: "9"),
                 UInt8(ascii: "-"), UInt8(ascii: "_"), UInt8(ascii: "."), UInt8(ascii: "~"):
                enc.append(Character(UnicodeScalar(b)))
            case UInt8(ascii: " "): enc.append("+")
            default: enc += String(format: "%%%02X", b)
            }
        }
        return engine.before + enc
    }

    /// A whole http or https address (www. without one is https), and nothing else: not a file
    /// name with a dot, not a sentence with an address in it, not another kind of link, and not
    /// one with a name and password before the host.
    static func directURL(_ typed: String) -> String? {
        let q = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty, !q.unicodeScalars.contains(where: { CharacterSet.whitespacesAndNewlines.contains($0) || CharacterSet.controlCharacters.contains($0) || $0 == "\\" })
        else { return nil }
        let inferred = q.lowercased().hasPrefix("www.")
        let url: String
        if inferred {
            url = "https://" + q
        } else {
            guard let r = q.range(of: "://"), ["http", "https"].contains(q[..<r.lowerBound].lowercased()) else { return nil }
            url = q
        }
        guard let c = URLComponents(string: url), let host = c.host, host.unicodeScalars.contains(where: { CharacterSet.alphanumerics.contains($0) && $0.isASCII }),
              c.user == nil, c.password == nil, !(inferred && host.lowercased() == "www.") else { return nil }
        return url
    }

    /// The path a typed text is, written the way Finder's "Copy as Pathname" and Terminal give
    /// it: from /, or from ~ for the home folder, perhaps in quotes. Whether it is there is
    /// looked at off the main thread (`HyperSearchRow`), so a network volume that does not
    /// answer does not hold the panel.
    static func path(_ typed: String) -> String? {
        var q = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        for mark in ["\"", "'"] where q.count >= 2 && q.hasPrefix(mark) && q.hasSuffix(mark) {
            q = String(q.dropFirst().dropLast())
        }
        if q == "~" || q.hasPrefix("~/") { q = NSHomeDirectory() + q.dropFirst() }
        return q.hasPrefix("/") && q.count > 1 ? q : nil
    }

    /// Whether the text is meant as a path, one that is not there included, or as the address of
    /// a server: smb://server/share and every other kind but http and https, \\server\share,
    /// server:/share, [2001:db8::1]:/share. Return does not send it to the web: the names of folders, files and servers
    /// are private.
    static func isPath(_ typed: String) -> Bool {
        let q = typed.trimmingCharacters(in: .whitespacesAndNewlines.union(CharacterSet(charactersIn: "\"'"))).lowercased()
        return ["/", "~", "file:", "\\\\"].contains { q.hasPrefix($0) }
            || q.range(of: #"^(?!https?:)[^\s:/\\]+:([/\\]{2}|[/\\]\S)"#, options: .regularExpression) != nil
            // the colons of an IPv6 address are in brackets
            || q.range(of: #"^([^\s:/\\@]+@)?\[[0-9a-f.]*:[0-9a-f:.]*(%[^\s\]/\\]+)?\]:[/\\]"#, options: .regularExpression) != nil
    }

    /// Whether the text has an address (https://, smb://, www., //server) with a name or a password
    /// before the host, in a sentence, in quotes and badly written included (`https:name:pa/ss@host`).
    /// Such a text has no web search at all, and no choice is kept for it. An address that opens as
    /// it is has none. A text that can be read both ways counts as one with a name.
    ///
    /// Each place where an address can start is looked at once, with what comes next after every
    /// character worked out before: a long pasted text must not hold the panel.
    static func hasLogin(_ typed: String) -> Bool {
        guard typed.utf8.contains(where: { $0 == UInt8(ascii: "@") || $0 == UInt8(ascii: "%") }), directURL(typed) == nil else { return false }
        func isSpace(_ c: Unicode.Scalar) -> Bool { c == " " || (!c.isASCII && c.properties.isWhitespace) }
        func isSlash(_ c: Unicode.Scalar) -> Bool { c == "/" || c == "\\" }
        func isDigit(_ c: Unicode.Scalar) -> Bool { ("0"..."9").contains(c) }
        func isWord(_ c: Unicode.Scalar) -> Bool { c.properties.isAlphabetic || isDigit(c) }

        // a browser passes over line breaks and tabs inside an address; %40 is an @ and %3A a colon
        let dropped = CharacterSet.controlCharacters.union(.newlines)
        var t: [Unicode.Scalar] = []
        for c in typed.unicodeScalars where c.isASCII ? c.value >= 32 && c.value != 127 : !dropped.contains(c) {
            t.append(c)
            guard t.count >= 3, t[t.count - 3] == "%" else { continue }
            let code = (t[t.count - 2], c)
            let mark: Unicode.Scalar? = code == ("4", "0") ? "@" : code == ("3", "A") || code == ("3", "a") ? ":" : nil
            if let mark { t.replaceSubrange((t.count - 3)..., with: [mark]) }
        }
        let n = t.count
        guard let lastAt = t.lastIndex(of: "@") else { return false }

        /// For every place, where the next such character is; `n` when there is none.
        func nexts(_ hit: (Unicode.Scalar) -> Bool) -> [Int] {
            var out = [Int](repeating: n, count: n + 1)
            for i in stride(from: n - 1, through: 0, by: -1) { out[i] = hit(t[i]) ? i : out[i + 1] }
            return out
        }
        // a \ does not end the host: smb://DOMAIN\name:password@server
        let end = nexts { $0 == "/" || $0 == "?" || $0 == "#" || isSpace($0) }
        let at = nexts { $0 == "@" }, colon = nexts { $0 == ":" }, dot = nexts { $0 == "." }, close = nexts { $0 == "]" }
        let space = nexts(isSpace), noDigit = nexts { !isDigit($0) }
        // the last colon before an @ that can have a password after it, a space first included: not the one of https://
        let lastPair = t[..<lastAt].indices.last { t[$0] == ":" && !isSlash(t[$0 + 1]) } ?? -1

        func ends(_ i: Int, _ word: String) -> Bool {
            let w = Array(word.unicodeScalars)
            return i >= w.count && zip(t[(i - w.count)..<i], w).allSatisfy { $0 == $1 || ($0.isASCII && $0.value | 32 == $1.value) }
        }
        /// Whether a name or a password comes before the host of the address whose host or name
        /// starts at `start`. `web`: after http, https or www., where a port and a path with an @ are
        /// ordinary. `loose`: after "https:" without slashes, which may be ordinary text.
        func login(_ start: Int, web: Bool, www: Bool = false, loose: Bool = false) -> Bool {
            guard start < lastAt else { return start == lastAt }
            let e = end[start]
            if at[start] < e { return true }
            // what is surely a host: [::1], localhost, or a name with a dot in it
            var from = start, host = false
            if t[start] == "[", close[start] < e, colon[start] < close[start] {
                from = close[start] + 1
                host = !isWord(t[from])
            } else if isWord(t[start]) {
                let d = dot[start]
                host = (d + 1 < e && isWord(t[d + 1])) || (e - start >= 9 && ends(start + 9, "localhost") && !isWord(t[start + 9]))
            }
            let c = colon[from]
            if c < e {
                let after = noDigit[c + 1]
                // a port and a path, or a password such as 12/34 or 12/3 4
                if after == e, !isSpace(t[e]) { return !(web && host) || space[e] < lastAt }
                // "www.example.com: write to name@example.com"
                return !(www && host && after == c + 1 && after == e) || lastPair > c
            }
            // a space ends a host, but a name can have spaces as well
            guard isSpace(t[e]) else { return false }
            return lastPair > e || !(host || loose)
        }

        for i in 0..<lastAt {
            if t[i] == ".", ends(i, "www"), login(i + 1, web: true, www: true) { return true }
            let isColon = t[i] == ":"
            // "https:", "smb://", "https//" and "//server"; the slashes after a colon go with it
            guard isColon || (isSlash(t[i]) && (i == 0 || (!isSlash(t[i - 1]) && t[i - 1] != ":"))) else { continue }
            let first = isColon ? i + 1 : i
            var start = first
            while isSlash(t[start]) { start += 1 }
            let slashes = start - first, web = ends(i, "http") || ends(i, "https")
            if isColon, ends(i, "file") {
                // file:///path has no host
                if slashes == 2, login(start, web: false) { return true }
                continue
            }
            guard slashes >= 2 || (isColon && (web || (slashes == 1 && !isSpace(t[start])))) else { continue }
            if web || isColon { while isSpace(t[start]) || (web && isSlash(t[start])) { start += 1 } }
            if web || !isSpace(t[start]), login(start, web: web, loose: !t[first..<start].contains(where: isSlash)) { return true }
        }
        return false
    }

    /// Whether the text is meant as one web address that `directURL` does not take: a wrong port,
    /// a \ in it, quotes around it. Return does not send it to the web, as with a path. A
    /// sentence that starts with an address is ordinary text.
    static func isBrokenLink(_ typed: String) -> Bool {
        guard directURL(typed) == nil else { return false }
        let around = CharacterSet.whitespacesAndNewlines.union(.controlCharacters)
        let marks = CharacterSet(charactersIn: "\"'`“”„‘’«»<>()[]")
        let whole = typed.trimmingCharacters(in: around), q = whole.trimmingCharacters(in: around.union(marks))
        guard q.range(of: #"^(?i)(https?(:|[/\\]{2})|www\.)"#, options: .regularExpression) != nil else { return false }
        let quoted = [whole.unicodeScalars.first, whole.unicodeScalars.last].allSatisfy { $0.map(marks.contains) == true }
        return quoted || !q.contains(" ")
    }

    private static let lock = NSLock()
    nonisolated(unsafe) private static var known: NSImage?
    private static let globe = NSImage(systemSymbolName: "globe", accessibilityDescription: nil)?
        .withSymbolConfiguration(.init(paletteColors: [.secondaryLabelColor])) ?? NSImage()

    /// The browser's own icon for the web rows, a globe until it has been looked up.
    static var icon: NSImage {
        lock.lock()
        defer { lock.unlock() }
        return known ?? globe
    }

    /// Looks the icon up in the background each time the panel opens: the default browser can be
    /// changed while rustyfiles runs.
    static func warm() {
        DispatchQueue.global(qos: .userInitiated).async {
            let browser = NSWorkspace.shared.urlForApplication(toOpen: URL(string: "https://example.com")!)
            let found = browser.map { NSWorkspace.shared.icon(forFile: $0.path) } ?? NSWorkspace.shared.icon(for: .html)
            lock.lock()
            known = found
            lock.unlock()
            DispatchQueue.main.async { MainActor.assumeIsolated { HyperSearch.redraw() } }
        }
    }

    /// The last row: the typed text looked up on the web. nil for a text with a name or a password
    /// in an address: no key and no click sends that to the search engine.
    static func searchRow(_ typed: String, engine: Engine) -> HyperSearchRow? {
        guard !hasLogin(typed) else { return nil }
        let q = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        return HyperSearchRow(url: URL(string: url(engine, q))!, name: String(localized: "Search the web for “\(q)”"), detail: engine.name, icon: nil, section: .web)
    }

    /// The only row for a pasted address.
    static func openRow(_ link: String) -> HyperSearchRow? {
        URL(string: link).map { HyperSearchRow(url: $0, name: link, detail: String(localized: "Open in browser"), icon: nil, section: .web) }
    }
}

// MARK: - bookmarks

/// The browsers' bookmarks as rows of HyperSearch, as in the Windows app (quick_search.rs
/// `bookmarks`, `parse_bookmarks`): Chrome's and Edge's, of every profile, and Safari's when
/// that is switched on. They are read again each time the panel opens, in the background, and no
/// search waits for them: they join the open list. Opening one is not remembered.
enum HyperSearchBookmarks {
    struct Bookmark: Equatable, Sendable {
        let name: String
        let url: String
    }

    /// The most bookmark rows in one list (`MAX_BOOKMARKS`).
    static let most = 3

    private static let reading = DispatchQueue(label: "rustyfiles.hypersearch.bookmarks", qos: .userInitiated)
    private static let lock = NSLock()
    /// nil until the files were read with the switches as they are.
    nonisolated(unsafe) private static var known: [Bookmark]?
    /// Counts the readings: one that is not the last is given up, and what it read is dropped.
    nonisolated(unsafe) private static var age = 0
    /// The self-test points it into its scratch folder.
    nonisolated(unsafe) static var home = NSHomeDirectory()

    private static func locked<T>(_ body: () -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return body()
    }

    /// Chrome's and Edge's bookmark files under `support` (Application Support): the ones on
    /// this Mac and the ones of the Google account, of every profile. The profiles are found by
    /// their folders and not in `Local State`, which has the key of the saved passwords as well:
    /// nothing here opens it (quick_search.rs `bookmark_files_in`).
    static func chromiumFiles(_ support: String) -> [String] {
        var out: [String] = []
        for browser in ["Google/Chrome", "Microsoft Edge"] {
            let root = support + "/" + browser
            guard FileManager.default.fileExists(atPath: root) else { continue }
            // macOS keeps an app's data from other apps until the user lets them in: say so,
            // or nothing would tell why the bookmarks are missing
            let names: [String]
            do {
                names = try FileManager.default.contentsOfDirectory(atPath: root)
            } catch {
                Log.write("HyperSearch: macOS does not let rustyfiles read the bookmarks of \(browser) (\(error.localizedDescription))")
                continue
            }
            for profile in names.sorted() {
                // the bookmarks kept in the Google account have a file of their own (seen in
                // Chrome 156: a profile signed in to the account had only AccountBookmarks)
                for name in ["Bookmarks", "AccountBookmarks"] {
                    let file = root + "/" + profile + "/" + name
                    var folder: ObjCBool = false
                    if FileManager.default.fileExists(atPath: file, isDirectory: &folder), !folder.boolValue { out.append(file) }
                }
            }
        }
        return out
    }

    /// The bookmarks of a Chrome or Edge profile (its Bookmarks file, JSON): the http and https
    /// ones, a bookmark without a name under its address.
    static func parseChromium(_ data: Data) -> [Bookmark] {
        var out: [Bookmark] = []
        func walk(_ node: Any) {
            guard let node = node as? [String: Any] else { return }
            if node["type"] as? String == "url" {
                let url = node["url"] as? String ?? ""
                let name = (node["name"] as? String ?? "").trimmingCharacters(in: .whitespaces)
                if url.hasPrefix("https://") || url.hasPrefix("http://") { out.append(Bookmark(name: name.isEmpty ? url : name, url: url)) }
            } else {
                (node["children"] as? [Any])?.forEach(walk)
            }
        }
        let roots = ((try? JSONSerialization.jsonObject(with: data)) as? [String: Any])?["roots"] as? [String: Any] ?? [:]
        for key in roots.keys.sorted() { walk(roots[key] as Any) }
        return out
    }

    /// Safari's bookmarks (Bookmarks.plist): its leaves, the Reading List's included.
    static func parseSafari(_ data: Data) -> [Bookmark] {
        var out: [Bookmark] = []
        func walk(_ node: Any) {
            guard let node = node as? [String: Any] else { return }
            if node["WebBookmarkType"] as? String == "WebBookmarkTypeLeaf" {
                let url = node["URLString"] as? String ?? ""
                let name = ((node["URIDictionary"] as? [String: Any])?["title"] as? String ?? "").trimmingCharacters(in: .whitespaces)
                if url.hasPrefix("https://") || url.hasPrefix("http://") { out.append(Bookmark(name: name.isEmpty ? url : name, url: url)) }
            } else {
                (node["Children"] as? [Any])?.forEach(walk)
            }
        }
        walk((try? PropertyListSerialization.propertyList(from: data, format: nil)) as Any)
        return out
    }

    static func safariFile(_ home: String) -> String { home + "/Library/Safari/Bookmarks.plist" }

    /// Every bookmark the settings ask for; the same page in two browsers or profiles once.
    /// Stops before the next file when they are not `wanted` any more.
    static func read(chromium: Bool, safari: Bool, home: String, wanted: () -> Bool = { true }) -> [Bookmark] {
        var all: [Bookmark] = []
        if chromium, wanted() {
            for file in chromiumFiles(home + "/Library/Application Support") where wanted() {
                if let data = try? Data(contentsOf: URL(fileURLWithPath: file)) { all += parseChromium(data) }
            }
        }
        if safari, wanted(), let data = try? Data(contentsOf: URL(fileURLWithPath: safariFile(home))) { all += parseSafari(data) }
        var seen: Set<String> = []
        return all.filter { seen.insert($0.url).inserted }
    }

    /// The bookmarks as last read; nil while they are read for the first time.
    static func current() -> [Bookmark]? { locked { known } }

    /// A switch was changed: what was read before is not listed any more, and a reading under
    /// way does not bring it back.
    @MainActor
    static func changed() {
        locked { known = nil }
        refresh()
    }

    /// Reads the files again in the background; the open panel is told when that is done.
    @MainActor
    static func refresh() {
        let chromium = AppSettings.hyperSearchBookmarks, safari = AppSettings.hyperSearchSafari, home = Self.home
        let id = locked {
            age += 1
            if !chromium, !safari { known = [] }
            return age
        }
        guard chromium || safari else { return HyperSearch.bookmarksRead() }
        reading.async {
            let all = read(chromium: chromium, safari: safari, home: home) { locked { id == age } }
            let last = locked {
                if id == age { known = all }
                return id == age
            }
            if last { DispatchQueue.main.async { MainActor.assumeIsolated { HyperSearch.bookmarksRead() } } }
        }
    }

    /// A switch went on: where a browser's bookmarks that are asked for are on this Mac but
    /// cannot be read, System Settings opens at Full Disk Access, where rustyfiles is let in.
    @MainActor
    static func ask() {
        guard ProcessInfo.processInfo.environment["RF_SELFTEST"] == nil else { return }
        let home = NSHomeDirectory(), support = home + "/Library/Application Support"
        let wanted = (AppSettings.hyperSearchBookmarks ? [support + "/Google/Chrome", support + "/Microsoft Edge"] : [])
            + (AppSettings.hyperSearchSafari ? [safariFile(home)] : [])
        DispatchQueue.global(qos: .userInitiated).async {
            let fm = FileManager.default
            let readable = wanted.filter { fm.fileExists(atPath: $0) }.allSatisfy { path in
                var dir: ObjCBool = false
                fm.fileExists(atPath: path, isDirectory: &dir)
                return dir.boolValue ? (try? fm.contentsOfDirectory(atPath: path)) != nil : FileHandle(forReadingAtPath: path) != nil
            }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    // (switched off again meanwhile: nothing to let rustyfiles into)
                    let still = AppSettings.hyperSearchBookmarks || AppSettings.hyperSearchSafari
                    if !readable, still, let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles") { NSWorkspace.shared.open(url) }
                }
            }
        }
    }

    /// The address's host, without www.
    static func host(_ url: String) -> String {
        let host = URL(string: url)?.host ?? ""
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }

    /// How well a bookmark has the typed words, in the Windows app's measure: by its name, else
    /// a little lower by its host.
    static func rank(_ b: Bookmark, _ typed: [String]) -> Int? {
        func measure(_ name: String) -> Int? {
            var total = 0
            for w in typed {
                let m = HyperSearchMatch.match(name, w)
                guard m > 0 else { return nil }
                total += 200 * m + 200
            }
            return total
        }
        return measure(b.name) ?? measure(host(b.url)).map { $0 - 100 }
    }

    /// The best `most` bookmarks for the typed words.
    static func find(_ all: [Bookmark], _ typed: [String]) -> [Bookmark] {
        guard !typed.isEmpty else { return [] }
        var ranked: [(mark: Bookmark, value: Int)] = []
        for b in all {
            if let r = rank(b, typed) { ranked.append((b, r)) }
        }
        ranked.sort { a, b in a.value != b.value ? a.value > b.value : a.mark.name.count < b.mark.name.count }
        return ranked.prefix(most).map(\.mark)
    }

    static func row(_ b: Bookmark) -> HyperSearchRow? {
        URL(string: b.url).map { HyperSearchRow(url: $0, name: b.name, detail: host(b.url), icon: nil, section: .bookmarks) }
    }
}

// MARK: - a calculation

/// Simple arithmetic typed into HyperSearch, as in the Windows app (calc.rs): + - * /,
/// parentheses, decimals with a dot or a comma. The answer is the first row, without a title,
/// and Return copies it.
enum HyperSearchCalc {
    /// A longer text is not a sum (it also bounds how deep the parentheses can go).
    static let maxChars = 100

    /// The answer, written with a comma when the text used one. nil for everything else, a
    /// number on its own included, and for what has no answer worth showing (a division by
    /// zero, a number too large to be exact).
    static func answer(_ typed: String) -> String? {
        let q = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        let allowed = Set(" .,+-*/()0123456789".utf8)
        guard q.utf8.count <= maxChars, q.utf8.allSatisfy({ allowed.contains($0) }) else { return nil }
        var p = Parser(rest: Array(q.utf8)[...])
        guard let v = p.sum(), p.peek() == nil, p.operations > 0 else { return nil }
        return write(v.top.double / v.bottom.double, comma: q.contains(","))
    }

    /// A whole number of any length. A Decimal holds 38 digits, and NSDecimalMultiply does not
    /// say when it rounded (macOS 27.2): what was left of two near numbers could be wrong.
    private struct Whole {
        private static let base = 10_000
        /// Four digits each, the last four first, none below 0 but the last one of a negative
        /// number (-1). Empty for 0.
        private var parts: [Int] = []

        /// `digits` has nothing but digits.
        init(_ digits: String) {
            var left = Substring(digits)
            var fours: [Int] = []
            while !left.isEmpty {
                fours.append(Int(left.suffix(4))!)
                left = left.dropLast(4)
            }
            self.init(carrying: fours)
        }

        /// Parts of any size and sign: what is too much for one goes to the next.
        private init(carrying sums: [Int]) {
            var carry = 0
            for sum in sums {
                let v = sum + carry
                carry = v >= 0 ? v / Self.base : -((Self.base - 1 - v) / Self.base)
                parts.append(v - carry * Self.base)
            }
            if carry != 0 { parts.append(carry) }
            while parts.last == 0 { parts.removeLast() }
        }

        var isZero: Bool { parts.isEmpty }

        static prefix func - (a: Whole) -> Whole { Whole(carrying: a.parts.map { -$0 }) }

        static func + (a: Whole, b: Whole) -> Whole {
            Whole(carrying: (0..<max(a.parts.count, b.parts.count)).map {
                ($0 < a.parts.count ? a.parts[$0] : 0) + ($0 < b.parts.count ? b.parts[$0] : 0)
            })
        }

        static func * (a: Whole, b: Whole) -> Whole {
            var sums = [Int](repeating: 0, count: a.parts.count + b.parts.count)
            for (i, x) in a.parts.enumerated() {
                for (j, y) in b.parts.enumerated() { sums[i + j] += x * y }
            }
            return Whole(carrying: sums)
        }

        var double: Double {
            if let last = parts.last, last < 0 { return -(-self).double }
            return Double(parts.reversed().map { String(format: "%04d", $0) }.joined()) ?? 0
        }
    }

    /// A value as a fraction: what is typed and every step stay exact, a division too. Only the
    /// answer is rounded.
    private struct Fraction {
        var top: Whole
        var bottom = Whole("1")
    }

    private struct Parser {
        var rest: ArraySlice<UInt8>
        /// Operators between two values (a sign is not one): without any there is nothing to
        /// calculate.
        var operations = 0

        /// The next character that is not a space.
        mutating func peek() -> UInt8? {
            while rest.first == UInt8(ascii: " ") { rest = rest.dropFirst() }
            return rest.first
        }

        mutating func sum() -> Fraction? {
            guard var v = product() else { return nil }
            while let op = peek(), op == UInt8(ascii: "+") || op == UInt8(ascii: "-") {
                rest = rest.dropFirst()
                operations += 1
                guard var w = product() else { return nil }
                if op == UInt8(ascii: "-") { w.top = -w.top }
                v = Fraction(top: v.top * w.bottom + w.top * v.bottom, bottom: v.bottom * w.bottom)
            }
            return v
        }

        mutating func product() -> Fraction? {
            guard var v = value() else { return nil }
            while let op = peek(), op == UInt8(ascii: "*") || op == UInt8(ascii: "/") {
                rest = rest.dropFirst()
                operations += 1
                guard var w = value() else { return nil }
                if op == UInt8(ascii: "/") {
                    guard !w.top.isZero else { return nil }
                    w = Fraction(top: w.bottom, bottom: w.top)
                }
                v = Fraction(top: v.top * w.top, bottom: v.bottom * w.bottom)
            }
            return v
        }

        /// A number or a sum in parentheses, with any signs before it.
        mutating func value() -> Fraction? {
            guard let c = peek() else { return nil }
            switch c {
            case UInt8(ascii: "+"):
                rest = rest.dropFirst()
                return value()
            case UInt8(ascii: "-"):
                rest = rest.dropFirst()
                return value().map { Fraction(top: -$0.top, bottom: $0.bottom) }
            case UInt8(ascii: "("):
                rest = rest.dropFirst()
                guard let v = sum(), peek() == UInt8(ascii: ")") else { return nil }
                rest = rest.dropFirst()
                return v
            default:
                let number = rest.prefix { ($0 >= UInt8(ascii: "0") && $0 <= UInt8(ascii: "9")) || $0 == UInt8(ascii: ".") || $0 == UInt8(ascii: ",") }
                rest = rest.dropFirst(number.count)
                let text = String(decoding: number, as: UTF8.self).replacingOccurrences(of: ",", with: ".")
                // a second separator ("1.000,5") does not parse: what was meant is not guessed
                guard Double(text) != nil else { return nil }
                let decimals = text.firstIndex(of: ".").map { text[$0...].count - 1 } ?? 0
                return Fraction(top: Whole(text.replacingOccurrences(of: ".", with: "")), bottom: Whole("1" + String(repeating: "0", count: decimals)))
            }
        }
    }

    /// Twelve significant digits without trailing zeros (whole numbers in full).
    static func write(_ v: Double, comma: Bool) -> String? {
        guard v.isFinite, abs(v) < 1e15 else { return nil }
        if v == 0 { return "0" }
        let decimals = max(11 - Int(floor(log10(abs(v)))), 0)
        var s = String(format: "%.\(decimals)f", v)
        if s.contains(".") {
            while s.hasSuffix("0") { s.removeLast() }
            if s.hasSuffix(".") { s.removeLast() }
        }
        return comma ? s.replacingOccurrences(of: ".", with: ",") : s
    }

    static let icon: NSImage = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.apple.calculator")
        .map { NSWorkspace.shared.icon(forFile: $0.path) } ?? NSImage(named: NSImage.applicationIconName)!

    /// The self-test has a pasteboard of its own.
    nonisolated(unsafe) static var pasteboard = NSPasteboard.general

    static func copy(_ result: String) {
        pasteboard.clearContents()
        pasteboard.setString(result, forType: .string)
    }

    static func row(_ result: String) -> HyperSearchRow {
        HyperSearchRow(url: URL(string: "about:blank")!, name: result, detail: String(localized: "Copy to clipboard"), icon: icon, section: .calc)
    }
}

/// One row of HyperSearch's list.
struct HyperSearchRow {
    let url: URL
    /// What the row shows: the file's name, or for an app the name macOS shows.
    let name: String
    /// An app, listed under Apps with "App" under its name.
    let isApp: Bool
    /// A folder that opens as one (a package is one item, so an app starts with Return).
    let isFolder: Bool
    /// nil: the browser's, which may be looked up only after the row was made.
    private let ownIcon: NSImage?
    var icon: NSImage { ownIcon ?? HyperSearchWeb.icon }
    var section: HyperSearchSection
    /// The line under the name, for a row that is no file: a page of System Settings.
    let detail: String?

    /// What HyperSearchMemory keeps it under.
    var key: String { url.isFileURL ? url.path : url.absoluteString }

    /// A page of System Settings or a setting on one.
    init?(link: String, name: String, detail: String?, section: HyperSearchSection = .settings) {
        guard let url = URL(string: link), url.scheme == "x-apple.systempreferences" else { return nil }
        self.init(url: url, name: name, detail: detail, icon: HyperSearchSettings.icon, section: section)
    }

    /// A row that is no file: what it opens, and what it shows.
    init(url: URL, name: String, detail: String?, icon: NSImage?, section: HyperSearchSection) {
        self.url = url
        self.name = name
        self.detail = detail
        self.section = section
        ownIcon = icon
        isApp = false
        isFolder = false
    }

    init(setting e: HyperSearchSettings.Entry) {
        let systemSettings = String(localized: "System Settings")
        self.init(link: e.link, name: e.name, detail: e.page.isEmpty ? systemSettings : systemSettings + " › " + e.page)!
    }

    /// nil when the item is gone.
    init?(_ path: String, name: String? = nil, isApp: Bool = false, section: HyperSearchSection? = nil) {
        let url = URL(fileURLWithPath: path)
        guard let v = try? url.resourceValues(forKeys: [.isDirectoryKey, .isPackageKey]) else { return nil }
        self.url = url
        self.name = name ?? url.lastPathComponent
        self.isApp = isApp
        self.section = section ?? (isApp ? .apps : .files)
        detail = nil
        isFolder = v.isDirectory == true && v.isPackage != true
        ownIcon = NSWorkspace.shared.icon(forFile: path)
    }
}

/// Looks for remembered items and a typed path on the disk, away from every other work: one on
/// a server that does not answer keeps only itself waiting. A path still being looked for is not asked for again,
/// so opening the panel many times does not pile up threads.
enum HyperSearchLook {
    private static let lock = NSLock()
    nonisolated(unsafe) private static var waiting: [String: [(HyperSearchRow?) -> Void]] = [:]
    static let remembered = queue()
    /// For a path that is typed: each letter makes another one, and they do not hold Recent.
    static let typed = queue()

    /// What is on a disk under /Volumes waits in a line of that disk's own: the lookups on a
    /// server that does not answer would fill the shared line, and no other item was found then.
    nonisolated(unsafe) private static var disks: [String: OperationQueue] = [:]

    /// (with the lock held)
    private static func line(_ path: String, _ shared: OperationQueue) -> OperationQueue {
        let parts = path.split(separator: "/", maxSplits: 2)
        guard parts.count == 3, parts[0] == "Volumes" else { return shared }
        let key = (shared === typed ? "typed/" : "remembered/") + parts[1]
        if let own = disks[key] { return own }
        let own = queue(4)
        disks[key] = own
        return own
    }

    private static func queue(_ most: Int = 16) -> OperationQueue {
        let q = OperationQueue()
        q.maxConcurrentOperationCount = most
        q.qualityOfService = .userInitiated
        return q
    }

    /// The self-test: paths that answer only after so many seconds.
    nonisolated(unsafe) static var demoSlow: [String: TimeInterval] = [:]

    static func demoBusy(_ path: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return waiting[path] != nil
    }

    /// `found` gets the item's row, or nil when it is gone, on a queue of this.
    static func row(_ path: String, name: String? = nil, isApp: Bool = false, on queue: OperationQueue = remembered, found: @escaping (HyperSearchRow?) -> Void) {
        lock.lock()
        defer { lock.unlock() }
        if waiting[path] != nil {
            waiting[path]?.append(found)
            return
        }
        waiting[path] = [found]
        let slow = demoSlow[path]
        line(path, queue).addOperation {
            if let slow { Thread.sleep(forTimeInterval: slow) }
            let row = HyperSearchRow(path, name: name, isApp: isApp)
            lock.lock()
            let all = waiting.removeValue(forKey: path) ?? []
            lock.unlock()
            all.forEach { $0(row) }
        }
    }
}

/// The search for one typed text: the apps kept in memory first, then Spotlight's batches of
/// files and folders, on one queue. They are filtered, put in order and made into rows (is it a
/// folder, its icon) there, and `show` gets each finished list there. What was opened before is
/// looked for beside them and joins the list when it is found.
private final class HyperSearchRun: @unchecked Sendable {
    private var query: SpotlightQuery?
    private let queue = OperationQueue()
    private let extra: Set<String>
    private let words: [String]
    /// nil when the text may not go to the web.
    private let web: HyperSearchRow?
    /// The answer, when the text is a calculation.
    private let calc: HyperSearchRow?
    private let home = NSHomeDirectory()
    /// A list, whether Spotlight is done, and whether everything that can come first is in it:
    /// Spotlight's first files, the remembered ones and the bookmarks.
    private let show: ([HyperSearchRow], Bool, Bool) -> Void
    // the rest on the queue only
    private var best: [HyperSearchMatch.Ranked] = []
    private var rows: [String: HyperSearchRow?] = [:]
    private var packages: [String: Bool] = [:]
    private var shown: (paths: [String], done: Bool, settled: Bool)?
    private var seen: Set<String> = []
    private var appNames: [String: String] = [:]
    private var settings: [HyperSearchRow] = []
    /// nil until the bookmarks have been read.
    private var marks: [HyperSearchRow]?
    /// nil until the memory has been read.
    private var lift: HyperSearchMemory.Lift?
    /// Remembered files that are still looked for.
    private var looking = 0
    /// Spotlight's first files are in; Spotlight is done.
    private var files = false, done = false

    /// nil when nothing is typed. `packageExtensions` is Settings' list of package extensions.
    /// `lift` is nil while the memory is still being read (`remember` brings it then).
    init?(_ typed: String, packageExtensions: Set<String>, lift: HyperSearchMemory.Lift?, engine: HyperSearchWeb.Engine,
          show: @escaping ([HyperSearchRow], Bool, Bool) -> Void) {
        guard let predicate = HyperSearchMatch.predicate(typed) else { return nil }
        extra = packageExtensions
        words = HyperSearchMatch.words(typed)
        self.lift = lift
        web = HyperSearchWeb.searchRow(typed, engine: engine)
        calc = HyperSearchCalc.answer(typed).map { HyperSearchCalc.row($0) }
        self.show = show
        query = SpotlightQuery(predicate, limit: HyperSearchMatch.limit, queue: queue) { [weak self] paths, done in
            self?.take(paths, done: done)
        }
    }

    /// The apps go first on the queue, so the first list drawn has them.
    func start() {
        queue.addOperation { [weak self] in
            guard let self else { return }
            appNames = HyperSearchApps.current()
            findSettings()
            findMarks()
            look()
            merge(apps: Array(appNames.keys))
            list()
        }
        if !HyperSearch.demoNoSpotlight { query?.start() }
    }

    func stop() { query?.stop() }

    /// The self-test: a batch as Spotlight hands it over, and items that are in the list with it.
    func demoTake(_ paths: [String], found: [String], done: Bool) {
        queue.addOperation { [weak self] in
            guard let self else { return }
            best += found.map {
                HyperSearchMatch.Ranked(path: $0, name: ($0 as NSString).lastPathComponent, isApp: false, match: 1, depth: 1, whole: 0, score: 0)
            }
            take(paths, done: done)
        }
    }

    /// The memory has been read.
    func remember(_ new: HyperSearchMemory.Lift) {
        queue.addOperation { [weak self] in
            guard let self else { return }
            lift = new
            for i in best.indices { best[i].lift = new(best[i].path) }
            best.sort(by: HyperSearchMatch.before)
            shown = nil
            findSettings()
            look()
            list()
        }
    }

    /// The bookmarks have been read again.
    func bookmarksRead() {
        queue.addOperation { [weak self] in
            guard let self else { return }
            let before = marks?.map(\.key)
            findMarks()
            if marks?.map(\.key) != before { shown = nil }
            list()
        }
    }

    private func findMarks() {
        marks = HyperSearchBookmarks.current().map { HyperSearchBookmarks.find($0, words).compactMap { HyperSearchBookmarks.row($0) } }
    }

    private func findSettings() {
        settings = HyperSearchSettings.find(HyperSearchSettings.current(), words) { self.lift?($0) ?? 0 }.map { HyperSearchRow(setting: $0) }
    }

    /// Looks for the files opened before that have the words, so one Spotlight does not have, or
    /// has beyond `limit`, is still found (quick_search.rs `matching_history`). One that is gone
    /// takes no place.
    private func look() {
        for (key, use) in lift?.uses ?? [:] where key.hasPrefix("/") && !use.isApp && HyperSearchMatch.named((key as NSString).lastPathComponent, words) {
            looking += 1
            HyperSearchLook.row(key) { [weak self] row in
                self?.queue.addOperation {
                    guard let self else { return }
                    self.looking -= 1
                    if let row, !self.best.contains(where: { $0.path == key }) {
                        self.seen.insert(key)
                        self.rows[key] = row
                        self.merge([key])
                    }
                    self.list()
                }
            }
        }
    }

    /// A batch from Spotlight.
    private func take(_ found: [String], done: Bool) {
        var paths = found
        // The home folder's own items come from the disk as well, with the first batch.
        // Spotlight leaves Desktop, Documents and Downloads out for an app that macOS
        // has not let into them, and after the user allows it, an app that is already
        // running still does not get those three folders themselves until it starts again
        // (measured on macOS 27.2.1: what is inside them arrives a few seconds later).
        if !files {
            files = true
            paths += ((try? FileManager.default.contentsOfDirectory(atPath: home)) ?? []).map { home + "/" + $0 }
        }
        self.done = done
        merge(paths.filter { seen.insert($0).inserted })
        list()
    }

    private func merge(_ found: [String] = [], apps: [String] = []) {
        // the * of a multiplication is no wildcard here, but what Spotlight matched with it is noise
        let paths = calc != nil && words.joined().contains("*") ? [] : found
        best = HyperSearchMatch.merge(best, with: paths, apps: apps, words: words, home: home,
                                      appName: { self.appNames[$0] ?? ($0 as NSString).lastPathComponent }, lift: { self.lift?($0) ?? 0 }) { self.isPackage($0) }
    }

    /// Hands the list over, unless nothing in it changed.
    private func list() {
        let now = (paths: best.map(\.path), done: done, settled: files && lift != nil && looking == 0 && marks != nil)
        if let shown, shown == now { return }
        shown = now
        var list = best.compactMap { row($0) }
        // System Settings between the apps and the files, as on Windows
        list.insert(contentsOf: settings, at: list.firstIndex { !$0.isApp } ?? list.count)
        // the bookmarks after the files
        list += marks ?? []
        // the item the choices speak for most leaves its section and goes first, whatever it is
        if let i = HyperSearchMemory.best(list.map(\.key), weights: lift?.weights ?? [:]) {
            var top = list.remove(at: i)
            top.section = .best
            list.insert(top, at: 0)
        }
        if let calc { list.insert(calc, at: 0) }
        // the web, always last
        if let web { list.append(web) }
        show(list, now.done, now.settled)
    }

    private func row(_ ranked: HyperSearchMatch.Ranked) -> HyperSearchRow? {
        if let known = rows[ranked.path] { return known }
        let row = HyperSearchRow(ranked.path, name: ranked.isApp ? ranked.name : nil, isApp: ranked.isApp)
        rows[ranked.path] = row
        return row
    }

    /// ItemDisplay.isPackageDirectory's rule, with a memory of this queue's own (that one's is
    /// the main thread's).
    private func isPackage(_ name: String) -> Bool {
        let ext = (name as NSString).pathExtension.lowercased()
        guard !ext.isEmpty else { return false }
        if extra.contains(ext) { return true }
        if let known = packages[ext] { return known }
        let type = UTType(filenameExtension: ext)
        let package = type.map { $0.conforms(to: .package) || $0.conforms(to: .application) || $0.conforms(to: .bundle) } ?? false
        packages[ext] = package
        return package
    }
}

// MARK: - the folders macOS guards

/// macOS leaves Desktop, Documents, Downloads and iCloud Drive out of Spotlight's answers for an
/// app it has not let into them: a search then has nothing from inside them, and nothing says
/// so. An app is let in when it opens the folder and the user allows it. So each of them is
/// opened and closed when HyperSearch is switched on: where the user has not decided yet,
/// macOS asks them at that moment. It is not done when the panel opens, because macOS'
/// question takes the keyboard, and the panel closes when it loses the keyboard. An open can
/// wait for the answer, so it is done off the main thread.
enum HyperSearchAccess {
    /// Nothing is opened in the self-test, which must not put macOS' questions on the screen.
    static func ask() {
        guard ProcessInfo.processInfo.environment["RF_SELFTEST"] == nil else { return }
        let home = NSHomeDirectory()
        DispatchQueue.global(qos: .userInitiated).async {
            for folder in ["Desktop", "Documents", "Downloads", "Library/Mobile Documents/com~apple~CloudDocs"] {
                let fd = open(home + "/" + folder, O_RDONLY | O_DIRECTORY)
                let problem = errno
                if fd >= 0 {
                    close(fd)
                } else if problem != ENOENT {
                    // ENOENT: the folder is not on this Mac (no iCloud Drive)
                    Log.write("HyperSearch: macOS does not let rustyfiles into ~/\(folder) (\(problem)), so Spotlight leaves what is inside it out of the results")
                }
            }
        }
    }
}

// MARK: - the panel

/// HyperSearch (the Windows app's quick search, Alt+Space there): a field and a list over
/// whatever app is in front, opened by a shortcut of its own (Settings › General › Startup). It finds
/// apps, files and folders by name in the index macOS keeps. Return opens: a folder in rustyfiles,
/// an app by starting it, anything else with its app; ⌘Return shows the item in its folder, in
/// rustyfiles. Esc, the
/// shortcut again or a click elsewhere closes it. The panel takes the keyboard without bringing
/// rustyfiles forward, so the app in front stays in front and has the keyboard back after Esc
/// (discussion 3314).
@MainActor
final class HyperSearch: NSObject, NSTextFieldDelegate, NSTableViewDataSource, NSTableViewDelegate {
    private static var current: HyperSearch?

    static var isOpen: Bool { current != nil }

    /// The panel when it is open (RF_SNAPSHOT draws it).
    static var window: NSWindow? { current?.panel }

    /// What the shortcut does: opens the panel, or closes the open one.
    static func toggle() {
        if let current { current.close() } else { show() }
    }

    static func show() {
        current?.close()
        HyperSearchApps.refresh()
        HyperSearchSettings.warm()
        HyperSearchWeb.warm()
        HyperSearchBookmarks.refresh()
        HyperSearchMemory.load()
        let s = HyperSearch()
        current = s
        s.present()
    }

    /// The bookmarks have been read.
    static func bookmarksRead() { current?.run?.bookmarksRead() }

    /// The browser's icon was looked up.
    static func redraw() {
        current?.table.enumerateAvailableRowViews { view, _ in view.subviews.forEach { $0.needsDisplay = true } }
    }

    /// The memory has been read: the open panel lists Recent, or lifts what it has found.
    static func memoryRead() {
        guard let s = current else { return }
        if let run = s.run {
            run.remember(HyperSearchMemory.lift(s.field.stringValue))
        } else if s.typedNothing {
            s.showRecent(s.asked)
        }
    }

    /// Development (RF_DEMO_HYPERSEARCH): types `text` into the open panel.
    static func demoType(_ text: String) {
        guard let s = current else { return }
        s.field.stringValue = text
        s.field.currentEditor()?.selectedRange = NSRange(location: (text as NSString).length, length: 0)
        s.search()
    }

    /// The self-test: rows without a search (Spotlight does not index its scratch folder), and
    /// a key the way the field hands it on; `reveal` is ⌘Return.
    static func demoRows(_ urls: [URL]) {
        demoRows(urls.compactMap { HyperSearchRow($0.path) })
    }

    static func demoRows(_ rows: [HyperSearchRow]) {
        guard let s = current else { return }
        // a list still coming for the text before (Recent, when the panel opened) is dropped
        s.asked += 1
        s.show(rows, done: true)
    }

    /// The self-test: the rows' names, in order.
    static var demoNames: [String] { current?.rows.map(\.name) ?? [] }

    /// The self-test: the section titles over the list, in order.
    static var demoTitles: [String] {
        current?.lines.compactMap { if case .title(let t) = $0 { t.title } else { nil } } ?? []
    }

    /// The self-test: whether the list answers the text in the field.
    static var demoCurrent: Bool { current?.isCurrent == true }

    /// The self-test: no question goes to Spotlight, its batches come from `demoTake`.
    nonisolated(unsafe) static var demoNoSpotlight = false

    static func demoTake(_ paths: [String], found: [String] = [], done: Bool) {
        current?.run?.demoTake(paths, found: found, done: done)
    }

    /// Opens a row that is no folder; the self-test only notes what would be opened.
    static var opener: (URL) -> Void = { NSWorkspace.shared.open($0) }

    /// The self-test: a click on the selected row.
    static func demoClick() {
        if let s = current { s.click(s.table.selectedRow, reveal: false) }
    }

    @discardableResult
    static func demoKey(_ command: Selector, reveal: Bool = false) -> Bool {
        guard let s = current else { return false }
        if reveal {
            s.returnKey(reveal: true)
            return true
        }
        return s.key(command)
    }

    private let panel: HyperSearchPanel
    private let field = NSTextField()
    private let table: NSTableView
    /// rustyfiles' icon before the field; in the bar look its handle too (HyperSearchHandle)
    private let logo: NSImageView
    private let clear = NSButton()
    private let scroll = NSScrollView()
    private let hints = HyperSearchHints()
    private let nothing = NSTextField(labelWithString: String(localized: "Nothing found"))
    private let width: CGFloat
    private let rowHeight: CGFloat
    private let titleHeight: CGFloat = 26
    private let hintsHeight: CGFloat = 30
    private let maxRows = 10

    /// The "bar" look (HyperSearchBar), as the setting was when the panel opened, and what only it has.
    private let bar: Bool
    private let card = HyperSearchCard()
    private let shortcut = NSTextField(labelWithString: "")
    private let keys = NSTextField(labelWithString: "↑↓   ↩   ⌘↩   Esc")
    /// The bar's top edge and middle, and the lowest place its list may reach.
    private var top: CGFloat = 0
    private var middle: CGFloat = 0
    private var floor: CGFloat = 0
    /// When the bar began to open; nil at rest.
    private var opening: Date?
    private var ticks: Timer?

    private var rows: [HyperSearchRow] = []
    /// What the table shows: the section titles and the rows (`rows`' indices) under them.
    fileprivate private(set) var lines: [HyperSearchLine] = []
    private var run: HyperSearchRun?
    /// Counts the searches: a list that arrives for an older text is dropped.
    private var asked = 0
    /// The search that `rows` are the answer to. Until a list for the new text is there, the one
    /// of the text before is still on the screen, and nothing in it can be opened.
    private var answered = 0
    private var isCurrent: Bool { answered == asked }
    /// Something that can come first in the list may still arrive (HyperSearchRun's `show`).
    private var unsettled = false
    /// Something on this Mac may still be found for the text: the search is not over.
    private var searching = false
    /// A Return has waited long enough for what can come first.
    private var waited = false
    /// Return was pressed and waits for the list (true: ⌘Return).
    private var pendingReturn: Bool?
    /// The last search ended and found nothing.
    private var empty = false
    /// The selection was moved by hand since the text changed: it stays on its item.
    private var moved = false

    private override init() {
        bar = AppSettings.hyperSearchBar
        width = bar ? HyperSearchBar.width : 680
        rowHeight = bar ? HyperSearchBar.rowHeight : 44
        table = bar ? HyperSearchBarTable() : NSTableView()
        logo = bar ? HyperSearchHandle() : NSImageView()
        panel = HyperSearchPanel(
            contentRect: NSRect(x: 0, y: 0, width: width, height: 56), styleMask: [.borderless, .nonactivatingPanel, .fullSizeContentView],
            backing: .buffered, defer: false)
        super.init()
        build()
    }

    // MARK: view

    /// The look of the Windows app's HyperSearch (quick_search.rs): the app's icon by the
    /// field, the results under "Apps" and "Files and folders", the selected row marked as in
    /// the file list with what Return does at its right, and the keys in a bar at the bottom.
    private func build() {
        let root: NSView = bar ? card : PaletteBackground()
        panel.contentView = root
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.level = .floating
        // over a full-screen app too, on whatever desktop is in front
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        // rustyfiles is not the app in front while the panel is open
        panel.hidesOnDeactivate = false
        panel.onResign = { [weak self] in self?.close() }
        panel.onReveal = { [weak self] in self?.returnKey(reveal: true) }

        logo.image = NSApp.applicationIconImage
        logo.imageScaling = .scaleProportionallyUpOrDown
        root.addSubview(logo)

        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.font = .systemFont(ofSize: 17)
        field.placeholderString = String(localized: "Search apps, files and folders")
        field.delegate = self
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        root.addSubview(field)

        // empties the field; shown while there is text
        clear.image = NSImage(systemSymbolName: "xmark.circle.fill", accessibilityDescription: String(localized: "Clear"))
        clear.isBordered = false
        clear.contentTintColor = .tertiaryLabelColor
        clear.refusesFirstResponder = true
        clear.target = self
        clear.action = #selector(clearText)
        clear.isHidden = true
        root.addSubview(clear)

        let col = NSTableColumn(identifier: .init("c"))
        table.addTableColumn(col)
        table.headerView = nil
        table.rowHeight = rowHeight
        table.intercellSpacing = .zero
        table.backgroundColor = .clear
        table.style = .plain
        // the row draws its own selection, the file list's; the bar's row view draws the bar's
        table.selectionHighlightStyle = bar ? .regular : .none
        // the field keeps the keyboard when a row is clicked
        table.refusesFirstResponder = true
        // a row is always selected while there are rows: ↓ then moves from the first one
        table.allowsEmptySelection = false
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.action = #selector(clicked)
        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        root.addSubview(scroll)

        hints.isHidden = true
        root.addSubview(hints)

        nothing.font = .systemFont(ofSize: 13)
        nothing.textColor = .secondaryLabelColor
        nothing.alignment = .center
        nothing.isHidden = true
        root.addSubview(nothing)
        if bar { buildBar(root) }
    }

    /// What only the bar has: rustyfiles' icon as its handle, and the footer.
    private func buildBar(_ root: NSView) {
        field.font = .systemFont(ofSize: 16)
        // a scroll bar that takes room (System Settings: always shown) would cut off the end of the selected row
        scroll.scrollerStyle = .overlay
        (logo as? HyperSearchHandle)?.onMoved = { [weak self] in self?.barMoved() }
        (logo as? HyperSearchHandle)?.onHome = { [weak self] in self?.barHome() }
        shortcut.stringValue = GlobalHotKey.searchChoices.first { $0.id == AppSettings.hyperSearchHotKey }?.title ?? ""
        shortcut.font = .systemFont(ofSize: 10, weight: .semibold)
        keys.font = .systemFont(ofSize: 10, weight: .semibold)
        keys.alignment = .right
        for label in [shortcut, keys] { label.textColor = .tertiaryLabelColor }
        for view in [shortcut, keys] { root.addSubview(view) }
    }

    /// The bar was let go somewhere else: it opens there from now on, on whatever screen it opens.
    private func barMoved() {
        guard let area = (panel.screen ?? NSScreen.main)?.visibleFrame else { return }
        let own = HyperSearchBar.place(area, moved: .zero)
        AppSettings.hyperSearchBarMoved = CGSize(width: panel.frame.midX - own.x, height: own.y - panel.frame.maxY)
        putBar(on: area)
        layoutBar()
    }

    private func barHome() {
        AppSettings.hyperSearchBarMoved = .zero
        guard let area = (panel.screen ?? NSScreen.main)?.visibleFrame else { return }
        putBar(on: area)
        layoutBar()
    }

    private func putBar(on area: NSRect) {
        let at = HyperSearchBar.place(area, moved: AppSettings.hyperSearchBarMoved)
        top = at.y
        middle = at.x
        floor = area.minY + HyperSearchBar.gap
    }


    /// On the screen the pointer is on, a fifth of the way down, where the eye already is.
    private func present() {
        let screen = NSScreen.screens.first { $0.frame.contains(NSEvent.mouseLocation) } ?? NSScreen.main
        let area = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1280, height: 800)
        let h = panel.frame.height
        if bar {
            putBar(on: area)
            // the panel moves by itself: macOS' own fade would lie over it
            panel.animationBehavior = .none
            if !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion { open() }
        }
        panel.setFrame(NSRect(x: area.midX - width / 2, y: area.maxY - area.height * 0.2 - h, width: width, height: h), display: true)
        resize()
        // in front of the other app's windows, and key, without rustyfiles becoming the app in front
        panel.orderFrontRegardless()
        panel.makeKey()
        panel.makeFirstResponder(field)
        // nothing typed yet: Recent
        search()
    }

    private func height(_ line: HyperSearchLine) -> CGFloat {
        if case .title = line { titleHeight } else { rowHeight }
    }

    /// The panel grows downwards from its top edge: the field alone, or with the list (at most
    /// `maxRows` rows tall, then it scrolls) and the keys under it, or the line that says
    /// nothing was found.
    private func resize() {
        if bar { return layoutBar() }
        // the lines up to the `maxRows`th row, titles included, so the last one shows whole
        var linesH: CGFloat = 0, counted = 0
        for line in lines where counted < maxRows {
            linesH += height(line)
            if case .row = line { counted += 1 }
        }
        let listH = !rows.isEmpty ? linesH + 8 : empty ? rowHeight + 8 : 0
        let barH = rows.isEmpty ? 0 : hintsHeight
        let h = 56 + listH + barH
        var f = panel.frame
        let top = f.maxY
        f.size.height = h
        f.origin.y = top - h
        panel.setFrame(f, display: true)
        logo.frame = NSRect(x: 16, y: h - 41, width: 26, height: 26)
        field.frame = NSRect(x: 52, y: h - 44, width: width - 52 - 46, height: 26)
        clear.frame = NSRect(x: width - 40, y: h - 41, width: 24, height: 24)
        clear.isHidden = field.stringValue.isEmpty
        scroll.frame = NSRect(x: 6, y: barH + 4, width: width - 12, height: max(listH - 4, 0))
        scroll.isHidden = rows.isEmpty
        hints.frame = NSRect(x: 0, y: 0, width: width, height: barH)
        hints.isHidden = rows.isEmpty
        nothing.frame = NSRect(x: 18, y: 6 + (rowHeight - 18) / 2, width: width - 36, height: 18)
        nothing.isHidden = !(rows.isEmpty && empty)
        table.tableColumns.first?.width = scroll.frame.width
    }

    /// Starts the motion the bar opens with (HyperSearchBar.opening). The field has the keyboard all the while.
    private func open() {
        opening = Date()
        let timer = Timer(timeInterval: 1 / 120, repeats: true) { [weak self] timer in
            MainActor.assumeIsolated {
                guard let self, self.opening != nil else { return timer.invalidate() }
                self.layoutBar()
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        ticks = timer
    }

    /// The bar's `resize`: its top edge and its middle stay where they are. While it opens the
    /// panel is the shape of the moment, and what is in it keeps its place under that shape.
    private func layoutBar() {
        let room = top - floor - HyperSearchBar.fieldHeight - HyperSearchBar.footerHeight - 2 * HyperSearchBar.listInset
        // the section titles take room as well
        let shown = max(min(lines.reduce(0) { $0 + height($1) }, room, HyperSearchBar.listMax), 0)
        let open = !rows.isEmpty || empty
        let listH = !rows.isEmpty ? shown : empty ? rowHeight : 0
        let under = open ? listH + 2 * HyperSearchBar.listInset + HyperSearchBar.footerHeight : 0
        let h = HyperSearchBar.fieldHeight + under
        let moving = opening.flatMap { HyperSearchBar.opening(CGFloat(Date().timeIntervalSince($0) * 1000), h) }
        if moving == nil { opening = nil }
        let s = moving ?? HyperSearchBar.Shape(w: width, h: h, dy: 0, content: 1)
        panel.setFrame(NSRect(x: middle - s.w / 2, y: top - s.dy - s.h, width: s.w, height: s.h), display: true)
        card.open = open
        // from the resting card's left and top edge to the panel's own
        func place(_ view: NSView, _ x: CGFloat, _ fromTop: CGFloat, _ w: CGFloat, _ height: CGFloat) {
            view.frame = NSRect(x: x + (s.w - width) / 2, y: s.h - fromTop - height, width: w, height: height)
            view.alphaValue = s.content
        }
        place(logo, 16, 14, 22, 22)
        place(field, 48, 14, width - 48 - 44, 22)
        place(clear, width - 34, 16, 18, 18)
        clear.isHidden = field.stringValue.isEmpty
        let list = HyperSearchBar.fieldHeight + HyperSearchBar.listInset
        place(scroll, 8, list, width - 16, listH)
        scroll.isHidden = rows.isEmpty
        place(nothing, 18, list + (rowHeight - 18) / 2, width - 36, 18)
        nothing.isHidden = !(rows.isEmpty && empty)
        place(shortcut, 16, h - 21, 160, 14)
        place(keys, width - 216, h - 21, 200, 14)
        shortcut.isHidden = !open
        keys.isHidden = !open
        table.tableColumns.first?.width = scroll.frame.width
        panel.invalidateShadow()
    }

    func close() {
        guard Self.current === self else { return }
        ticks?.invalidate()
        ticks = nil
        Self.current = nil
        run?.stop()
        run = nil
        // what still arrives is for nobody, a waiting Return included
        asked += 1
        pendingReturn = nil
        panel.onResign = nil
        panel.orderOut(nil)
    }

    // MARK: searching

    /// The text changed: a new question to Spotlight. The list of the text before stays until
    /// the first batch of this one arrives (a few hundredths of a second), so it does not blink.
    private func search() {
        run?.stop()
        run = nil
        asked += 1
        moved = false
        unsettled = false
        searching = false
        waited = false
        pendingReturn = nil
        clear.isHidden = field.stringValue.isEmpty
        // typed into while it still opens: the bar is there at once, so that the letters are seen
        opening = nil
        if bar { layoutBar() }
        let id = asked, typed = field.stringValue
        // a pasted web address: the only row, it opens in the browser
        if let link = HyperSearchWeb.directURL(typed), let row = HyperSearchWeb.openRow(link) { return show([row], done: true) }
        // a pasted path: the only row when it is there, else the text is searched for
        guard let path = HyperSearchWeb.path(typed) else { return find(typed, id) }
        searching = true
        HyperSearchLook.row(path, on: HyperSearchLook.typed) { row in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard self.asked == id else { return }
                    if let row {
                        self.searching = false
                        self.show([row], done: true)
                    } else {
                        self.find(typed, id)
                    }
                    self.runPending()
                }
            }
        }
    }

    private var typedNothing: Bool { HyperSearchMatch.words(field.stringValue).isEmpty }

    /// The search for the typed text, or Recent when nothing is typed.
    private func find(_ typed: String, _ id: Int) {
        run = HyperSearchRun(typed, packageExtensions: AppSettings.packageExtensionSet,
                             lift: HyperSearchMemory.ready ? HyperSearchMemory.lift(typed) : nil,
                             engine: HyperSearchWeb.engine(AppSettings.hyperSearchWeb)) { [weak self] rows, done, settled in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let self, self.asked == id else { return }
                    self.show(rows, done: done)
                    if settled { self.unsettled = false }
                    self.searching = !done || !settled
                    self.runPending()
                }
            }
        }
        // nothing typed: the items used most
        guard let run else { return showRecent(id) }
        unsettled = true
        searching = true
        run.start()
    }

    /// The web search is selected only because nothing else is listed. Return leaves it alone
    /// while the search goes on, and for a path or a broken web address always: what was typed
    /// for this Mac would go to the search engine unasked. Moving to the row or clicking it still
    /// opens it.
    private var holdsWeb: Bool {
        guard !moved, let i = selectedItem, rows[i].section == .web else { return false }
        return searching || HyperSearchWeb.isPath(field.stringValue) || HyperSearchWeb.isBrokenLink(field.stringValue)
    }

    /// Return or ⌘Return. It opens what the typed text finds, so it waits for a list of that
    /// text, and up to a second for what may still come first in it. While only the web search
    /// is listed it waits until the search is over. A row chosen with the arrows opens at once.
    private func returnKey(reveal: Bool) {
        // an answer is the first row whatever else is found: nothing to wait for
        if !moved, let result = HyperSearchCalc.answer(field.stringValue) {
            close()
            return HyperSearchCalc.copy(result)
        }
        if isCurrent, !unsettled || moved || waited, !holdsWeb { return runSelected(reveal: reveal) }
        // a path that is not there: nothing more will come
        if isCurrent, !searching { return }
        // Recent is not there yet: nobody has seen what would be opened
        if typedNothing { return }
        let first = pendingReturn == nil
        pendingReturn = reveal
        guard first else { return }
        let id = asked
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.asked == id else { return }
                self.waited = true
                self.runPending()
            }
        }
    }

    /// Does the Return that waited, once there is a list of this text to open from.
    private func runPending() {
        guard let reveal = pendingReturn, isCurrent, !unsettled || waited else { return }
        if holdsWeb, searching { return }
        pendingReturn = nil
        if holdsWeb { return }
        runSelected(reveal: reveal)
    }

    /// Recent (quick_search.rs `recent`): the items used most, as rows; one that is gone is
    /// left out, and the next one is looked for instead. One that does not answer soon does not
    /// hold the others: it joins at the end, so that no row moves under the pointer.
    private func showRecent(_ id: Int) {
        let used = HyperSearchMemory.recent()
        var next = 0, looking = 0, late = false
        var found: [(place: Int, row: HyperSearchRow)] = []
        func draw() {
            show(found.map(\.row), done: false)
        }
        func look() {
            while found.count + looking < HyperSearchMemory.recentCount, next < used.count {
                let place = next, item = used[place]
                next += 1
                // a page of System Settings is no file to look for
                guard item.key.hasPrefix("/") else {
                    if let row = HyperSearchRow(link: item.key, name: item.use.name, detail: item.use.detail, section: .recent) { found.append((place, row)) }
                    continue
                }
                looking += 1
                HyperSearchLook.row(item.key, name: item.use.isApp ? item.use.name : nil, isApp: item.use.isApp) { row in
                    DispatchQueue.main.async {
                        MainActor.assumeIsolated {
                            guard self.asked == id else { return }
                            looking -= 1
                            if var row {
                                row.section = .recent
                                found.append((place, row))
                                if !late { found.sort { $0.place < $1.place } }
                            }
                            look()
                            if late ? row != nil : looking == 0 { draw() }
                        }
                    }
                }
            }
        }
        look()
        found.sort { $0.place < $1.place }
        guard looking > 0 else { return draw() }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) {
            MainActor.assumeIsolated {
                guard self.asked == id, looking > 0 else { return }
                late = true
                draw()
            }
        }
    }

    /// Takes a Recent row (or all of them, `nil`) out of the list and out of the memory.
    private func forgetRecent(_ item: Int?) {
        if let item {
            guard isCurrent, rows.indices.contains(item), rows[item].section == .recent else { return }
            HyperSearchMemory.forget(rows[item].key)
            // a row of Recent that is still looked for would bring the old list back
            asked += 1
            var left = rows
            left.remove(at: item)
            show(left, done: false)
            if !rows.isEmpty { select(min(item, rows.count - 1)) }
        } else {
            HyperSearchMemory.forget(nil)
            search()
        }
    }

    @objc private func clearText() {
        field.stringValue = ""
        panel.makeFirstResponder(field)
        search()
    }

    private func show(_ list: [HyperSearchRow], done: Bool) {
        let selected = moved ? selectedItem.map { rows[$0].url } : nil
        answered = asked
        rows = list
        empty = done && list.isEmpty
        lines = HyperSearchLine.lines(list)
        hints.recent = list.first?.section == .recent
        table.reloadData()
        // the list has its new height before the selection is scrolled to, or the first title
        // stays above the top after the list was empty
        resize()
        if !rows.isEmpty {
            // the best match, or the item the selection was moved to while it is still listed
            let same = selected.flatMap { url in rows.firstIndex { $0.url == url } }
            moved = same != nil
            select(same ?? 0)
        }
    }

    /// The selected row's index in `rows`.
    private var selectedItem: Int? {
        guard lines.indices.contains(table.selectedRow), case .row(let i) = lines[table.selectedRow] else { return nil }
        return i
    }

    private func select(_ item: Int) {
        guard let line = lines.firstIndex(where: { if case .row(item) = $0 { true } else { false } }) else { return }
        table.selectRowIndexes([line], byExtendingSelection: false)
        // the section's title comes into view with its first row
        table.scrollRowToVisible(line > 0 && line - 1 < lines.count && height(lines[line - 1]) == titleHeight ? line - 1 : line)
        table.scrollRowToVisible(line)
    }

    // MARK: keys

    /// Return opens the selected item: a folder in rustyfiles (the way `open -a rustyfiles
    /// <folder>` does, so "in a new window or a tab" holds), anything else with its app.
    /// `reveal` (⌘Return): its folder in rustyfiles, with the item selected.
    private func runSelected(reveal: Bool) {
        guard let i = selectedItem else { return }
        let item = rows[i]
        // a web search or a pasted address is not offered again, and stays off the disk: an
        // address can hold private parameters (quick_search.rs `remember_for`)
        if item.section != .web, item.section != .calc { HyperSearchMemory.remember(item, typed: field.stringValue) }
        close()
        if item.section == .calc { return HyperSearchCalc.copy(item.name) }
        // a page of System Settings has no folder: ⌘Return opens it as Return does
        if reveal, item.url.isFileURL {
            NSApp.activate()

            AppDelegate.shared.openWindow(at: item.url.deletingLastPathComponent(), selecting: item.url.lastPathComponent)
        } else if item.isFolder {
            NSApp.activate()
            AppDelegate.shared.application(NSApp, open: [item.url])
        } else {
            Self.opener(item.url)
        }
    }

    @objc private func clicked() {
        click(table.clickedRow, reveal: NSApp.currentEvent?.modifierFlags.contains(.command) == true)
    }

    private func click(_ line: Int, reveal: Bool) {
        guard isCurrent, lines.indices.contains(line), case .row = lines[line] else { return }
        runSelected(reveal: reveal)
    }

    func controlTextDidChange(_ obj: Notification) { search() }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy sel: Selector) -> Bool { key(sel) }

    /// A key the field does not keep for itself; false: the field's own.
    private func key(_ sel: Selector) -> Bool {
        switch sel {
        case #selector(NSResponder.moveDown(_:)): move(1)
        case #selector(NSResponder.moveUp(_:)): move(-1)
        case #selector(NSResponder.pageDown(_:)), #selector(NSResponder.scrollPageDown(_:)): move(maxRows)
        case #selector(NSResponder.pageUp(_:)), #selector(NSResponder.scrollPageUp(_:)): move(-maxRows)
        case #selector(NSResponder.insertNewline(_:)): returnKey(reveal: false)
        case #selector(NSResponder.cancelOperation(_:)): close()
        // ⌘⌫ takes a Recent row off the list (the Windows app's Shift+Delete), in an empty
        // field and not when the key is held: the ⌘⌫ that empties the field brings Recent up,
        // and its repeat would take the first row off
        case #selector(NSResponder.deleteToBeginningOfLine(_:)) where field.stringValue.isEmpty && NSApp.currentEvent.map({ $0.type == .keyDown && $0.isARepeat }) != true
            && isCurrent && selectedItem.map({ rows[$0].section == .recent }) == true:
            forgetRecent(selectedItem)
        default: return false
        }
        return true
    }

    /// Over the rows: the section titles are passed by.
    private func move(_ by: Int) {
        guard isCurrent, !rows.isEmpty else { return }
        // the user picks a row now: a Return from before does not open it
        pendingReturn = nil
        select(min(max((selectedItem ?? 0) + by, 0), rows.count - 1))
        moved = true
    }

    func numberOfRows(in tableView: NSTableView) -> Int { lines.count }

    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat { height(lines[row]) }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
        if case .row = lines[row] { true } else { false }
    }

    /// The rows draw the selection themselves: the one that had it and the one that has it are
    /// drawn again.
    func tableViewSelectionDidChange(_ notification: Notification) {
        table.enumerateAvailableRowViews { view, _ in view.subviews.forEach { $0.needsDisplay = true } }
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        switch lines[row] {
        case .title(let title):
            let cell = (tableView.makeView(withIdentifier: HyperSearchTitleView.id, owner: nil) as? HyperSearchTitleView) ?? HyperSearchTitleView()
            cell.title = title.title
            // Recent can be emptied (the Windows app's "Temizle", issue 1230)
            cell.onClear = title == .recent ? { [weak self] in self?.forgetRecent(nil) } : nil
            return cell
        case .row(let i):
            let cell = (tableView.makeView(withIdentifier: HyperSearchRowView.id, owner: nil) as? HyperSearchRowView) ?? HyperSearchRowView()
            cell.words = bar ? HyperSearchMatch.words(field.stringValue) : nil
            cell.row = rows[i]
            return cell
        }
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? { bar ? HyperSearchBarRow() : nil }
}

/// A line of HyperSearch's list: a section's title, or a row (its index in the rows).
enum HyperSearchLine {
    case title(HyperSearchSection)
    case row(Int)

    /// The rows under their sections' titles (the rows come in the sections' order).
    static func lines(_ rows: [HyperSearchRow]) -> [HyperSearchLine] {
        var lines: [HyperSearchLine] = []
        var last: HyperSearchSection?
        for (i, row) in rows.enumerated() {
            if row.section != last {
                if row.section != .calc { lines.append(.title(row.section)) }
                last = row.section
            }
            lines.append(.row(i))
        }
        return lines
    }
}

/// A panel that takes the keyboard while another app stays in front.
private final class HyperSearchPanel: NSPanel {
    var onResign: (() -> Void)?
    var onReveal: (() -> Void)?

    override var canBecomeKey: Bool { true }

    override func resignKey() {
        super.resignKey()
        onResign?()
    }

    /// ⌘Return (and ⌘Enter): the field does not hand a key with ⌘ on as a command.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.type == .keyDown, event.keyCode == 36 || event.keyCode == 76,
            event.modifierFlags.intersection([.command, .option, .control, .shift]) == .command {
            onReveal?()
            return true
        }
        return super.performKeyEquivalent(with: event)
    }
}

/// A section's title over its rows, small and quiet (quick_search.rs `section_title`).
private final class HyperSearchTitleView: NSTableCellView {
    static let id = NSUserInterfaceItemIdentifier("hyperSearchTitle")

    var title = "" { didSet { needsDisplay = true } }
    /// Set: a "Clear" button at the right that does this.
    var onClear: (() -> Void)? { didSet { clear.isHidden = onClear == nil } }
    private let clear = NSButton(title: String(localized: "Clear"), target: nil, action: nil)

    init() {
        super.init(frame: .zero)
        identifier = Self.id
        clear.isBordered = false
        clear.font = .systemFont(ofSize: 11.5)
        clear.contentTintColor = .secondaryLabelColor
        clear.refusesFirstResponder = true
        clear.target = self
        clear.action = #selector(cleared)
        clear.isHidden = true
        clear.autoresizingMask = [.minXMargin]
        addSubview(clear)
    }

    override func layout() {
        super.layout()
        clear.sizeToFit()
        clear.frame = NSRect(x: bounds.width - clear.frame.width - 12, y: (bounds.height - clear.frame.height) / 2,
                             width: clear.frame.width, height: clear.frame.height)
    }

    @objc private func cleared() { onClear?() }

    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ dirtyRect: NSRect) {
        let p = Palette.of(self)
        Draw.text(title, in: NSRect(x: 12, y: 2, width: bounds.width - 24, height: bounds.height - 4),
                  font: .systemFont(ofSize: 11.5, weight: .medium), color: p.textTertiary)
    }
}

/// A found item: its icon, its name (an app's as macOS shows it), and under the name the
/// folder it is in, or "App". The selected one is marked as in the file list, with what Return
/// does at its right.
private final class HyperSearchRowView: NSTableCellView {
    static let id = NSUserInterfaceItemIdentifier("hyperSearchRow")

    var row: HyperSearchRow? { didSet { needsDisplay = true } }
    /// The typed words, marked in the name in the bar look; nil in the ordinary one.
    var words: [String]?

    init() {
        super.init(frame: .zero)
        identifier = Self.id
    }

    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ dirtyRect: NSRect) {
        guard let row else { return }
        let p = Palette.of(self)
        let h = bounds.height
        let bar = words != nil
        let selected = (superview as? NSTableRowView)?.isSelected == true
        // the bar's row view draws its own selection with the Return sign (HyperSearchBarRow)
        if selected, !bar {
            let box = bounds.insetBy(dx: 2, dy: 2)
            Draw.roundedRect(box, radius: Metrics.radiusSmall, fill: p.selection)
            p.selectionBorder.setStroke()
            NSBezierPath(roundedRect: box.insetBy(dx: 0.5, dy: 0.5), xRadius: Metrics.radiusSmall, yRadius: Metrics.radiusSmall).stroke()
            Draw.selectionPill(in: box, accent: p.accent)
        }
        let iconSize: CGFloat = bar ? 26 : 28, textX: CGFloat = bar ? 48 : 52
        row.icon.draw(in: NSRect(x: bar ? 10 : 12, y: (h - iconSize) / 2, width: iconSize, height: iconSize))
        // what Return does, on the selected row (quick_search.rs: "Enter", and for a file or a
        // folder the key that shows it in its folder)
        let hint = !selected || bar ? "" : row.isApp || !row.url.isFileURL ? "↩" : "⌘↩ " + String(localized: "Show in folder")
        let hintFont = NSFont.systemFont(ofSize: 11.5)
        let hintW = hint.isEmpty ? 0 : Draw.textWidth(hint, font: hintFont) + 16
        if !hint.isEmpty {
            Draw.text(hint, in: NSRect(x: bounds.width - hintW, y: 0, width: hintW - 12, height: h), font: hintFont, color: p.textTertiary, align: .right)
        }
        let para = NSMutableParagraphStyle()
        para.lineBreakMode = .byTruncatingMiddle
        // (the bar's selected row has the Return sign at its end)
        let textW = bounds.width - textX - (bar ? 32 : 12 + hintW)
        let nameRect = NSRect(x: textX, y: h / 2 - 1, width: textW, height: 18)
        if let words {
            HyperSearchBar.title(row.name, words: words, p, para).draw(in: nameRect)
        } else {
            (row.name as NSString).draw(in: nameRect, withAttributes: [.font: NSFont.systemFont(ofSize: 13.5), .foregroundColor: p.text, .paragraphStyle: para])
        }
        // "App", or the folder with ~ for the home folder
        let folder = row.url.deletingLastPathComponent().path
        let home = NSHomeDirectory()
        let place = row.detail ?? (row.isApp ? String(localized: "App") : folder == home ? "~" : folder.hasPrefix(home + "/") ? "~" + folder.dropFirst(home.count) : folder)

        (place as NSString).draw(
            in: NSRect(x: textX, y: h / 2 - 16, width: textW, height: 15),
            withAttributes: [.font: NSFont.systemFont(ofSize: 11.5), .foregroundColor: p.textSecondary, .paragraphStyle: para])
    }
}

/// The keys under the list, in a bar with a line over it (quick_search.rs: "Enter: open",
/// "Ctrl+Enter: show in folder", "Esc: close").
private final class HyperSearchHints: NSView {
    /// Recent is listed: ⌘⌫ takes a row off it.
    var recent = false { didSet { needsDisplay = true } }

    private var keys: [String] {
        ["↩ " + String(localized: "Open"), "⌘↩ " + String(localized: "Show in folder")]
            + (recent ? ["⌘⌫ " + String(localized: "Remove from Recent")] : [])
            + ["↑↓ " + String(localized: "Select"), "esc " + String(localized: "Close")]
    }

    override func draw(_ dirtyRect: NSRect) {
        let p = Palette.of(self)
        p.divider.setFill()
        NSRect(x: 12, y: bounds.height - 1, width: bounds.width - 24, height: 1).fill()
        let font = NSFont.systemFont(ofSize: 11.5)
        var x: CGFloat = 18
        for key in keys {
            let w = Draw.textWidth(key, font: font)
            Draw.text(key, in: NSRect(x: x, y: 0, width: w, height: bounds.height - 1), font: font, color: p.textTertiary)
            x += w + 18
        }
    }

    override func viewDidChangeEffectiveAppearance() { needsDisplay = true }
}
