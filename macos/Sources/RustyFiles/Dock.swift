import AppKit
import ServiceManagement

// The Dock (experimental): rustyfiles' own Dock at the bottom of the screen, the middle island of
// the Windows app's dock (docs/design/dock.md). The apps you keep and the ones running, Downloads
// and the Trash, and rustyfiles' Home in front of them.
//
// WHAT IT IS NOT: a replacement of the macOS Dock's process. Mission Control, Spaces, the app
// switcher and full screen belong to that process and stay as they are; macOS gives an app no way
// to take them. The macOS Dock stays as it is unless the user asks for it to be hidden while this
// one is on (`SystemDock`); that is undone when the switch goes off or rustyfiles quits.
//
// WHAT IT NEEDS: nothing. The running apps come from NSWorkspace and apps are started and brought
// forward by Launch Services, so there is no Accessibility and no Screen Recording permission
// here. That is also why it has no list of an app's windows, no previews and no badges.
//
// The Start panel, the search field, the tray, the clock and the control centre of the Windows
// dock have no place here: the menu bar and Spotlight are macOS's own for those.

// MARK: - settings

extension AppSettings {
    enum DockSize: String, CaseIterable {
        case small, medium, large, xlarge

        /// The Windows dock's sizes (rf_win::dock::size): every length is multiplied by this.
        var factor: CGFloat {
            switch self {
            case .small: 0.85
            case .medium: 1
            case .large: 1.2
            case .xlarge: 1.4
            }
        }
    }

    /// The screen's edge the Dock is on.
    enum DockEdge: String, CaseIterable { case bottom, left, right }

    enum DockMagnify: String, CaseIterable {
        case off, subtle, full

        /// How big the icon under the pointer becomes (magnify.rs `Strength::peak`).
        var peak: CGFloat {
            switch self {
            case .off: 1
            case .subtle: 1.25
            case .full: 1.55
            }
        }
    }

    private static func dockFlag(_ key: String, _ fallback: Bool) -> Bool {
        UserDefaults.standard.object(forKey: key) == nil ? fallback : UserDefaults.standard.bool(forKey: key)
    }

    private static func dockStore(_ value: Any?, _ key: String) {
        UserDefaults.standard.set(value, forKey: key)
        NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": key])
    }

    /// Settings › Dock: the one switch. Off to start with.
    static var dockEnabled: Bool {
        get { dockFlag("dockEnabled", false) }
        set { dockStore(newValue, "dockEnabled") }
    }

    /// The macOS Dock is kept out of the way while ours is on. Off to start with: after a crash or
    /// a forced quit nothing of ours runs that could put the macOS Dock back.
    static var dockHidesSystemDock: Bool {
        get { dockFlag("dockHidesSystemDock", false) }
        set { dockStore(newValue, "dockHidesSystemDock") }
    }

    static var dockSize: DockSize {
        get { UserDefaults.standard.string(forKey: "dockSize").flatMap(DockSize.init(rawValue:)) ?? .medium }
        set { dockStore(newValue.rawValue, "dockSize") }
    }

    static var dockEdge: DockEdge {
        get { UserDefaults.standard.string(forKey: "dockEdge").flatMap(DockEdge.init(rawValue:)) ?? .bottom }
        set { dockStore(newValue.rawValue, "dockEdge") }
    }

    static var dockMagnify: DockMagnify {
        get { UserDefaults.standard.string(forKey: "dockMagnify").flatMap(DockMagnify.init(rawValue:)) ?? .full }
        set { dockStore(newValue.rawValue, "dockMagnify") }
    }

    /// The Dock slides under the screen's edge and comes back when the pointer touches the edge.
    static var dockAutoHide: Bool {
        get { dockFlag("dockAutoHide", false) }
        set { dockStore(newValue, "dockAutoHide") }
    }

    /// A Dock on every display; off: on the display with the menu bar.
    static var dockEveryScreen: Bool {
        get { dockFlag("dockEveryScreen", false) }
        set { dockStore(newValue, "dockEveryScreen") }
    }

    static var dockShowsHome: Bool {
        get { dockFlag("dockShowsHome", true) }
        set { dockStore(newValue, "dockShowsHome") }
    }

    /// Running apps that are not kept in the Dock, after the kept ones.
    static var dockShowsRunning: Bool {
        get { dockFlag("dockShowsRunning", true) }
        set { dockStore(newValue, "dockShowsRunning") }
    }

    /// Finder always runs; it is left out of the running apps unless asked for (or kept).
    static var dockShowsFinder: Bool {
        get { dockFlag("dockShowsFinder", false) }
        set { dockStore(newValue, "dockShowsFinder") }
    }

    static var dockShowsDownloads: Bool {
        get { dockFlag("dockShowsDownloads", true) }
        set { dockStore(newValue, "dockShowsDownloads") }
    }

    static var dockShowsTrash: Bool {
        get { dockFlag("dockShowsTrash", true) }
        set { dockStore(newValue, "dockShowsTrash") }
    }

    /// A click on the app in front hides it (the Windows dock minimises it).
    static var dockClickHides: Bool {
        get { dockFlag("dockClickHides", false) }
        set { dockStore(newValue, "dockClickHides") }
    }

    /// The kept apps, as paths of their bundles, in the Dock's order.
    static var dockPins: [String] {
        get { UserDefaults.standard.stringArray(forKey: "dockPins") ?? [] }
        set { dockStore(newValue, "dockPins") }
    }
}

// MARK: - the arithmetic

/// One item's place along the Dock: its left edge and its width, in dock units (the points of
/// the Medium size) from the resting glass's left edge.
struct DockSpan: Equatable {
    var x: CGFloat
    var width: CGFloat
}

/// One moment of the Dock: where every item is and how wide the glass is. `left` is negative
/// while the glass is wider than at rest (it widens around its centre).
struct DockFrame: Equatable {
    var spans: [DockSpan]
    var left: CGFloat
    var width: CGFloat
}

/// The Dock's lengths and the magnification, the numbers and the rules of the Windows dock
/// (rf_win::dock::layout and ::magnify), in dock units. Arithmetic only, so SelfTest can check it.
enum DockLayout {
    enum Slot { case icon, separator }

