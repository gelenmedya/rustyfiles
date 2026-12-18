import AppKit
import QuartzCore

/// The Dock's window on one display: a panel that never becomes key and never activates
/// rustyfiles, above the other apps' windows on every Space. It is not shown over a full-screen
/// app, as the macOS Dock is not.
///
/// THE WINDOW IS ONLY AS BIG AS THE GLASS. macOS has no way for an app to keep a strip of the
/// screen for itself, so a window bigger than what is drawn would take the clicks meant for the
/// app under it. The room the growing icons and the name above them need is added while the
/// pointer is on the Dock and given back when it has left (`DockView.setExpanded`).
@MainActor
final class DockPanel: NSPanel {
    let dockView: DockView

    init(screen: NSScreen, items: [DockItem]) {
        dockView = DockView(screen: screen)
        super.init(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        isFloatingPanel = true
        // a panel hides itself when its app is not the active one; this one is for exactly then
        hidesOnDeactivate = false
        level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.dockWindow)))
        collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle]
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false
        isMovable = false
        isReleasedWhenClosed = false
        contentView = dockView
        dockView.reload(items)
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

@MainActor
final class DockView: NSView {
    private typealias L = DockLayout

    private enum Visibility { case shown, hiding, hidden }

    private let screenFrame: NSRect
    private let visibleFrame: NSRect
    /// The size setting: a dock unit in points.
    private var unit: CGFloat = 1
    private var items: [DockItem] = []
    private var slots: [DockLayout.Slot] = []
    private var rest = DockFrame(spans: [], left: 0, width: 2 * DockLayout.padding)

    /// Everything drawn, so that it can slide under the screen's edge as one.
    private let holder = NSView()
    private var glass = NSView()
    /// What the glass was made for (the material and the size): it is made again only when that changes.
    private var glassMade = ""
    private let icons = NSView()
    private var iconLayers: [CALayer] = []
    /// The pixels an icon is drawn with (`buildLayers`).
    private var iconSide = 0
    private var markLayers: [CALayer?] = []
    private let nameBubble = CALayer()
    private let nameText = CATextLayer()

    /// The pointer along the Dock, in units from the resting glass's left edge.
    private var pointerX: CGFloat = 0
    private var inside = false
    /// The bell's height, 0 to 1, and where it is going (magnify.rs `Presence`).
    private var presence: CGFloat = 0
    private var target: CGFloat = 0
    private var link: CADisplayLink?
    private var expanded = false
    private var visibility = Visibility.shown
    private var hideWork: DispatchWorkItem?

    private var pressed: Int?
    private var pressPoint = NSPoint.zero
    private var reordering = false
    private var dropping = false
    private var demo = false
    /// `tearDown` was called. A menu that was open, or an animation, can still end after that.
    private var gone = false
    var isAnimating: Bool { link != nil }

