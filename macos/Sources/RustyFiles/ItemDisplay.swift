import AppKit
import UniformTypeIdentifiers

/// What a row shows besides its name. Icons are the system's own (as the Windows app shows the
/// shell's icons); types, sizes and dates are worded as in the Windows app, sizes and dates by
/// rf-core itself. Nothing here touches the disk except a package's icon and a folder's own icon
/// (a look at its attributes), both cached per path.
@MainActor
final class ItemDisplay {
    private var iconByExt: [String: NSImage] = [:]
    /// Per path, so it is bounded: a window browsing many apps and bundles kept every icon it
    /// had ever drawn (issue 1791).
    private let packageIcons: NSCache<NSString, NSImage> = {
        let c = NSCache<NSString, NSImage>()
        c.countLimit = 500
        return c
    }()
    private lazy var folderIcon = NSWorkspace.shared.icon(for: .folder)
    /// Folders given an icon of their own in Finder, by path and change time: the icon, or NSNull
    /// for a plain folder (issue 2343).
    private let ownFolderIcons: NSCache<NSString, AnyObject> = {
        let c = NSCache<NSString, AnyObject>()
        c.countLimit = 5000
        return c
    }()
    /// A folder alias drawn as its folder with Finder's arrow badge, by the alias's path and
    /// change time, or NSNull when the alias does not resolve to a folder (issue 2344). The
    /// lookup comes first, so a file that is no folder alias pays it once per listing, not per
    /// cell draw.
    private let aliasFolderIcons: NSCache<NSString, AnyObject> = {
        let c = NSCache<NSString, AnyObject>()
        c.countLimit = 5000
        return c
    }()
    /// Whether a folder's items lie on a local disk: on a network share every folder's attributes
    /// would be a round trip, so there folders keep the plain icon.
    private var localParents: [String: Bool] = [:]

    /// Extension from the name (the core leaves it empty for folders, but a package's matters).
    private func ext(_ item: FileItem) -> String {
        item.isDir ? (item.name as NSString).pathExtension.lowercased() : item.ext
    }

    /// A folder that macOS treats as one file (an app, a bundle, a Photos library).
    /// The name as shown: without the extension when Files › Show file extensions is off
    /// (folders keep theirs).
    func name(_ item: FileItem) -> String {
        guard !AppSettings.showExtensions, !item.isDir || isPackage(item) else { return item.name }
        return name(original: item.name)
    }

    func name(original: String) -> String {
        guard !AppSettings.showExtensions else { return original }
        let stem = (original as NSString).deletingPathExtension
        return stem.isEmpty ? original : stem
    }

    private static var systemPackageByExtension: [String: Bool] = [:]

    static func isPackageDirectory(named name: String) -> Bool {
        isPackageDirectory(named: name, extraExtensions: AppSettings.packageExtensionSet)
    }

    static func isPackageDirectory(named name: String, extraExtensions: Set<String>) -> Bool {
        let ext = (name as NSString).pathExtension.lowercased()
        guard !ext.isEmpty else { return false }
        if extraExtensions.contains(ext) { return true }
        if let cached = systemPackageByExtension[ext] { return cached }
        let type = UTType(filenameExtension: ext)
        let isPackage = type.map { $0.conforms(to: .package) || $0.conforms(to: .application) || $0.conforms(to: .bundle) } ?? false
        systemPackageByExtension[ext] = isPackage
        return isPackage
    }

    func isPackage(_ item: FileItem) -> Bool {
        item.isDir && Self.isPackageDirectory(named: item.name)
    }

    func icon(_ item: FileItem, path: String) -> NSImage {
        if isPackage(item) {
            if let cached = packageIcons.object(forKey: path as NSString) { return cached }
            let image = NSWorkspace.shared.icon(forFile: path)
            packageIcons.setObject(image, forKey: path as NSString)
            return image
        }
        if item.isDir { return ownFolderIcon(item, path: path) ?? folderIcon }
        // a Finder alias of a folder is listed as a file, but Finder draws the folder it points
        // to with the alias arrow on it (issue 2344)
        if let aliased = aliasFolderIcon(item, path: path) { return aliased }
        if let cached = iconByExt[item.ext] { return cached }
        let type = item.ext.isEmpty ? UTType.data : (UTType(filenameExtension: item.ext) ?? .data)
        let image = NSWorkspace.shared.icon(for: type)
        iconByExt[item.ext] = image
        return image
    }

    /// A folder's own icon, as Finder shows it (issue 2343), or nil for a plain folder. Windows'
    /// list shows a folder's desktop.ini icon the same way.
    private func ownFolderIcon(_ item: FileItem, path: String) -> NSImage? {
        guard !path.isEmpty else { return nil }
        let key = "\(path)\u{0}\(item.modifiedMs)" as NSString
        if let hit = ownFolderIcons.object(forKey: key) { return hit as? NSImage }
        let parent = (path as NSString).deletingLastPathComponent
        let local = localParents[parent] ?? {
            let l = (try? URL(fileURLWithPath: parent).resourceValues(forKeys: [.volumeIsLocalKey]).volumeIsLocal) != false
            localParents[parent] = l
            return l
        }()
        let icon = local && Self.hasOwnIcon(path) ? NSWorkspace.shared.icon(forFile: path) : nil
        ownFolderIcons.setObject(icon ?? NSNull(), forKey: key)
        return icon
    }