    static let iconRest: CGFloat = 44
    static let padding: CGFloat = 12
    static let gap: CGFloat = 10
    static let separatorWidth: CGFloat = 1
    static let height: CGFloat = 72
    static let radius: CGFloat = 24
    /// An icon's bottom edge above the glass's bottom edge; the running mark is in this room.
    static let baseline: CGFloat = 12
    /// The glass above the screen's bottom edge.
    static let marginBottom: CGFloat = 4
    /// The least room kept between the glass and the screen's sides.
    static let marginSide: CGFloat = 12
    /// How far the bell reaches to each side, in icon slots, and the same in units.
    static let reachSlots: CGFloat = 2.5
    static let reach: CGFloat = reachSlots * (iconRest + gap)
    /// The least gap two items are squeezed to when the glass cannot widen any more.
    static let minGap: CGFloat = 2
    /// What the glass may widen to each side while icons grow (the widest it gets is about 30).
    static let sideReserve: CGFloat = 40

    /// 1 at the pointer, 0 at `reach` and beyond, a raised cosine between: no kink at either end.
    static func bell(_ distance: CGFloat) -> CGFloat {
        let u = min(abs(distance) / reach, 1)
        return 0.5 * (1 + cos(.pi * u))
    }

    /// The size factor of an icon whose rest centre is `distance` from the pointer.
    static func factor(_ distance: CGFloat, peak: CGFloat, presence: CGFloat) -> CGFloat {
        1 + (peak - 1) * min(max(presence, 0), 1) * bell(distance)
    }

    static func naturalWidth(_ slots: [Slot], sizes: [CGFloat]) -> CGFloat {
        guard !slots.isEmpty else { return 2 * padding }
        let separators = CGFloat(slots.filter { $0 == .separator }.count)
        return 2 * padding + sizes.reduce(0, +) + separators * separatorWidth + CGFloat(slots.count - 1) * gap
    }

    /// Where each item lies inside a row `width` wide while the icons have `sizes` (one per
    /// icon). The row keeps its width: the gaps give way down to `minGap`, and only when even
    /// that is not enough do all icons shrink together.
    static func fit(_ slots: [Slot], sizes: [CGFloat], width: CGFloat) -> [DockSpan] {
        guard !slots.isEmpty else { return [] }
        let inner = max(width - 2 * padding, 0)
        let separators = CGFloat(slots.filter { $0 == .separator }.count)
        let iconTotal = sizes.reduce(0, +)
        let gaps = CGFloat(slots.count - 1)
        var space: CGFloat = 0, k: CGFloat = 1
        if gaps == 0 {
            if iconTotal > inner, iconTotal > 0 { k = inner / iconTotal }
        } else {
            space = min((inner - iconTotal - separators * separatorWidth) / gaps, gap)
            if space < minGap {
                space = minGap
                let room = inner - separators * separatorWidth - gaps * minGap
                k = iconTotal > 0 ? min(max(room / iconTotal, 0), 1) : 1
            }
        }
        var x = padding, icon = 0
        var out: [DockSpan] = []
        for (i, slot) in slots.enumerated() {
            if i > 0 { x += space }
            var w = separatorWidth
            if slot == .icon {
                w = (icon < sizes.count ? sizes[icon] : iconRest) * k
                icon += 1
            }
            out.append(DockSpan(x: x, width: w))
            x += w
        }
        return out
    }

    /// The Dock with nothing magnified, no wider than `maxWidth`.
    static func rest(_ slots: [Slot], maxWidth: CGFloat) -> DockFrame {
        let sizes = slots.filter { $0 == .icon }.map { _ in iconRest }
        let width = min(naturalWidth(slots, sizes: sizes), max(maxWidth, 2 * padding))
        return DockFrame(spans: fit(slots, sizes: sizes, width: width), left: 0, width: width)
    }

    /// The Dock while the pointer is at `pointerX` with the bell at `presence` (0 to 1): the
    /// icons grow by their rest centre's distance from the pointer and the glass widens by what
    /// they grew, up to `maxWidth`, around the resting glass's centre.
    static func frame(_ slots: [Slot], rest: DockFrame, pointerX: CGFloat, presence: CGFloat, peak: CGFloat, maxWidth: CGFloat) -> DockFrame {
        guard !slots.isEmpty, rest.spans.count == slots.count, presence > 0, peak > 1 else { return rest }
        var sizes: [CGFloat] = []
        var grown: CGFloat = 0
        for (slot, span) in zip(slots, rest.spans) where slot == .icon {
            let size = span.width * factor(pointerX - (span.x + span.width / 2), peak: peak, presence: presence)
            sizes.append(size)
            grown += size - span.width
        }
        let width = min(max(rest.width + max(grown, 0), rest.width), max(maxWidth, rest.width))
        let left = (rest.width - width) / 2
        let spans = fit(slots, sizes: sizes, width: width).map { DockSpan(x: $0.x + left, width: $0.width) }
        return DockFrame(spans: spans, left: left, width: width)
    }
}

// MARK: - the macOS Dock

/// Keeping the macOS Dock out of the way. An app cannot stop it (the system starts it again,
/// and Mission Control and Spaces are the same process), so it is given auto-hide with a delay
/// so long that it never slides out, the way other Dock replacements do it. What was there
/// before is remembered and put back.
///
/// Reading and writing settings can take long, so nothing here is called on the main thread
/// (`SystemDockSwitch` does it in the background).
enum SystemDock {
    nonisolated(unsafe) static let macOSDock = "com.apple.dock" as CFString
    /// What the Dock's settings were before we changed them. It is there until they are known to
    /// be back: it is all there is to put them back from.
    static let savedKey = "dockSavedSystemDock"

    /// The delay that means "never", and how `giveBack` knows a delay as ours.
    private static let never: Double = 1000

    // (everything is given so that the self-test never touches the macOS Dock; `sync` and `keep`
    // say whether the settings were really written)

