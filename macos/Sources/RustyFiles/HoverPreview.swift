import AVFoundation
import Accessibility
import AppKit
import ImageIO
import QuickLookThumbnailing

/// Settings › Files › Large preview on hover: resting the pointer on a picture or video in the grid shows
/// it large beside the pointer, videos (without sound) and animated pictures playing. While it is open the next tile shows at
/// once; a click, a key, scrolling or leaving the tiles closes it. Not for files that are only in the cloud.
@MainActor
final class HoverPreview {
    static let shared = HoverPreview()

    struct Media {
        let path: String
        let name: String
        let isVideo: Bool
        /// The tile's own picture, shown until the large one is there: a slow drive leaves no empty box.
        let picture: NSImage?
    }

    /// The largest side of the picture.
    static let side: CGFloat = 480
    private static let captionHeight: CGFloat = 26

    /// The tile the pointer is on. Kept when a click closes the preview, so it stays closed on that tile.
    private(set) var path: String?
    private(set) var player: AVQueuePlayer?
    private var looper: AVPlayerLooper?
    private var animation: Task<Void, Never>?
    private var timer: Timer?
    /// The tiles the pointer is in, and the look at where it is as long as it is there.
    weak var grid: TileCollectionView?
    private var watch: Timer?
    private var seen = NSPoint.zero
    var isOpen: Bool { panel.isVisible }
    private var opening: Task<Void, Never>?
    /// A file that is only in the cloud would be downloaded for its large picture. (The tests have none, and set this.)
    var onlineOnly: @Sendable (String) -> Bool = { FileListController.isOnlineOnly(URL(fileURLWithPath: $0).resolvingSymlinksInPath().path) }

    let picture = NSImageView()
    private let video = AVPlayerLayer()
    /// Over the picture, which shows until the video's first frame is there.
    private let screen = NSView()
    let caption = NSTextField(labelWithString: "")
    private let content = NSView()
    private(set) lazy var panel: NSPanel = {
        let p = NSPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        p.isReleasedWhenClosed = false
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hasShadow = true
        p.level = .floating
        p.hidesOnDeactivate = true
        p.collectionBehavior = [.transient, .ignoresCycle, .fullScreenAuxiliary]
        // clicks and the pointer go to the tiles under it
        p.ignoresMouseEvents = true
        content.wantsLayer = true
        content.layer?.cornerRadius = 12
        content.layer?.masksToBounds = true
        content.layer?.borderWidth = 1
        picture.imageScaling = .scaleProportionallyUpOrDown
        picture.unregisterDraggedTypes()
        video.videoGravity = .resizeAspect
        screen.layer = video
        screen.wantsLayer = true
        caption.alignment = .center
        caption.lineBreakMode = .byTruncatingMiddle
        content.addSubview(picture)
        content.addSubview(screen)
        content.addSubview(caption)
        p.contentView = content
        return p
    }()