    /// The icon of the folder a Finder alias points to, with Finder's alias arrow, or nil when
    /// the file is no alias of a folder (a file's alias included: those keep their own icon).
    /// Resolving an alias touches the disk, so the answer — nil included — is cached by the
    /// alias's path and change time, exactly as a folder's own icon is.
    private func aliasFolderIcon(_ item: FileItem, path: String) -> NSImage? {
        guard !path.isEmpty else { return nil }
        let key = "\(path)\u{0}\(item.modifiedMs)" as NSString
        if let hit = aliasFolderIcons.object(forKey: key) { return hit as? NSImage }
        // a symbolic link is not a Finder alias and keeps the icon it had
        let icon: NSImage? = item.link ? nil : FinderAlias.folder(URL(fileURLWithPath: path)).map { target in
            let base = Self.hasOwnIcon(target.path) ? NSWorkspace.shared.icon(forFile: target.path) : folderIcon
            // icon(forFile:) on the alias badges the generic page, not the folder, so the
            // arrow is taken from that image and drawn on the folder's own icon
            return Self.badged(base, arrowFrom: NSWorkspace.shared.icon(forFile: path))
        }
        aliasFolderIcons.setObject(icon ?? NSNull(), forKey: key)
        return icon
    }

    /// `base` with Finder's alias arrow in its bottom-left corner, copied from the system
    /// image that already carries the arrow, so the badge matches Finder's pixel for pixel.
    /// The arrow sits in a disc of about a quarter of the icon's width (measured on the
    /// system's own alias icon); clipping to that disc keeps the page behind it out.
    private static func badged(_ base: NSImage, arrowFrom system: NSImage) -> NSImage {
        let fractions = (x: 0.088, y: 0.020, d: 0.252)
        return NSImage(size: base.size, flipped: false) { rect in
            base.draw(in: rect, from: .zero, operation: .sourceOver, fraction: 1)
            let disc = NSRect(x: rect.minX + rect.width * fractions.x, y: rect.minY + rect.height * fractions.y,
                              width: rect.width * fractions.d, height: rect.height * fractions.d)
            let from = NSRect(x: system.size.width * fractions.x, y: system.size.height * fractions.y,
                              width: system.size.width * fractions.d, height: system.size.height * fractions.d)
            NSGraphicsContext.saveGraphicsState()
            NSBezierPath(ovalIn: disc).setClip()
            system.draw(in: disc, from: from, operation: .sourceOver, fraction: 1)
            NSGraphicsContext.restoreGraphicsState()
            return true
        }
    }

    /// Finder marks a folder with an icon of its own in its attributes: the custom-icon flag of
    /// its FinderInfo (Get Info, a picture pasted on the icon), or an icon attribute of its own
    /// (Customize Folder: a colour, a symbol or an emoji).
    nonisolated static func hasOwnIcon(_ path: String) -> Bool {
        var info = [UInt8](repeating: 0, count: 32)
        // finderFlags is big-endian at bytes 8-9; kHasCustomIcon is 0x0400
        if getxattr(path, "com.apple.FinderInfo", &info, 32, 0, XATTR_NOFOLLOW) == 32, info[8] & 0x04 != 0 { return true }
        let size = listxattr(path, nil, 0, XATTR_NOFOLLOW)
        guard size > 0 else { return false }
        var names = [CChar](repeating: 0, count: size)
        guard listxattr(path, &names, size, XATTR_NOFOLLOW) == size else { return false }
        return names.split(separator: 0).contains { String(decoding: $0.map { UInt8(bitPattern: $0) }, as: UTF8.self).hasPrefix("com.apple.icon.folder") }
    }

    /// The Type column, worded as on Windows (icons.rs `type_label_of`): "File folder",
    /// "PDF Document", "XLSX File". An app is "Application".
    func kind(_ item: FileItem) -> String {
        if isPackage(item) {
            return ext(item) == "app" ? String(localized: "Application") : String(localized: "\(ext(item).uppercased()) File")
        }
        if item.isDir { return String(localized: "File folder") }
        switch item.ext {
        case "": return String(localized: "File")
        case "txt": return String(localized: "Text Document")
        case "pdf": return String(localized: "PDF Document")
        case "zip": return String(localized: "Compressed (zipped) Folder")
        default: return String(localized: "\(item.ext.uppercased()) File")
        }
    }

    /// Files show their size; folders leave the cell empty (Windows offers "Calculate size" there).
    func size(_ item: FileItem) -> String {
        item.isDir ? "" : formatSize(bytes: item.size)
    }

    /// Recent times as rf-core words them ("5 min ago", "3 d ago"); older ones in the system's
    /// own short date and time, as the Windows app uses Windows' regional format.
    func date(_ ms: Int64) -> String { Self.date(ms, style: AppSettings.dateStyle) }

    /// `ms` as `style` writes it.
    static func date(_ ms: Int64, style: AppSettings.DateStyle) -> String {
        guard ms > 0 else { return "" }
        let date = Date(timeIntervalSince1970: Double(ms) / 1000)
        switch style {
        case .universal: return Self.universal.string(from: date)
        case .system: return Self.shortDate.string(from: date)
        case .app:
            let age = Date().timeIntervalSince(date)
            if age >= 0 && age < 7 * 86_400 { return formatDate(ms: ms) }
            return Self.shortDate.string(from: date)
        }
    }

    /// What `style` makes of a time five minutes ago and one a month ago, for Settings.
    static func example(_ style: AppSettings.DateStyle) -> String {
        let now = Date().timeIntervalSince1970
        let recent = Int64((now - 5 * 60) * 1000), old = Int64((now - 30 * 86_400) * 1000)
        let a = date(recent, style: style), b = date(old, style: style)
        return "\(a) · \(b)"
    }

    private static let universal: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd HH:mm"
        return f
    }()

    private static let shortDate: DateFormatter = {
        let f = DateFormatter()
        f.dateStyle = .short
        f.timeStyle = .short
        return f
    }()
}