    static func hide(_ domain: CFString = macOSDock, defaults: UserDefaults = .standard, keep: (UserDefaults) -> Bool = { $0.synchronize() },
                     sync: (CFString) -> Bool = CFPreferencesAppSynchronize, restart: () -> Void = SystemDock.restart) {
        guard defaults.dictionary(forKey: savedKey) == nil else { return }
        // settings that can't be read for certain can't be put back either
        guard sync(domain) else { return Log.write("the macOS Dock was not hidden: its settings could not be read") }
        let saved = current(domain)
        defaults.set(saved, forKey: savedKey)
        // (`set` alone only promises to write: a crash could lose what was there before)
        guard keep(defaults) else {
            defaults.removeObject(forKey: savedKey)
            return Log.write("the macOS Dock was not hidden: its settings could not be saved")
        }
        guard keepAway(domain, sync: sync) else {
            Log.write("the macOS Dock was not hidden: its settings could not be written")
            // undone at once, so the next try starts afresh; if that fails too, `restore` does it later
            if giveBack(saved, domain, sync: sync) { defaults.removeObject(forKey: savedKey) }
            return
        }
        restart()
    }

    /// After an error what was saved is kept, and the next call tries again: when a Dock setting
    /// changes, when rustyfiles quits, or when it next starts.
    static func restore(_ domain: CFString = macOSDock, defaults: UserDefaults = .standard,
                        sync: (CFString) -> Bool = CFPreferencesAppSynchronize, restart: () -> Void = SystemDock.restart) {
        guard let saved = defaults.dictionary(forKey: savedKey) else { return }
        guard giveBack(saved, domain, sync: sync) else {
            return Log.write("the macOS Dock's settings could not be put back; rustyfiles will try again")
        }
        defaults.removeObject(forKey: savedKey)
        restart()
    }

    /// The two settings we change, as they are; one that was never set is left out.
    static func current(_ domain: CFString) -> [String: Any] {
        var now: [String: Any] = [:]
        if let v = CFPreferencesCopyAppValue("autohide" as CFString, domain) as? Bool { now["autohide"] = v }
        if let v = CFPreferencesCopyAppValue("autohide-delay" as CFString, domain) as? Double { now["autohide-delay"] = v }
        return now
    }

    /// False: the settings may not have been written.
    static func keepAway(_ domain: CFString, sync: (CFString) -> Bool = CFPreferencesAppSynchronize) -> Bool {
        CFPreferencesSetAppValue("autohide" as CFString, kCFBooleanTrue, domain)
        CFPreferencesSetAppValue("autohide-delay" as CFString, never as CFNumber, domain)
        return sync(domain)
    }

    /// Puts `saved` back. A setting that is no longer what we made it was changed by the user in
    /// the meantime, and stays as it is. False: they may not be back.
    static func giveBack(_ saved: [String: Any], _ domain: CFString, sync: (CFString) -> Bool = CFPreferencesAppSynchronize) -> Bool {
        // (without this the user's own change could be missed and overwritten)
        guard sync(domain) else { return false }
        let now = current(domain)
        if now["autohide"] as? Bool == true {
            CFPreferencesSetAppValue("autohide" as CFString, (saved["autohide"] as? Bool).map { $0 ? kCFBooleanTrue : kCFBooleanFalse }, domain)
        }
        if now["autohide-delay"] as? Double == never {
            CFPreferencesSetAppValue("autohide-delay" as CFString, (saved["autohide-delay"] as? Double).map { $0 as CFNumber }, domain)
        }
        return sync(domain)
    }

    /// The Dock reads its settings when it starts; the system starts it again at once.
    static func restart() {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/killall")
        p.arguments = ["Dock"]
        p.standardError = FileHandle.nullDevice
        do { try p.run() } catch { Log.write("the macOS Dock was not restarted: \(error.localizedDescription)") }
    }

    /// The apps kept in the macOS Dock, in its order, for our Dock's first list. Only its settings
    /// are read: an app that is not there is left out when the Dock is drawn (`Dock.render`).
    static func keptApps() -> [String] {
        apps(in: UserDefaults(suiteName: "com.apple.dock")?.array(forKey: "persistent-apps") as? [[String: Any]] ?? [])
    }

    /// The bundle paths in the Dock's own list of tiles (tile-data › file-data › _CFURLString,
    /// a file URL, or a plain path in lists written by older systems).
    static func apps(in tiles: [[String: Any]]) -> [String] {
        tiles.compactMap { tile -> String? in
            guard let data = tile["tile-data"] as? [String: Any], let file = data["file-data"] as? [String: Any],
                let s = file["_CFURLString"] as? String, !s.isEmpty
            else { return nil }
            let path = s.hasPrefix("file:") ? URL(string: s)?.path : s
            return path.map { $0.count > 1 && $0.hasSuffix("/") ? String($0.dropLast()) : $0 }
        }
    }
}

/// Hides the macOS Dock and brings it back in the background, one after the other in the order
/// asked for, so the last choice is the one that stays.
@MainActor
final class SystemDockSwitch {
    private let queue = DispatchQueue(label: "rustyfiles.system-dock", qos: .userInitiated)
    private let hide: () -> Void
    private let restore: () -> Void
    private let hasSaved: () -> Bool
    /// Something was started, and may still be going on.
    private var used = false
    private var quitting = false

    /// (given so that the self-test never touches the macOS Dock)
    init(hide: @escaping () -> Void = { SystemDock.hide() }, restore: @escaping () -> Void = { SystemDock.restore() },
         hasSaved: @escaping () -> Bool = { UserDefaults.standard.dictionary(forKey: SystemDock.savedKey) != nil }) {
        self.hide = hide
        self.restore = restore
        self.hasSaved = hasSaved
    }

    func set(hidden: Bool) {
        // (once rustyfiles quits, nothing may hide it again)
        guard !quitting, hidden || used || hasSaved() else { return }
        used = true
        queue.async(execute: hidden ? hide : restore)
    }

    /// rustyfiles quits: the macOS Dock comes back after whatever is still going on, and then
    /// `done` is called. False: there is nothing to wait for, and `done` is not called.
    func quit(then done: @escaping @MainActor () -> Void) -> Bool {
        quitting = true
        guard used || hasSaved() else { return false }
        queue.async { [restore] in
            restore()
            // (by the run loop, in the mode AppKit waits in: after a termination signal the quit
            // itself runs in a block of the main queue, and another block there would never run)
            let modes = [CFRunLoopMode.commonModes.rawValue, RunLoop.Mode.modalPanel.rawValue as CFString] as CFArray
            CFRunLoopPerformBlock(CFRunLoopGetMain(), modes) { MainActor.assumeIsolated(done) }
            CFRunLoopWakeUp(CFRunLoopGetMain())
        }
        return true
    }
}

// MARK: - what the Dock shows