    private init() {
        // (for as long as the program runs: there is one preview)
        NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .otherMouseDown, .scrollWheel, .keyDown, .magnify]) { event in
            MainActor.assumeIsolated { HoverPreview.shared.dismiss() }
            return event
        }
        NotificationCenter.default.addObserver(forName: NSWindow.didResignKeyNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { HoverPreview.shared.close() }
        }
    }

    /// The pointer is on `media` in the grid; nil: on none, between two tiles or on something else.
    func point(at media: Media?, delay: Double) {
        guard media?.path != path else { return }
        path = media?.path
        timer?.invalidate()
        opening?.cancel()
        guard let media else {
            // (the way from one tile to the next goes over the gap between them)
            if isOpen { after(0.2) { $0.close() } }
            return
        }
        if grid != nil, watch == nil {
            let w = Timer(timeInterval: 0.1, repeats: true) { _ in MainActor.assumeIsolated { HoverPreview.shared.look() } }
            RunLoop.main.add(w, forMode: .common)
            watch = w
        }
        if isOpen { return open(media) }
        after(delay) { if NSEvent.pressedMouseButtons == 0 { $0.open(media) } }
    }

    /// (looked at in the background: a drive may take its time to answer)
    private func open(_ media: Media) {
        opening = Task {
            let onlineOnly = onlineOnly
            let away = await Task.detached(priority: .userInitiated) { onlineOnly(media.path) }.value
            guard !Task.isCancelled else { return }
            if away { dismiss() } else { show(media) }
        }
    }

    /// Closed until the pointer goes to another tile.
    func dismiss() {
        timer?.invalidate()
        opening?.cancel()
        stopPlaying()
        if isOpen { panel.orderOut(nil) }
    }

    func close() {
        dismiss()
        watch?.invalidate()
        watch = nil
        path = nil
    }

    /// The tiles are not told of a pointer that passes over the preview: what lies under it is looked up.
    /// Only when it moved: tiles moved under a resting pointer by the wheel or a key open nothing.
    func look() {
        guard let grid else { return close() }
        let mouse = NSEvent.mouseLocation
        guard let window = grid.window, window.isKeyWindow,
            case let point = grid.convert(window.convertPoint(fromScreen: mouse), from: nil), grid.visibleRect.contains(point)
        else { return close() }
        guard mouse != seen, NSEvent.pressedMouseButtons == 0 else { return }
        seen = mouse
        grid.list?.hoverPreview(grid.indexPathForItem(at: point))
    }

    private func after(_ seconds: Double, _ then: @escaping @MainActor (HoverPreview) -> Void) {
        let t = Timer(timeInterval: seconds, repeats: false) { _ in MainActor.assumeIsolated { then(.shared) } }
        RunLoop.main.add(t, forMode: .common)
        timer = t
    }

    private func stopPlaying() {
        animation?.cancel()
        looper?.disableLooping()
        looper = nil
        player?.pause()
        player = nil
        video.player = nil
    }

    private func show(_ media: Media) {
        stopPlaying()
        let palette = Palette.of(NSApp.keyWindow?.contentView ?? content)
        content.layer?.backgroundColor = palette.cardBg.cgColor
        content.layer?.borderColor = palette.border.cgColor
        caption.font = Metrics.textXs
        caption.textColor = palette.textSecondary
        caption.stringValue = media.name
        let mouse = NSEvent.mouseLocation
        place(media.picture, at: mouse)
        panel.orderFrontRegardless()

        let url = URL(fileURLWithPath: media.path, isDirectory: false), scale = panel.backingScaleFactor
        let request = QLThumbnailGenerator.Request(
            fileAt: url, size: CGSize(width: Self.side, height: Self.side), scale: scale, representationTypes: .thumbnail)
        QLThumbnailGenerator.shared.generateBestRepresentation(for: request) { rep, _ in
            let cg = rep?.cgImage
            Task { @MainActor in
                let me = HoverPreview.shared
                guard me.isOpen, me.path == media.path else { return }
                if let cg { me.place(NSImage(cgImage: cg, size: NSSize(width: CGFloat(cg.width) / scale, height: CGFloat(cg.height) / scale)), at: mouse) }
                if !media.isVideo { me.animate(url, side: Self.side * scale) }
            }
        }
        guard media.isVideo else { return }
        let player = AVQueuePlayer()
        player.isMuted = true
        player.preventsDisplaySleepDuringVideoPlayback = false
        looper = AVPlayerLooper(player: player, templateItem: AVPlayerItem(url: url))
        self.player = player
        video.player = player
        player.play()
    }

    /// An animated GIF or WebP plays over and over, unless the Mac is set not to play them. Each picture is
    /// made in the background, at the size shown: a large one would hold up the window at every step.
    // ponytail: ImageIO makes a WebP's picture from all those before it, so a long and large one plays too
    // slowly (Full HD from about 10 pictures on); a decoder that goes from one to the next would not
    private func animate(_ url: URL, side: CGFloat) {
        animation?.cancel()
        guard AccessibilitySettings.animatedImagesEnabled else { return }
        animation = Task.detached(priority: .userInitiated) {
            guard let source = CGImageSourceCreateWithURL(url as CFURL, nil), case let count = CGImageSourceGetCount(source), count > 1 else { return }
            let options = [kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceThumbnailMaxPixelSize: side] as CFDictionary
            var i = 0, due = ContinuousClock.now
            while !Task.isCancelled, let time = Self.time(of: i, in: source),
                let next = autoreleasepool(invoking: { CGImageSourceCreateThumbnailAtIndex(source, i, options) }) {
                try? await Task.sleep(until: due)
                await MainActor.run {
                    if !Task.isCancelled { HoverPreview.shared.picture.image = NSImage(cgImage: next, size: .zero) }
                }
                due = max(due, .now) + .seconds(time)
                i = (i + 1) % count
            }
        }
    }

    /// How long picture `i` shows; nil: the file is no animation (the pages of a TIFF, the sizes of an icon).
    nonisolated private static func time(of i: Int, in source: CGImageSource) -> Double? {
        let formats = (CGImageSourceCopyPropertiesAtIndex(source, i, nil) as? [CFString: Any])?.values
        // (GIF and WebP name it the same)
        guard let time = formats?.lazy.compactMap({ ($0 as? [CFString: Any])?[kCGImagePropertyGIFUnclampedDelayTime] as? Double }).first else { return nil }
        // as browsers do: files that say nothing, or "as fast as you can", are meant to be seen
        return time > 0.01 ? time : 0.1
    }

    /// The picture in its own proportions, the panel beside the pointer.
    private func place(_ image: NSImage?, at mouse: NSPoint) {
        let room = (NSScreen.screens.first { $0.frame.contains(mouse) } ?? NSScreen.main)?.visibleFrame ?? .zero
        let most = min(Self.side, room.height * 0.6, room.width * 0.45)
        let of = image?.size ?? NSSize(width: 1, height: 1)
        let k = most / max(of.width, of.height, 1)
        // (a very long or tall picture still leaves room for the name)
        let size = NSSize(width: max(of.width * k, 160).rounded(), height: max(of.height * k, 60).rounded())
        picture.image = image
        let frame = Self.frame(size: NSSize(width: size.width, height: size.height + Self.captionHeight), beside: mouse, in: room)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        panel.setFrame(frame, display: true)
        picture.frame = NSRect(x: 0, y: Self.captionHeight, width: size.width, height: size.height)
        screen.frame = picture.frame
        caption.frame = NSRect(x: 10, y: 5, width: size.width - 20, height: 16)
        CATransaction.commit()
        panel.invalidateShadow()
    }

    /// 14 from the pointer at its right, or at its left where the screen ends, and never off the screen.
    static func frame(size: NSSize, beside mouse: NSPoint, in screen: NSRect) -> NSRect {
        var x = mouse.x + 14
        if x + size.width > screen.maxX { x = max(mouse.x - 14 - size.width, screen.minX) }
        let y = min(max(mouse.y - size.height / 2, screen.minY), screen.maxY - size.height)
        return NSRect(x: x, y: y, width: size.width, height: size.height)
    }
}