    init(screen: NSScreen) {
        screenFrame = screen.frame
        visibleFrame = screen.visibleFrame
        super.init(frame: .zero)
        wantsLayer = true
        holder.autoresizingMask = [.width, .height]
        addSubview(holder)
        icons.wantsLayer = true
        nameBubble.cornerRadius = 7
        nameBubble.backgroundColor = NSColor.black.withAlphaComponent(0.72).cgColor
        nameBubble.isHidden = true
        nameText.fontSize = 12
        nameText.font = NSFont.systemFont(ofSize: 12, weight: .medium)
        nameText.foregroundColor = NSColor.white.cgColor
        nameText.alignmentMode = .center
        nameBubble.addSublayer(nameText)
        registerForDraggedTypes([.fileURL])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    // MARK: where things are

    /// The resting glass on the screen: centred, just above the bottom of the room the macOS
    /// Dock and the menu bar leave (so above a macOS Dock that is still shown).
    private var island: NSRect {
        let w = rest.width * unit
        return NSRect(x: (visibleFrame.midX - w / 2).rounded(), y: visibleFrame.minY + L.marginBottom, width: w, height: L.height * unit)
    }

    /// The window at rest: the glass, and the gap under it down to where the room ends.
    private var restFrame: NSRect {
        let i = island
        return NSRect(x: i.minX, y: visibleFrame.minY, width: i.width, height: i.maxY - visibleFrame.minY)
    }

    /// How far a grown icon stands over the glass's top edge, and the name above it.
    private var headroom: CGFloat { max(L.baseline + L.iconRest * AppSettings.dockMagnify.peak - L.height, 0) * unit + 40 }

    /// The window while the pointer is on the Dock: room for the glass to widen, the icons to
    /// grow and the name to stand above them.
    private var expandedFrame: NSRect {
        let r = restFrame
        let side = L.sideReserve * unit + 60
        let x = max(r.minX - side, screenFrame.minX)
        return NSRect(x: x, y: r.minY, width: min(r.maxX + side, screenFrame.maxX) - x, height: r.height + headroom)
    }

    /// The window while the Dock is hidden: a strip on the screen's edge the pointer can touch.
    private var stripFrame: NSRect {
        let r = restFrame
        return NSRect(x: r.minX, y: screenFrame.minY, width: r.width, height: 3)
    }

    /// The resting glass's bottom left corner in this view.
    private var origin: NSPoint {
        let i = island, w = window?.frame ?? restFrame
        return NSPoint(x: i.minX - w.minX, y: i.minY - w.minY)
    }

    private var maxWidth: CGFloat { min(rest.width + 2 * L.sideReserve, (visibleFrame.width - 2 * L.marginSide) / unit) }

    private var current: DockFrame {
        L.frame(slots, rest: rest, pointerX: pointerX, presence: presence, peak: AppSettings.dockMagnify.peak, maxWidth: maxWidth)
    }

    // MARK: building

    /// The items changed, or a setting did: everything is laid out and drawn again.
    func reload(_ new: [DockItem]) {
        items = new
        unit = AppSettings.dockSize.factor
        slots = items.map { $0.kind == .separator ? .separator : .icon }
        rest = L.rest(slots, maxWidth: (visibleFrame.width - 2 * L.marginSide) / unit)
        if pressed.map({ $0 >= items.count }) == true { pressed = nil }

        // the items change with every app that comes to the front; the glass stays as it is then
        let made = "\(AppSettings.material.rawValue) \(unit)"
        if made != glassMade {
            glassMade = made
            glass.removeFromSuperview()
            glass = makeGlass()
            holder.subviews = [glass, icons]
        }
        buildLayers()
        placeWindow()
        layoutContents()
        if AppSettings.dockAutoHide { scheduleHide() } else if visibility != .shown { slide(hidden: false) }
    }

    private func makeGlass() -> NSView {
        let radius = min(L.radius, L.height / 2) * unit
        if AppSettings.isGlass {
            let g = NSGlassEffectView()
            g.cornerRadius = radius
            return g
        }
        let v = NSVisualEffectView()
        v.material = .popover
        v.state = .active
        v.wantsLayer = true
        v.layer?.cornerRadius = radius
        v.layer?.masksToBounds = true
        return v
    }

    private func buildLayers() {
        let root = icons.layer ?? CALayer()
        root.sublayers = nil
        iconLayers = []
        markLayers = []
        let scale = window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2
        // the biggest an icon is ever drawn, so a grown icon is sharp and the others are scaled down
        let side = Int((L.iconRest * unit * AppSettings.DockMagnify.full.peak * scale).rounded(.up))
        iconSide = side
        var ink = NSColor.labelColor.cgColor
        effectiveAppearance.performAsCurrentDrawingAppearance { ink = NSColor.labelColor.cgColor }
        for item in items {
            let layer = CALayer()
            if item.kind == .separator {
                layer.backgroundColor = ink.copy(alpha: 0.2)
                markLayers.append(nil)
            } else {
                layer.contents = Dock.shared.icon(item, side: side)
                layer.contentsGravity = .resizeAspect
                layer.minificationFilter = .trilinear
                if item.launching {
                    // a start from the Dock: the icon bounces until the app is there
                    let bounce = CAKeyframeAnimation(keyPath: "transform.translation.y")
                    bounce.values = [0, 16 * unit, 0]
                    bounce.keyTimes = [0, 0.5, 1]
                    bounce.timingFunctions = [CAMediaTimingFunction(name: .easeOut), CAMediaTimingFunction(name: .easeIn)]
                    bounce.duration = 0.7
                    bounce.repeatCount = .infinity
                    layer.add(bounce, forKey: "bounce")
                }
                if item.running {
                    let mark = CALayer()
                    mark.backgroundColor = ink.copy(alpha: item.front ? 0.85 : 0.55)
                    root.addSublayer(mark)
                    markLayers.append(mark)
                } else {
                    markLayers.append(nil)
                }
            }
            root.addSublayer(layer)
            iconLayers.append(layer)
        }
        nameText.contentsScale = scale
        root.addSublayer(nameBubble)
    }

    /// An icon has been read from the disk: only its picture changes, so nothing moves.
    func iconRead(_ key: String) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for (i, item) in items.enumerated() where item.iconKey == key && i < iconLayers.count {
            iconLayers[i].contents = Dock.shared.icon(item, side: iconSide)
        }
        CATransaction.commit()
    }