struct DockItem: Equatable {
    enum Kind: Equatable {
        case home
        case app(URL)
        case separator
        case downloads
        case trash
    }

    let kind: Kind
    var title = ""
    var pinned = false
    var running = false
    var front = false
    /// Started from the Dock and not running yet: its icon bounces.
    var launching = false
    var trashFull = false

    /// What the icon's picture is kept under.
    var iconKey: String {
        switch kind {
        case .home: "home"
        case .app(let url): url.path
        case .separator: ""
        case .downloads: "downloads"
        case .trash: trashFull ? "trash-full" : "trash"
        }
    }
}

/// Answers that need the disk, read off the main thread and remembered. An app can be on a disk
/// that is slow or gone, and a read there can take minutes: each key is read on its own, so it
/// holds up neither the interface nor the other keys.
@MainActor
final class DockLookups<Value> {
    private(set) var values: [String: Value] = [:]
    /// The keys being read; true: asked for again meanwhile, so what is being read may be old.
    private var reading: [String: Bool] = [:]

    func look(_ key: String, _ read: @escaping () -> Value, then done: @escaping @MainActor () -> Void) {
        guard reading[key] == nil else {
            reading[key] = true
            return
        }
        reading[key] = false
        DispatchQueue.global(qos: .userInitiated).async {
            let value = read()
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    let again = self.reading.removeValue(forKey: key) == true
                    self.values[key] = value
                    done()
                    if again { self.look(key, read, then: done) }
                }
            }
        }
    }
}

/// What the disk says about an app's bundle.
struct DockApp: Equatable {
    var exists: Bool
    var id: String?
    var title: String
    var path: String

    /// Reads the disk: never on the main thread.
    nonisolated static func read(_ path: String) -> DockApp {
        let url = URL(fileURLWithPath: path, isDirectory: true)
        let name = FileManager.default.displayName(atPath: path)
        return DockApp(exists: FileManager.default.fileExists(atPath: path), id: Bundle(url: url)?.bundleIdentifier,
                       title: name.hasSuffix(".app") ? String(name.dropLast(4)) : name, path: url.standardizedFileURL.path)
    }
}

/// Whether the Trash has something in it, for its picture and its menu. The folder is watched, so
/// that what Finder or a window of ours does to it shows too; it is opened and read off the main
/// thread. Without Full Disk Access it cannot be read, and the Trash is drawn empty.
///
/// The folder can be missing, and can be deleted and made again; a watcher stays with the folder
/// it was opened on. So what is watched is compared with what is there after every change, and
/// while there is nothing to watch the folder around it is watched instead.
@MainActor
final class DockTrash {
    /// What the disk says about the folder.
    private struct Seen {
        var full = false
        var unreadable = false
        /// The folder's own number, another one after it was deleted and made again; nil: no folder.
        var id: UInt64?
    }

    private(set) var full = false
    /// Read, and nothing in it. Not so when it can't be read: Empty Trash then offers the access.
    private(set) var knownEmpty = false
    private let folder: URL
    private let changed: @MainActor () -> Void
    private let reads = DockLookups<Seen>()
    private var watcher: DirectoryWatcher?
    /// The folder `watcher` was opened on.
    private var watched: UInt64?
    /// Only while the Trash itself can't be watched.
    private var parentWatcher: DirectoryWatcher?
    private var watching = false
    private var opening = false

    init(_ folder: URL, changed: @escaping @MainActor () -> Void) {
        self.folder = folder
        self.changed = changed
    }

    func watch() {
        watching = true
        if watcher == nil { open() } else { look() }
    }

    /// Something happened that may have made the Trash readable (access given in System Settings
    /// says nothing by itself): tried again, if it was not.
    func retry() {
        if watching, watcher == nil || reads.values["trash"]?.unreadable == true { watch() }
    }

    private func open() {
        guard !opening else { return }
        opening = true
        let folder = folder, needsParent = parentWatcher == nil
        DispatchQueue.global(qos: .utility).async { [weak self] in
            // (the number first: a folder changed in between is then opened once more, not missed)
            var id = Self.id(folder.path)
            var made = DirectoryWatcher(url: folder) { [weak self] in self?.look() }
            var parent: DirectoryWatcher?
            if made == nil, needsParent {
                parent = DirectoryWatcher(url: folder.deletingLastPathComponent()) { [weak self] in self?.retry() }
                // (it may have been made just before its parent was watched)
                id = Self.id(folder.path)
                made = DirectoryWatcher(url: folder) { [weak self] in self?.look() }
            }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let self else { return }
                    self.opening = false
                    guard self.watching else { return }
                    self.watcher = made
                    self.watched = id
                    self.parentWatcher = made == nil ? parent ?? self.parentWatcher : nil
                    self.look()
                }
            }
        }
    }

    func stop() {
        watching = false
        watcher = nil
        parentWatcher = nil
    }

    func look() {
        guard watching else { return }
        let path = folder.path
        reads.look("trash", { Self.read(path) }, then: { [weak self] in
            guard let self, self.watching, let now = self.reads.values["trash"] else { return }
            self.knownEmpty = !now.full && !now.unreadable
            if now.full != self.full {
                self.full = now.full
                self.changed()
            }
            // the folder that is watched is not the one that is there any more
            if self.watcher != nil, now.id != self.watched {
                self.watcher = nil
                self.open()
            }
        })
    }

    nonisolated private static func id(_ path: String) -> UInt64? {
        var s = stat()
        return lstat(path, &s) == 0 ? s.st_ino : nil
    }

    nonisolated private static func read(_ path: String) -> Seen {
        let id = id(path)
        do {
            let names = try FileManager.default.contentsOfDirectory(atPath: path)
            return Seen(full: names.contains { $0 != ".DS_Store" }, id: id)
        } catch {
            // no folder is an empty Trash
            return Seen(unreadable: (error as? CocoaError)?.code != .fileReadNoSuchFile, id: id)
        }
    }
}

@MainActor
final class Dock {
    static let shared = Dock()

