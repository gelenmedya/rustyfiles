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

    /// The screen's edge the Dock is on.
    private let edge: AppSettings.DockEdge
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
        edge = AppSettings.dockEdge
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
        nameText.truncationMode = .end
        nameBubble.addSublayer(nameText)
        registerForDraggedTypes([.fileURL])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    // MARK: where things are

    private var vertical: Bool { edge != .bottom }

    /// The room along the edge the Dock is on.
    private var roomAlong: CGFloat { vertical ? visibleFrame.height : visibleFrame.width }

    /// The resting glass on the screen: centred along its edge, just inside the room the macOS
    /// Dock and the menu bar leave (so beside a macOS Dock that is still shown).
    private var island: NSRect {
        let along = rest.width * unit, across = L.height * unit
        switch edge {
        case .bottom: return NSRect(x: (visibleFrame.midX - along / 2).rounded(), y: visibleFrame.minY + L.marginBottom, width: along, height: across)
        case .left: return NSRect(x: visibleFrame.minX + L.marginBottom, y: (visibleFrame.midY - along / 2).rounded(), width: across, height: along)
        case .right: return NSRect(x: visibleFrame.maxX - L.marginBottom - across, y: (visibleFrame.midY - along / 2).rounded(), width: across, height: along)
        }
    }

    /// The window at rest: the glass, and the gap between it and where the room ends.
    private var restFrame: NSRect {
        let i = island
        switch edge {
        case .bottom: return NSRect(x: i.minX, y: visibleFrame.minY, width: i.width, height: i.maxY - visibleFrame.minY)
        case .left: return NSRect(x: visibleFrame.minX, y: i.minY, width: i.maxX - visibleFrame.minX, height: i.height)
        case .right: return NSRect(x: i.minX, y: i.minY, width: visibleFrame.maxX - i.minX, height: i.height)
        }
    }

    /// The widest a name is drawn; beside a Dock at a side the window keeps this much room for it.
    private static let nameRoom: CGFloat = 240

    /// How far a grown icon stands out of the glass, and the name beyond it: above a Dock at the
    /// bottom, beside one at a side.
    private var headroom: CGFloat {
        max(L.baseline + L.iconRest * AppSettings.dockMagnify.peak - L.height, 0) * unit + (vertical ? Self.nameRoom + 16 : 40)
    }

    /// The window while the pointer is on the Dock: room for the glass to widen, the icons to
    /// grow and the name to stand beyond them.
    private var expandedFrame: NSRect {
        let r = restFrame
        // along the edge: the glass widening and, at the bottom, a name wider than its icon
        let side = L.sideReserve * unit + (vertical ? 8 : 60)
        switch edge {
        case .bottom:
            let x = max(r.minX - side, screenFrame.minX)
            return NSRect(x: x, y: r.minY, width: min(r.maxX + side, screenFrame.maxX) - x, height: r.height + headroom)
        case .left, .right:
            let y = max(r.minY - side, screenFrame.minY)
            return NSRect(x: edge == .left ? r.minX : r.minX - headroom, y: y, width: r.width + headroom, height: min(r.maxY + side, screenFrame.maxY) - y)
        }
    }

    /// The window while the Dock is hidden: a strip on the screen's edge the pointer can touch.
    private var stripFrame: NSRect {
        let r = restFrame
        switch edge {
        case .bottom: return NSRect(x: r.minX, y: screenFrame.minY, width: r.width, height: 3)
        case .left: return NSRect(x: screenFrame.minX, y: r.minY, width: 3, height: r.height)
        case .right: return NSRect(x: screenFrame.maxX - 3, y: r.minY, width: 3, height: r.height)
        }
    }

    /// Where everything drawn is while the Dock is under its edge.
    private var hiddenOffset: NSPoint {
        let r = restFrame
        switch edge {
        case .bottom: return NSPoint(x: 0, y: -r.height)
        case .left: return NSPoint(x: -r.width, y: 0)
        case .right: return NSPoint(x: r.width, y: 0)
        }
    }

    /// The resting glass's bottom left corner in this view.
    private var origin: NSPoint {
        let i = island, w = window?.frame ?? restFrame
        return NSPoint(x: i.minX - w.minX, y: i.minY - w.minY)
    }

    /// A piece of the Dock in this view, given the way the arithmetic has it: `along` the row
    /// from the resting glass's first end (the left one; the top one of a Dock at a side) and
    /// `across` it from the glass's edge nearest the screen's edge.
    private func piece(along: CGFloat, across: CGFloat, length: CGFloat, thickness: CGFloat) -> NSRect {
        let o = origin, i = island.size
        switch edge {
        case .bottom: return NSRect(x: o.x + along, y: o.y + across, width: length, height: thickness)
        case .left: return NSRect(x: o.x + across, y: o.y + i.height - along - length, width: thickness, height: length)
        case .right: return NSRect(x: o.x + i.width - across - thickness, y: o.y + i.height - along - length, width: thickness, height: length)
        }
    }

    /// A point of this view the same way: how far along the row and across it, in points.
    private func place(_ p: NSPoint) -> (along: CGFloat, across: CGFloat) {
        let o = origin, i = island.size
        switch edge {
        case .bottom: return (p.x - o.x, p.y - o.y)
        case .left: return (o.y + i.height - p.y, p.x - o.x)
        case .right: return (o.y + i.height - p.y, o.x + i.width - p.x)
        }
    }

    private var maxWidth: CGFloat { min(rest.width + 2 * L.sideReserve, (roomAlong - 2 * L.marginSide) / unit) }

    private var current: DockFrame {
        L.frame(slots, rest: rest, pointerX: pointerX, presence: presence, peak: AppSettings.dockMagnify.peak, maxWidth: maxWidth)
    }

    // MARK: building

    /// The items changed, or a setting did: everything is laid out and drawn again.
    func reload(_ new: [DockItem]) {
        items = new
        unit = AppSettings.dockSize.factor
        slots = items.map { $0.kind == .separator ? .separator : .icon }
        rest = L.rest(slots, maxWidth: (roomAlong - 2 * L.marginSide) / unit)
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
                    let bounce = CAKeyframeAnimation(keyPath: vertical ? "transform.translation.x" : "transform.translation.y")
                    bounce.values = [0, (edge == .right ? -16 : 16) * unit, 0]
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
        let f = current
        if visibility == .shown { holder.frame = bounds }
        glass.frame = piece(along: f.left * unit, across: 0, length: f.width * unit, thickness: L.height * unit)
        icons.frame = holder.bounds
        var hovered: Int?
        for (i, span) in f.spans.enumerated() where i < iconLayers.count {
            let a = span.x * unit, w = span.width * unit
            if slots[i] == .separator {
                iconLayers[i].frame = piece(along: a, across: L.baseline * unit, length: max(w, 1), thickness: L.iconRest * unit)
                continue
            }
            iconLayers[i].frame = piece(along: a, across: L.baseline * unit, length: w, thickness: w)
            iconLayers[i].opacity = pressed == i && !reordering ? 0.55 : 1
            if let mark = markLayers[i] {
                // a dot between a running app and the screen's edge, a wider one for the app in front
                let h = 4 * unit, mw = (items[i].front ? 14 : 4) * unit
                mark.frame = piece(along: a + (w - mw) / 2, across: (L.baseline * unit - h) / 2, length: mw, thickness: h)
                mark.cornerRadius = h / 2
            }
            let centre = rest.spans[i].x + rest.spans[i].width / 2
            if inside, abs(pointerX - centre) <= (rest.spans[i].width + L.gap) / 2 { hovered = i }
        }
        showName(hovered, in: f)
        CATransaction.commit()
    }

    /// The name of the item under the pointer: above its icon, or beside it for a Dock at a side.
    private func showName(_ index: Int?, in f: DockFrame) {
        guard let i = index, expanded, !reordering, !items[i].title.isEmpty else {
            nameBubble.isHidden = true
            return
        }
        let text = items[i].title
        let measured = (text as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: 12, weight: .medium)]).width.rounded(.up) + 20
        let width = min(measured, Self.nameRoom)
        let span = f.spans[i]
        let icon = piece(along: span.x * unit, across: L.baseline * unit, length: span.width * unit, thickness: span.width * unit)
        let at: NSPoint
        switch edge {
        case .bottom: at = NSPoint(x: min(max(icon.midX - width / 2, 2), bounds.width - width - 2), y: icon.maxY + 8)
        case .left: at = NSPoint(x: icon.maxX + 8, y: icon.midY - 12)
        case .right: at = NSPoint(x: icon.minX - 8 - width, y: icon.midY - 12)
        }
        nameBubble.frame = NSRect(x: at.x.rounded(), y: at.y.rounded(), width: width, height: 24)
        nameText.string = text
        nameText.frame = NSRect(x: 6, y: 4, width: width - 12, height: 16)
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
        let f = current
        // from the screen's edge to as far as the biggest icon stands out of the glass
        let reach = max(L.height, L.baseline + L.iconRest * AppSettings.dockMagnify.peak) * unit
        let at = place(p)
        let onDock = at.along >= f.left * unit && at.along <= (f.left + f.width) * unit && at.across >= -L.marginBottom - 1 && at.across <= reach
        let now = onDock || reordering || (dropping && bounds.contains(p))
        if now {
            hideWork?.cancel()
            if !expanded {
                setExpanded(true)
                p = point()
            }
            pointerX = place(p).along / unit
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
                holder.animator().setFrameOrigin(hiddenOffset)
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
            holder.frame = NSRect(origin: hiddenOffset, size: restFrame.size)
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
        let f = current, at = place(p)
        guard at.across >= -L.marginBottom - 1 else { return nil }
        for (i, span) in f.spans.enumerated() where slots[i] == .icon {
            let from = (span.x - L.gap / 2) * unit, to = (span.x + span.width + L.gap / 2) * unit
            if at.along >= from, at.along < to, at.across <= max(L.height, L.baseline + span.width) * unit { return i }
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
        if !reordering, abs(place(p).along - place(pressPoint).along) < 6 { return }
        reordering = true
        let x = place(p).along / unit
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