    override func viewDidChangeEffectiveAppearance() {
        buildLayers()
        layoutContents()
    }

    private func placeWindow() {
        guard let window else { return }
        switch visibility {
        case .shown, .hiding: window.setFrame(expanded ? expandedFrame : restFrame, display: false)
        case .hidden: window.setFrame(stripFrame, display: false)
        }
    }

    override func viewDidMoveToWindow() {
        placeWindow()
        layoutContents()
    }

    /// Puts the glass, the icons, the running marks and the name where this moment has them.
    private func layoutContents() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let f = current, o = origin
        if visibility == .shown { holder.frame = bounds }
        glass.frame = NSRect(x: o.x + f.left * unit, y: o.y, width: f.width * unit, height: L.height * unit)
        icons.frame = holder.bounds
        var hovered: Int?
        for (i, span) in f.spans.enumerated() where i < iconLayers.count {
            let x = o.x + span.x * unit, w = span.width * unit
            if slots[i] == .separator {
                iconLayers[i].frame = NSRect(x: x, y: o.y + L.baseline * unit, width: max(w, 1), height: L.iconRest * unit)
                continue
            }
            iconLayers[i].frame = NSRect(x: x, y: o.y + L.baseline * unit, width: w, height: w)
            iconLayers[i].opacity = pressed == i && !reordering ? 0.55 : 1
            if let mark = markLayers[i] {
                // a dot under a running app, a wider one under the app in front
                let h = 4 * unit, mw = (items[i].front ? 14 : 4) * unit
                mark.frame = NSRect(x: x + (w - mw) / 2, y: o.y + (L.baseline * unit - h) / 2, width: mw, height: h)
                mark.cornerRadius = h / 2
            }
            let centre = rest.spans[i].x + rest.spans[i].width / 2
            if inside, abs(pointerX - centre) <= (rest.spans[i].width + L.gap) / 2 { hovered = i }
        }
        showName(hovered, in: f, origin: o)
        CATransaction.commit()
    }

    /// The name of the item under the pointer, above its icon.
    private func showName(_ index: Int?, in f: DockFrame, origin o: NSPoint) {
        guard let i = index, expanded, !reordering, !items[i].title.isEmpty else {
            nameBubble.isHidden = true
            return
        }
        let text = items[i].title
        let width = (text as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: 12, weight: .medium)]).width.rounded(.up) + 20
        let span = f.spans[i]
        let top = o.y + (L.baseline + span.width) * unit
        let x = min(max(o.x + (span.x + span.width / 2) * unit - width / 2, 2), bounds.width - width - 2)
        nameBubble.frame = NSRect(x: x.rounded(), y: (top + 8).rounded(), width: width, height: 24)
        nameText.string = text
        nameText.frame = NSRect(x: 0, y: 4, width: width, height: 16)
        nameBubble.isHidden = false
    }

    // MARK: the pointer

    override func updateTrackingAreas() {
        for area in trackingAreas { removeTrackingArea(area) }
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .mouseMoved, .activeAlways, .inVisibleRect], owner: self))
    }

    override func mouseEntered(with event: NSEvent) { pointerChanged() }
    override func mouseMoved(with event: NSEvent) { pointerChanged() }
    override func mouseExited(with event: NSEvent) { pointerChanged() }

    /// Where the pointer is decides everything: over the glass (as wide as it is now) or over an
    /// icon grown out of it, the icons follow it; anywhere else the Dock is at rest.
    func pointerChanged(at given: NSPoint? = nil) {
        guard let window, !demo, !gone else { return }
        if visibility != .shown {
            // the pointer touched the screen's edge where the hidden Dock is
            if visibility == .hidden, given != nil || bounds.contains(convert(window.mouseLocationOutsideOfEventStream, from: nil)) { slide(hidden: false) }
            return
        }
        func point() -> NSPoint { given.map { convert($0, from: nil) } ?? convert(window.mouseLocationOutsideOfEventStream, from: nil) }
        var p = point()
        let f = current, o = origin
        let top = o.y + max(L.height, L.baseline + L.iconRest * AppSettings.dockMagnify.peak) * unit
        let hot = NSRect(x: o.x + f.left * unit, y: 0, width: f.width * unit, height: top)
        let now = hot.contains(p) || reordering || (dropping && bounds.contains(p))
        if now {
            hideWork?.cancel()
            if !expanded {
                setExpanded(true)
                p = point()
            }
            pointerX = (p.x - origin.x) / unit
            target = 1
        } else {
            target = 0
        }
        inside = now
        if presence == target {
            layoutContents()
            if !inside { settled() }
        } else {
            run()
        }
    }

    private func setExpanded(_ on: Bool) {
        guard expanded != on, visibility == .shown else { return }
        expanded = on
        placeWindow()
        layoutContents()
    }

    private func run() {
        guard !gone else { return }
        if link == nil {
            link = displayLink(target: self, selector: #selector(step(_:)))
            link?.add(to: .main, forMode: .common)
        }
        link?.isPaused = false
    }

    /// One frame of the bell coming in or going out. It follows its target from where it is, so
    /// a pointer that turns back in mid flight does not make the icons jump.
    @objc private func step(_ link: CADisplayLink) {
        let dt = max(link.targetTimestamp - link.timestamp, 1.0 / 240)
        presence += (target - presence) * CGFloat(1 - exp(-dt / 0.045))
        if abs(target - presence) < 0.002 {
            presence = target
            link.isPaused = true
        }
        layoutContents()
        if link.isPaused, !inside { settled() }
    }

    /// The pointer has left and the icons are back at rest: the window gives its room back, and
    /// a Dock that hides goes after a moment.
    private func settled() {
        guard presence == 0, !inside else { return }
        setExpanded(false)
        scheduleHide()
    }

    // MARK: hiding

    private func scheduleHide() {
        guard AppSettings.dockAutoHide, visibility == .shown, !inside, !demo, !gone else { return }
        hideWork?.cancel()
        let work = DispatchWorkItem { [weak self] in MainActor.assumeIsolated { self?.slide(hidden: true) } }
        hideWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.6, execute: work)
    }

    private func slide(hidden: Bool) {
        guard let window else { return }
        hideWork?.cancel()
        if hidden {
            guard visibility == .shown, !inside, AppSettings.dockAutoHide else { return }
            visibility = .hiding
            NSAnimationContext.runAnimationGroup({ c in
                c.duration = 0.2
                c.timingFunction = CAMediaTimingFunction(name: .easeIn)
                holder.animator().setFrameOrigin(NSPoint(x: 0, y: -restFrame.height))
            }, completionHandler: {
                MainActor.assumeIsolated {
                    guard self.visibility == .hiding else { return }
                    self.visibility = .hidden
                    window.setFrame(self.stripFrame, display: true)
                    // almost nothing, but something: a window that draws nothing gets no pointer
                    self.layer?.backgroundColor = NSColor.black.withAlphaComponent(0.05).cgColor
                }
            })
        } else {
            guard visibility != .shown else { return }
            visibility = .hiding
            layer?.backgroundColor = nil
            expanded = false
            window.setFrame(restFrame, display: false)
            holder.frame = NSRect(x: 0, y: -restFrame.height, width: restFrame.width, height: restFrame.height)
            layoutContents()
            NSAnimationContext.runAnimationGroup({ c in
                c.duration = 0.2
                c.timingFunction = CAMediaTimingFunction(name: .easeOut)
                holder.animator().setFrameOrigin(.zero)
            }, completionHandler: {
                MainActor.assumeIsolated {
                    self.visibility = .shown
                    self.pointerChanged()
                    if !self.inside { self.scheduleHide() }
                }
            })
        }
    }

    // MARK: clicks

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// The item at a point of this view: its icon, the room under it and half the gap beside it.
    private func index(at p: NSPoint) -> Int? {
        let f = current, o = origin
        for (i, span) in f.spans.enumerated() where slots[i] == .icon {
            let r = NSRect(x: o.x + (span.x - L.gap / 2) * unit, y: 0, width: (span.width + L.gap) * unit, height: o.y + max(L.height, L.baseline + span.width) * unit)
            if r.contains(p) { return i }
        }
        return nil
    }

    private func isKept(_ i: Int) -> URL? {
        guard items.indices.contains(i), items[i].pinned, case .app(let url) = items[i].kind else { return nil }
        return url
    }

    override func mouseDown(with event: NSEvent) {
        pressPoint = convert(event.locationInWindow, from: nil)
        pressed = index(at: pressPoint)
        reordering = false
        layoutContents()
    }

    /// A kept app dragged along the Dock takes the place of the kept app it is dragged over.
    override func mouseDragged(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        guard let i = pressed, let url = isKept(i) else { return }
        if !reordering, abs(p.x - pressPoint.x) < 6 { return }
        reordering = true
        let x = (p.x - origin.x) / unit
        if let j = rest.spans.indices.first(where: { x >= rest.spans[$0].x - L.gap / 2 && x < rest.spans[$0].x + rest.spans[$0].width + L.gap / 2 }),
            j != i, let other = isKept(j)
        {
            pressed = j
            Dock.shared.move(url, before: other)
        }
        pointerChanged(at: event.locationInWindow)
    }

    override func mouseUp(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        let was = pressed, moved = reordering
        pressed = nil
        reordering = false
        layoutContents()
        if !moved, let i = was, index(at: p) == i { Dock.shared.clicked(items[i]) }
        pointerChanged()
    }

    override func rightMouseDown(with event: NSEvent) {
        let item = index(at: convert(event.locationInWindow, from: nil)).map { items[$0] }
        NSMenu.popUpContextMenu(Dock.shared.menu(for: item), with: event, for: self)
        pointerChanged()
    }

    // MARK: files dragged over the Dock

    private func urls(_ info: NSDraggingInfo) -> [URL] {
        info.draggingPasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
    }

    private func dragOperation(_ info: NSDraggingInfo) -> NSDragOperation {
        dropping = true
        pointerChanged(at: info.draggingLocation)
        let item = index(at: convert(info.draggingLocation, from: nil)).map { items[$0] }
        return Dock.shared.dropKind(urls(info), on: item, allowed: info.draggingSourceOperationMask) ?? []
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation { dragOperation(sender) }
    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation { dragOperation(sender) }

    override func draggingExited(_ sender: NSDraggingInfo?) {
        dropping = false
        pointerChanged()
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let item = index(at: convert(sender.draggingLocation, from: nil)).map { items[$0] }
        dropping = false
        defer { pointerChanged() }
        return Dock.shared.dropped(urls(sender), on: item, allowed: sender.draggingSourceOperationMask)
    }

    /// The panel is going: nothing may call back into this view afterwards.
    func tearDown() {
        gone = true
        link?.invalidate()
        link = nil
        hideWork?.cancel()
    }

    // MARK: development

    func demoTouchEdge() { pointerChanged(at: .zero) }

    func demoHover(_ index: Int) {
        guard rest.spans.indices.contains(index) else { return }
        demo = true
        visibility = .shown
        inside = true
        expanded = true
        placeWindow()
        pointerX = rest.spans[index].x + rest.spans[index].width / 2
        presence = 1
        target = 1
        layoutContents()
    }
}