    private(set) var items: [DockItem] = []
    private var panels: [DockPanel] = []
    private var workspaceObservers: [NSObjectProtocol] = []
    private var listening = false
    private var launching: [String: Date] = [:]
    let systemDock = SystemDockSwitch()
    private let trash = DockTrash(TrashBin.url) { Dock.shared.render() }
    private let bundles = DockLookups<DockApp>()
    private let icons = DockLookups<CGImage?>()
    /// The icons asked for since the settings last changed (`apply` has them all read again).
    private var iconsAsked = Set<String>()
    /// The pictures that do not come from the disk: rustyfiles' own and the Trash.
    private var ownIcons: [String: CGImage] = [:]
    private static let downloads = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask)[0]

    /// Puts the Dock's settings into effect: at start, and whenever one of them changes.
    func apply() {
        if !listening {
            listening = true
            NotificationCenter.default.addObserver(forName: .rfSettingsChanged, object: nil, queue: .main) { note in
                MainActor.assumeIsolated {
                    let key = AppSettings.changedKey(note)
                    if key == "dockPins" { Dock.shared.refresh() } else if Dock.concerns(key) { Dock.shared.apply() }
                }
            }
            NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { _ in
                MainActor.assumeIsolated { if AppSettings.dockEnabled { Dock.shared.rebuildPanels() } }
            }
        }
        guard AppSettings.dockEnabled else {
            stop()
            return
        }
        // the first time: the apps the macOS Dock keeps, so ours does not start empty
        if UserDefaults.standard.object(forKey: "dockPins") == nil { UserDefaults.standard.set(SystemDock.keptApps(), forKey: "dockPins") }
        systemDock.set(hidden: AppSettings.dockHidesSystemDock)
        quitOnTerminationSignal()
        if workspaceObservers.isEmpty {
            let nc = NSWorkspace.shared.notificationCenter
            for name in [NSWorkspace.didLaunchApplicationNotification, NSWorkspace.didTerminateApplicationNotification, NSWorkspace.didActivateApplicationNotification] {
                workspaceObservers.append(nc.addObserver(forName: name, object: nil, queue: .main) { _ in
                    MainActor.assumeIsolated { Dock.shared.refresh() }
                })
            }
        }
        iconsAsked = []
        ownIcons = [:]
        refresh()
        rebuildPanels()
        if AppSettings.dockShowsTrash { trash.watch() } else { trash.stop() }
    }

    /// The changed setting is one of the Dock's, or may be (`import`: a whole settings file).
    static func concerns(_ key: String) -> Bool { key.hasPrefix("dock") || key == "material" || key == "import" }

    private var terminationSignal: DispatchSourceSignal?

    /// `kill`, or whatever ends rustyfiles by a signal, would leave the macOS Dock hidden with no
    /// Dock of ours on the screen. The signal becomes an ordinary quit, which puts it back.
    /// (A forced quit cannot be caught: the macOS Dock then comes back when rustyfiles next starts
    /// with this Dock off, or is quit the ordinary way.)
    private func quitOnTerminationSignal() {
        guard terminationSignal == nil else { return }
        signal(SIGTERM, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .main)
        source.setEventHandler { MainActor.assumeIsolated { NSApp.terminate(nil) } }
        source.resume()
        terminationSignal = source
    }

    /// The Dock goes and the macOS Dock comes back: the switch turned off, or rustyfiles quits
    /// (the macOS Dock is back by then, see `applicationShouldTerminate`).
    func stop() {
        for o in workspaceObservers { NSWorkspace.shared.notificationCenter.removeObserver(o) }
        workspaceObservers = []
        trash.stop()
        closePanels()
        systemDock.set(hidden: false)
    }

    private func closePanels() {
        for p in panels {
            p.dockView.tearDown()
            p.close()
        }
        panels = []
    }

    private func rebuildPanels() {
        closePanels()
        let screens = AppSettings.dockEveryScreen ? NSScreen.screens : Array(NSScreen.screens.prefix(1))
        panels = screens.map { DockPanel(screen: $0, items: items) }
        for p in panels { p.orderFrontRegardless() }
    }

    // MARK: the items

    private func regularApps() -> [NSRunningApplication] {
        NSWorkspace.shared.runningApplications.filter {
            $0.activationPolicy == .regular && $0.bundleURL != nil && $0.processIdentifier != ProcessInfo.processInfo.processIdentifier
        }
    }

    /// The one of `running` that is the app at `path`: the same program, wherever its copy is.
    /// Before the disk has answered, only the path is compared.
    private func match(_ path: String, in running: [NSRunningApplication]) -> NSRunningApplication? {
        let known = bundles.values[path]
        return running.first { app in
            if let id = known?.id, id == app.bundleIdentifier { return true }
            guard let other = app.bundleURL?.path else { return false }
            return other == path || (known != nil && known?.path == (bundles.values[other]?.path ?? other))
        }
    }

    func runningApp(_ url: URL) -> NSRunningApplication? { match(url.path, in: regularApps()) }

    /// Draws what is known now and has the apps looked up again; what has changed is drawn when
    /// the disk answers.
    func refresh() {
        guard AppSettings.dockEnabled else { return }
        render()
        trash.retry()
        let running = regularApps().compactMap { $0.bundleURL?.path }.filter { bundles.values[$0] == nil }
        for path in Set(AppSettings.dockPins + running) {
            bundles.look(path, { DockApp.read(path) }, then: { [weak self] in self?.render() })
        }
    }

    private static func fileName(_ url: URL) -> String { url.deletingPathExtension().lastPathComponent }

    private func render() {
        guard AppSettings.dockEnabled else { return }
        let running = regularApps()
        let front = NSWorkspace.shared.frontmostApplication
        // a start that never came (the app quit at once, or asked something first) stops bouncing
        launching = launching.filter { Date().timeIntervalSince($0.value) < 15 }
        var apps: [DockItem] = []
        var taken = Set<pid_t>()
        for path in AppSettings.dockPins {
            let known = bundles.values[path], app = match(path, in: running)
            // an app the disk has not answered for yet has its place only when it is running
            guard known?.exists ?? (app != nil) else { continue }
            // rustyfiles kept in the macOS Dock: the Home icon is that one here
            if AppSettings.dockShowsHome, let id = known?.id, id == Bundle.main.bundleIdentifier { continue }
            // (told that it is a folder, URL does not ask the disk)
            let url = URL(fileURLWithPath: path, isDirectory: true)
            if let app {
                taken.insert(app.processIdentifier)
                launching[path] = nil
            }
            apps.append(DockItem(kind: .app(url), title: known?.title ?? app?.localizedName ?? Self.fileName(url), pinned: true, running: app != nil,
                                 front: app != nil && app?.processIdentifier == front?.processIdentifier, launching: launching[path] != nil))
        }
        if AppSettings.dockShowsRunning {
            for app in running.sorted(by: { ($0.launchDate ?? .distantPast) < ($1.launchDate ?? .distantPast) }) where !taken.contains(app.processIdentifier) {
                guard let url = app.bundleURL else { continue }
                if app.bundleIdentifier == "com.apple.finder", !AppSettings.dockShowsFinder { continue }
                apps.append(DockItem(kind: .app(url), title: app.localizedName ?? Self.fileName(url), running: true,
                                     front: app.processIdentifier == front?.processIdentifier))
            }
        }
        var all: [DockItem] = []
        if AppSettings.dockShowsHome {
            all.append(DockItem(kind: .home, title: "rustyfiles", running: true, front: front?.processIdentifier == ProcessInfo.processInfo.processIdentifier))
            if !apps.isEmpty { all.append(DockItem(kind: .separator)) }
        }
        all += apps
        var tail: [DockItem] = []
        if AppSettings.dockShowsDownloads { tail.append(DockItem(kind: .downloads, title: String(localized: "Downloads"))) }
        if AppSettings.dockShowsTrash { tail.append(DockItem(kind: .trash, title: String(localized: "Trash"), trashFull: trash.full)) }
        if !tail.isEmpty, !all.isEmpty { all.append(DockItem(kind: .separator)) }
        all += tail
        guard all != items else { return }
        items = all
        for p in panels { p.dockView.reload(items) }
    }

    /// An item's picture, `side` pixels square (the biggest it is ever drawn; layers scale it
    /// down). One that comes from the disk is nil, or the one from before, until it has been read;
    /// the Dock is then told (`DockView.iconRead`).
    func icon(_ item: DockItem, side: Int) -> CGImage? {
        let key = "\(item.iconKey)@\(side)"
        let path: String
        switch item.kind {
        case .home, .trash:
            if let cached = ownIcons[key] { return cached }
            let image = item.kind == .home ? NSApp.applicationIconImage : NSImage(named: item.trashFull ? NSImage.trashFullName : NSImage.trashEmptyName)
            ownIcons[key] = Self.drawn(image ?? NSImage(), side)
            return ownIcons[key]
        case .separator: return nil
        case .app(let url): path = url.path
        case .downloads: path = Self.downloads.path
        }
        if iconsAsked.insert(key).inserted {
            icons.look(key, {
                // (Safari in Applications is a link, and a link's picture has the alias arrow)
                Self.drawn(NSWorkspace.shared.icon(forFile: URL(fileURLWithPath: path).resolvingSymlinksInPath().path), side)
            }, then: { [weak self] in
                for p in self?.panels ?? [] { p.dockView.iconRead(item.iconKey) }
            })
        }
        // (until a new size is there, the picture in the old one)
        return (icons.values[key] ?? icons.values.first { $0.key.hasPrefix(item.iconKey + "@") }?.value) ?? nil
    }

    nonisolated private static func drawn(_ image: NSImage, _ side: Int) -> CGImage? {
        var rect = NSRect(x: 0, y: 0, width: side, height: side)
        return image.cgImage(forProposedRect: &rect, context: nil, hints: nil)
    }

    // MARK: what a click does

    /// Starts an app or brings it forward, as the macOS Dock does; `files` are opened with it.
    static func open(_ app: URL, files: [URL] = []) {
        let c = NSWorkspace.OpenConfiguration()
        c.activates = true
        if files.isEmpty {
            NSWorkspace.shared.openApplication(at: app, configuration: c)
        } else {
            NSWorkspace.shared.open(files, withApplicationAt: app, configuration: c)
        }
    }

    func clicked(_ item: DockItem) {
        switch item.kind {
        case .home:
            openHome()
        case .app(let url):
            if item.front, AppSettings.dockClickHides {
                runningApp(url)?.hide()
                return
            }
            if !item.running {
                launching[url.path] = Date()
                refresh()
                DispatchQueue.main.asyncAfter(deadline: .now() + 15.5) { MainActor.assumeIsolated { Dock.shared.refresh() } }
            }
            Self.open(url)
        case .downloads:
            NSApp.activate()
            AppDelegate.shared.application(NSApp, open: [Self.downloads])
        case .trash:
            NSApp.activate()
            AppDelegate.shared.application(NSApp, open: [TrashBin.url])
        case .separator:
            break
        }
    }

    /// rustyfiles' Home: a tab of the window in front, or a window, as General › Folders opened
    /// from other apps says.
    private func openHome(newWindow: Bool = false) {
        NSApp.activate()
        if !newWindow, !AppSettings.externalInNewWindow, let front = AppDelegate.shared.frontController {
            front.openTab(BrowserTab.homeURL, activate: true)
            front.window?.makeKeyAndOrderFront(nil)
        } else {
            AppDelegate.shared.openWindow(at: BrowserTab.homeURL)
        }
    }

    private func openDockSettings() {
        NSApp.activate()
        let w = AppDelegate.shared.frontController ?? AppDelegate.shared.openWindow(at: BrowserTab.homeURL)
        w.openSettings(page: .dock)
        w.window?.makeKeyAndOrderFront(nil)
    }

    // MARK: kept apps

    func keep(_ url: URL, at index: Int? = nil) {
        var pins = AppSettings.dockPins.filter { $0 != url.path }
        pins.insert(url.path, at: min(max(index ?? pins.count, 0), pins.count))
        AppSettings.dockPins = pins
    }

    func remove(_ url: URL) {
        AppSettings.dockPins = AppSettings.dockPins.filter { $0 != url.path }
    }

    /// A kept app dragged onto another kept app's place takes that place.
    func move(_ url: URL, before other: URL) {
        var pins = AppSettings.dockPins
        guard let from = pins.firstIndex(of: url.path), let to = pins.firstIndex(of: other.path), from != to else { return }
        pins.remove(at: from)
        pins.insert(url.path, at: to)
        AppSettings.dockPins = pins
    }

    // MARK: files dropped on an item

    /// What a drop of `urls` on `item` (nil: the glass) would do; nil when nothing. The answer is
    /// one of `allowed`, what the drag's source offers: AppKit refuses a drop with any other.
    func dropKind(_ urls: [URL], on item: DockItem?, allowed: NSDragOperation) -> NSDragOperation? {
        guard !urls.isEmpty else { return nil }
        func first(_ kinds: [NSDragOperation]) -> NSDragOperation? { kinds.first { allowed.contains($0) } }
        // opening a file or keeping an app leaves it where it is, so that is never called a move:
        // a source may remove what it is told has moved
        let inPlace: [NSDragOperation] = [.link, .copy, .generic]
        switch item?.kind {
        case .trash: return first([.move, .delete])
        case .app: return first(inPlace)
        default: return urls.allSatisfy { $0.pathExtension.lowercased() == "app" } ? first(inPlace) : nil
        }
    }

    /// Moves `urls` to the Trash. What went there can be undone, also when the rest could not go;
    /// what could not is said and stays where it is. (`move` and `tell`: the self-test's own.)
    func moveToTrash(_ urls: [URL],
                     move: @escaping @Sendable ([URL]) -> (moved: [(from: URL, to: URL)], noTrash: [URL], error: Error?) = { FileOps.trashKeepingNoTrash($0) },
                     tell: @escaping @MainActor ([String]) -> Void = Dock.tellNotTrashed) {
        Task.detached(priority: .userInitiated) {
            let r = move(urls)
            await MainActor.run {
                if !r.moved.isEmpty { FileUndo.shared.record(.moves(r.moved), title: String(localized: "Move to Trash")) }
                self.trash.look()
                var why: [String] = []
                if let e = r.error { why.append(e.localizedDescription) }
                if !r.noTrash.isEmpty { why.append(TrashBin.noTrashText(r.noTrash)) }
                if !why.isEmpty { tell(why) }
            }
        }
    }

    /// A message of its own: the Dock is often used with no window of rustyfiles open.
    private static func tellNotTrashed(_ why: [String]) {
        why.forEach { Log.write("the Dock's Trash: " + $0) }
        // (from the run loop, never from inside a block of the main queue: see ConflictDialog)
        RunLoop.main.perform(inModes: [.common]) {
            MainActor.assumeIsolated {
                let a = NSAlert()
                a.alertStyle = .warning
                a.messageText = String(localized: "Move to Trash")
                a.informativeText = why.joined(separator: "\n")
                NSApp.activate()
                a.runModal()
            }
        }
    }

    func dropped(_ urls: [URL], on item: DockItem?, allowed: NSDragOperation) -> Bool {
        guard dropKind(urls, on: item, allowed: allowed) != nil else { return false }
        switch item?.kind {
        case .trash:
            moveToTrash(urls)
        case .app(let app):
            Self.open(app, files: urls)
        default:
            for u in urls { keep(u) }
        }
        return true
    }

    // MARK: the menus

    func menu(for item: DockItem?) -> NSMenu {
        let b = MenuBuilder()
        switch item?.kind {
        case .app(let url):
            let app = runningApp(url)
            b.add(app == nil ? String(localized: "Open") : String(localized: "Show"), "square-arrow-out-up-right") { Dock.open(url) }
            b.add(String(localized: "Show in rustyfiles"), "folder-search") {
                NSApp.activate()
                AppDelegate.shared.openWindow(at: url.deletingLastPathComponent(), selecting: url.lastPathComponent)
            }
            b.separator()
            b.add(String(localized: "Keep in Dock"), "pin", checked: item?.pinned == true) { [weak self] in
                if item?.pinned == true { self?.remove(url) } else { self?.keep(url) }
            }
            if let app {
                b.separator()
                b.add(String(localized: "Hide"), "eye-off") { app.hide() }
                b.add(String(localized: "Quit"), "x") { app.terminate() }
            }
        case .home:
            b.add(String(localized: "New Window"), "plus") { [weak self] in self?.openHome(newWindow: true) }
            b.separator()
            b.add(String(localized: "Dock Settings…"), "settings") { [weak self] in self?.openDockSettings() }
        case .downloads:
            b.add(String(localized: "Open"), "square-arrow-out-up-right") { [weak self] in self?.clicked(DockItem(kind: .downloads)) }
        case .trash:
            b.add(String(localized: "Open"), "square-arrow-out-up-right") { [weak self] in self?.clicked(DockItem(kind: .trash)) }
            b.add(String(localized: "Empty Trash…"), "trash", enabled: !trash.knownEmpty) {
                NSApp.activate()
                TrashBin.empty(window: nil, then: { Dock.shared.trash.look() })
            }
        case .separator, nil:
            b.add(String(localized: "Hide automatically"), "arrow-down-to-line", checked: AppSettings.dockAutoHide) { AppSettings.dockAutoHide.toggle() }
            b.add(String(localized: "Dock Settings…"), "settings") { [weak self] in self?.openDockSettings() }
        }
        return b.done()
    }

    /// RF_DEMO_DOCK (development): a number holds the pointer over that item, to look at the
    /// magnification; "edge" is the pointer touching the edge a hidden Dock is under.
    func demo(_ what: String) {
        guard let view = panels.first?.dockView else { return }
        if let index = Int(what) { view.demoHover(index) } else { view.demoTouchEdge() }
    }
}

// MARK: - Settings › Dock

/// Opening at login, for the Dock: it is there from the start of the day, as the file manager is
/// (DefaultFileManager.claim). What the user chose in Advanced or in System Settings comes first.
@MainActor
enum DockLogin {
    /// The Dock asked for opening at login, so it may take that back.
    nonisolated static let ownKey = "dockAddedLoginItem"
    /// The user switched it in Advanced, on or off, or took away what the Dock had asked for: the
    /// Dock leaves it alone from then on.
    nonisolated static let handKey = "loginItemSetByHand"

    static func setByHand(_ defaults: UserDefaults = .standard) {
        defaults.set(true, forKey: handKey)
        defaults.removeObject(forKey: ownKey)
    }

    /// The Dock was switched on or off. What System Settings says is read only then, so an item
    /// switched off and on again there in between looks untouched. (Everything is given, so that
    /// the self-test never touches the real login items.)
    static func follow(_ on: Bool, status: SMAppService.Status, isFileManager: Bool, defaults: UserDefaults,
                       register: () throws -> Void, unregister: () throws -> Void) throws {
        guard !defaults.bool(forKey: handKey) else { return }
        // the Dock asked for it and it is off or gone: the user did that in System Settings
        if defaults.bool(forKey: ownKey), status != .enabled { return setByHand(defaults) }
        if on {
            // (`requiresApproval`: switched off in System Settings)
            guard status != .enabled, status != .requiresApproval else { return }
            try register()
            defaults.set(true, forKey: ownKey)
        } else if defaults.bool(forKey: ownKey) {
            // the default file manager still needs it
            if !isFileManager { try unregister() }
            // only now: after an error the next switching off tries again
            defaults.removeObject(forKey: ownKey)
        }
    }

    /// A development copy (RF_NOFERRY) does not sign itself up.
    static func follow(_ on: Bool) {
        guard ProcessInfo.processInfo.environment["RF_NOFERRY"] == nil else { return }
        let login = SMAppService.mainApp
        do {
            try follow(on, status: login.status, isFileManager: DefaultFileManager.isDefault, defaults: .standard,
                       register: { try login.register() }, unregister: { try login.unregister() })
        } catch { Log.write("the Dock's opening at login was not changed: \(error.localizedDescription)") }
    }
}

extension SettingsContent {
    static func dockRows() -> [SettingsRow] {
        var rows: [SettingsRow] = [
            .card(
                title: String(localized: "rustyfiles Dock"),
                detail: String(localized: "A Dock of rustyfiles’ own: the apps you keep and the ones running, Downloads and the Trash. Mission Control, Spaces and the app switcher stay macOS’s. While it is on, rustyfiles keeps running when you close its last window. Turning it on also opens rustyfiles when you log in, unless you changed that in Advanced."),
                icon: "panel-bottom",
                control: .toggle(get: { AppSettings.dockEnabled }, set: { on in
                    AppSettings.dockEnabled = on
                    DockLogin.follow(on)
                })),
        ]
        guard AppSettings.dockEnabled else { return rows }
        rows += [
            .card(
                title: String(localized: "Hide the macOS Dock"),
                detail: String(localized: "Keeps the macOS Dock out of sight while this Dock is on. It comes back when you turn this off or quit rustyfiles. If rustyfiles crashes or is force quit, open it and quit it again to get the macOS Dock back."),
                icon: "eye-off",
                control: .toggle(get: { AppSettings.dockHidesSystemDock }, set: { AppSettings.dockHidesSystemDock = $0 })),
            .card(
                title: String(localized: "Position on screen"), detail: nil, icon: "panel-bottom",
                control: .choice(
                    options: [("bottom", String(localized: "Bottom")), ("left", String(localized: "Left")), ("right", String(localized: "Right"))],
                    get: { AppSettings.dockEdge.rawValue },
                    set: { AppSettings.dockEdge = AppSettings.DockEdge(rawValue: $0) ?? .bottom })),
            .card(
                title: String(localized: "Dock size"), detail: nil, icon: "zoom-in",
                control: .choice(
                    options: [
                        ("small", String(localized: "Small")), ("medium", String(localized: "Medium")), ("large", String(localized: "Large")),
                        ("xlarge", String(localized: "Extra large")),
                    ],
                    get: { AppSettings.dockSize.rawValue },
                    set: { AppSettings.dockSize = AppSettings.DockSize(rawValue: $0) ?? .medium })),
            .card(
                title: String(localized: "Icon magnification"),
                detail: String(localized: "The icons grow under the pointer."),
                icon: "mouse-pointer-click",
                control: .choice(
                    options: [("off", String(localized: "Off")), ("subtle", String(localized: "Subtle")), ("full", String(localized: "Full"))],
                    get: { AppSettings.dockMagnify.rawValue },
                    set: { AppSettings.dockMagnify = AppSettings.DockMagnify(rawValue: $0) ?? .full })),
            .card(
                title: String(localized: "Hide automatically"),
                detail: String(localized: "The Dock slides under the screen’s edge and comes back when the pointer touches the edge."),
                icon: "arrow-down-to-line",
                control: .toggle(get: { AppSettings.dockAutoHide }, set: { AppSettings.dockAutoHide = $0 })),
            .card(
                title: String(localized: "Show the Dock on every display"), detail: nil, icon: "monitor",
                control: .toggle(get: { AppSettings.dockEveryScreen }, set: { AppSettings.dockEveryScreen = $0 })),
            .section(String(localized: "What the Dock shows")),
            .card(
                title: String(localized: "rustyfiles Home"),
                detail: String(localized: "The first icon opens rustyfiles at Home."),
                icon: "house",
                control: .toggle(get: { AppSettings.dockShowsHome }, set: { AppSettings.dockShowsHome = $0 })),
            .card(
                title: String(localized: "Running apps"),
                detail: String(localized: "Apps that are open but not kept in the Dock, after the kept ones."),
                icon: "app-window",
                control: .toggle(get: { AppSettings.dockShowsRunning }, set: { AppSettings.dockShowsRunning = $0 })),
            .card(
                title: String(localized: "Finder among the running apps"), detail: nil, icon: "folder",
                control: .toggle(get: { AppSettings.dockShowsFinder }, set: { AppSettings.dockShowsFinder = $0 })),
            .card(
                title: String(localized: "Downloads"), detail: nil, icon: "download",
                control: .toggle(get: { AppSettings.dockShowsDownloads }, set: { AppSettings.dockShowsDownloads = $0 })),
            .card(
                title: String(localized: "Trash"), detail: nil, icon: "trash",
                control: .toggle(get: { AppSettings.dockShowsTrash }, set: { AppSettings.dockShowsTrash = $0 })),
            .section(String(localized: "Apps")),
            .card(
                title: String(localized: "A click on the app in front hides it"), detail: nil, icon: "eye-off",
                control: .toggle(get: { AppSettings.dockClickHides }, set: { AppSettings.dockClickHides = $0 })),
            .card(
                title: String(localized: "Kept apps"),
                detail: String(localized: "Right-click an app in the Dock to keep or remove it, or drag a kept app to move it. To add an app, drop it on Home, Downloads, a dividing line or an end of the Dock. If you drop it on another app, that app opens it. The button replaces the kept apps with the macOS Dock’s."),
                icon: "pin",
                control: .buttons([(String(localized: "Take from the macOS Dock"), { AppSettings.dockPins = SystemDock.keptApps() })])),
        ]
        return rows
    }
}
