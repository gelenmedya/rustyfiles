import AppKit
import ImageIO
import Metal
import QuartzCore

@_silgen_name("rf_sequence_read")
private func rf_sequence_read(_ path: UnsafePointer<CChar>, _ side: UInt32, _ out: UnsafeMutableRawPointer, _ cap: Int) -> UInt64

/// Reads a sequence's frames ahead of the one on show, on threads of its own, into a fixed number of buffers. (What the files take while
/// they are read has a limit too, one for the whole app: `WORK` in crates/rf-mac/src/sequence.rs.)
final class FilmReader: @unchecked Sendable {
    /// The pictures that wait, all together, and how many at most.
    static let queueBytes = 192 << 20, mostSlots = 24

    let paths: [String], side: Int, atOnce: Int
    /// A frame is ready (or known to be faulty). Called on a reading thread.
    var onReady: ((Int) -> Void)?
    private let lock = NSCondition()
    private var slots: [MTLBuffer] = []
    private var holds: [Int?] = [], inUse: [Int] = []
    private var ready: [Int: (slot: Int, w: Int, h: Int)] = [:]
    private var reading = Set<Int>(), faulty = Set<Int>()
    private var at: Int, ahead = 1, stopped = false

    init(paths: [String], at: Int, side: Int, atOnce: Int) {
        (self.paths, self.at, self.side, self.atOnce) = (paths, at, side, atOnce)
    }

    /// Reads the frame at `at` and makes the queue for pictures of its size. Off the main thread. False: it cannot be shown.
    func start(_ device: MTLDevice) -> Bool {
        let cap = side * side * 4
        guard let first = device.makeBuffer(length: cap, options: .storageModeShared) else { return false }
        let r = read(at, first)
        guard r.w > 0 else { return false }
        let size = r.w * r.h * 4
        let count = min(max(Self.queueBytes / size, 4), Self.mostSlots, paths.count + 1)
        slots = (0..<count).compactMap { _ in device.makeBuffer(length: size, options: .storageModeShared) }
        guard slots.count == count else { return false }
        memcpy(slots[0].contents(), first.contents(), size)
        holds = Array(repeating: nil, count: count)
        inUse = Array(repeating: 0, count: count)
        holds[0] = at
        ready[at] = (0, r.w, r.h)
        for _ in 0..<atOnce {
            let t = Thread { self.work() }
            t.qualityOfService = .userInitiated
            t.stackSize = 8 << 20
            t.start()
        }
        return true
    }

    private func read(_ i: Int, _ into: MTLBuffer) -> (w: Int, h: Int) {
        let r = rf_sequence_read(paths[i], UInt32(side), into.contents(), into.length)
        return (Int(r >> 32), Int(r & 0xffff_ffff))
    }

    private func isWanted(_ i: Int) -> Bool { (i - at + paths.count) % paths.count < ahead }

    /// The next frame to read and the buffer for it. With the lock held.
    private func job() -> (Int, Int)? {
        for k in 0..<min(ahead, paths.count) {
            let i = (at + k) % paths.count
            if paths[i].isEmpty || ready[i] != nil || reading.contains(i) || faulty.contains(i) { continue }
            guard let slot = holds.indices.first(where: { holds[$0] == nil })
                ?? holds.indices.first(where: { inUse[$0] == 0 && !reading.contains(holds[$0]!) && !isWanted(holds[$0]!) }) else { return nil }
            if let old = holds[slot] { ready[old] = nil }
            holds[slot] = i
            reading.insert(i)
            return (i, slot)
        }
        return nil
    }

    private func work() {
        lock.lock()
        defer { lock.unlock() }
        while !stopped {
            guard let (i, slot) = job() else { lock.wait(); continue }
            lock.unlock()
            let r = read(i, slots[slot])
            lock.lock()
            reading.remove(i)
            if r.w > 0 { ready[i] = (slot, r.w, r.h) } else { faulty.insert(i); holds[slot] = nil }
            lock.broadcast()
            lock.unlock()
            onReady?(i)
            lock.lock()
        }
    }

    /// The film is at `i`; `ahead`: read on from there, else only that frame.
    func go(to i: Int, ahead on: Bool) {
        lock.lock()
        // (one buffer is the picture on the screen, one the next in its place)
        let most = max(slots.count - 2, 1)
        // a frame that could not be read is tried again the next time around
        if i < at { faulty = [] }
        (at, ahead) = (i, on ? most : 1)
        lock.broadcast()
        lock.unlock()
    }

    enum State { case ready, waiting, none }
    func state(_ i: Int) -> State {
        lock.lock(); defer { lock.unlock() }
        return ready[i] != nil ? .ready : paths[i].isEmpty || faulty.contains(i) ? .none : .waiting
    }
    /// How many frames from the one it is at wait ready without a gap.
    var inHand: Int {
        lock.lock(); defer { lock.unlock() }
        var n = 0
        while n < min(ahead, paths.count), case let i = (at + n) % paths.count, ready[i] != nil || paths[i].isEmpty || faulty.contains(i) { n += 1 }
        return n
    }
    var most: Int { max(slots.count - 2, 1) }
    var bytes: Int { slots.reduce(0) { $0 + $1.length } }

    /// The picture of frame `i`; its buffer stays as it is until `done`.
    func take(_ i: Int) -> (buffer: MTLBuffer, w: Int, h: Int, done: @Sendable () -> Void)? {
        lock.lock(); defer { lock.unlock() }
        guard let r = ready[i] else { return nil }
        inUse[r.slot] += 1
        return (slots[r.slot], r.w, r.h, { self.lock.lock(); self.inUse[r.slot] -= 1; self.lock.broadcast(); self.lock.unlock() })
    }

    func stop() { lock.lock(); stopped = true; onReady = nil; lock.broadcast(); lock.unlock() }
}

/// Puts frames on the layer, on a queue of its own: the wait for a free drawable is never the window's.
final class FilmScreen: @unchecked Sendable {
    let layer = CAMetalLayer()
    let device: MTLDevice
    private let commands: MTLCommandQueue
    private let queue = DispatchQueue(label: "film", qos: .userInteractive)
    private let lock = NSLock()
    private var drawing = false
    /// Tests draw into this instead of the layer: with the screen asleep nothing takes the layer's pictures.
    var offscreen: MTLTexture?
    var onDrawn: ((Int, CFTimeInterval) -> Void)?

    init?() {
        guard let d = MTLCreateSystemDefaultDevice(), let c = d.makeCommandQueue() else { return nil }
        (device, commands) = (d, c)
        layer.device = d
        layer.pixelFormat = .bgra8Unorm
        layer.framebufferOnly = false
        layer.isOpaque = false
        layer.contentsGravity = .resizeAspect
        layer.colorspace = CGColorSpace(name: CGColorSpace.sRGB)
    }

    /// False: the one before is still being drawn, or the frame is not there.
    func show(_ i: Int, of reader: FilmReader) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard !drawing, let p = reader.take(i) else { return false }
        drawing = true
        queue.async { [self] in
            func end() { p.done(); lock.lock(); drawing = false; lock.unlock() }
            let size = CGSize(width: p.w, height: p.h)
            if offscreen == nil, layer.drawableSize != size { layer.drawableSize = size }
            let drawable = offscreen == nil ? layer.nextDrawable() : nil
            guard let to = offscreen ?? drawable?.texture, let b = commands.makeCommandBuffer(), let e = b.makeBlitCommandEncoder() else { return end() }
            e.copy(from: p.buffer, sourceOffset: 0, sourceBytesPerRow: p.w * 4, sourceBytesPerImage: p.w * p.h * 4,
                   sourceSize: MTLSize(width: p.w, height: p.h, depth: 1), to: to, destinationSlice: 0, destinationLevel: 0, destinationOrigin: MTLOrigin())
            e.endEncoding()
            if let drawable { b.present(drawable) }
            b.addCompletedHandler { [self] _ in end(); onDrawn?(i, CACurrentMediaTime()) }
            b.commit()
        }
        return true
    }
}

/// The film of the preview pane: the picture (this view) and its bar, which the pane puts under it.
/// Plays every frame in turn, round and round; where the frames do not come in time it runs slower rather than leave some out.
@MainActor
final class FilmView: NSView {
    static let fps = 24.0
    let film: FrameSequence
    let bar = FilmBar()
    let screen: FilmScreen
    private(set) var reader: FilmReader
    private(set) var at: Int
    private(set) var playing = false
    var fps = FilmView.fps
    /// When the next frame is due.
    private(set) var due: CFTimeInterval = 0
    private var unshown = false
    private var link: CADisplayLink?
    private var reshape: DispatchWorkItem?

    /// Looks for the film `url` is a frame of and reads that frame; `done` gets nil when there is none.
    static func make(_ url: URL, side: Int, done: @escaping @MainActor (FilmView?) -> Void) {
        DispatchQueue.global(qos: .userInitiated).async {
            guard let film = sequenceOf(path: url.path), let screen = FilmScreen() else { return DispatchQueue.main.async { MainActor.assumeIsolated { done(nil) } } }
            let reader = FilmReader(paths: film.paths, at: Int(film.at), side: side, atOnce: Int(film.atOnce))
            let ok = reader.start(screen.device)
            if let own = colours(of: url) { screen.layer.colorspace = own }
            DispatchQueue.main.async { MainActor.assumeIsolated { done(ok ? FilmView(film, reader, screen) : nil) } }
        }
    }

    /// The reader gives a PNG's or JPEG's numbers as they are in the file: the layer gets the file's own colour profile for them,
    /// so that they look as in Quick Look. OpenEXR comes as sRGB.
    nonisolated static func colours(of url: URL) -> CGColorSpace? {
        guard url.pathExtension.lowercased() != "exr", let s = CGImageSourceCreateWithURL(url as CFURL, nil),
              let c = CGImageSourceCreateImageAtIndex(s, 0, [kCGImageSourceShouldCache: false] as CFDictionary)?.colorSpace, c.model == .rgb else { return nil }
        return c
    }

    private init(_ film: FrameSequence, _ reader: FilmReader, _ screen: FilmScreen) {
        (self.film, self.reader, self.screen, at) = (film, reader, screen, Int(film.at))
        super.init(frame: .zero)
        layer = screen.layer
        wantsLayer = true
        bar.film = self
        hear(reader)
        draw(at)
        // somebody who stays at a picture may press play; walking through the files reads nothing ahead
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [weak self] in
            MainActor.assumeIsolated { if let self, !self.isHiddenOrHasHiddenAncestor { self.reader.go(to: self.at, ahead: true) } }
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    private func hear(_ r: FilmReader) {
        r.onReady = { [weak self, weak r] i in
            DispatchQueue.main.async { MainActor.assumeIsolated { if let self, self.reader === r, self.unshown, i == self.at { self.draw(i) } } }
        }
    }

    private func draw(_ i: Int) {
        unshown = !screen.show(i, of: reader)
        if unshown, reader.state(i) == .ready {
            // (the one before is still on its way to the screen)
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.01) { [weak self] in MainActor.assumeIsolated { if let self, self.unshown, self.at == i { self.draw(i) } } }
        } else if reader.state(i) == .none { unshown = false }
    }

    func toggle() { playing ? pause() : play() }

    func play() {
        guard !playing, film.paths.count > 1 else { return }
        playing = true
        due = 0
        reader.go(to: at, ahead: true)
        if window != nil, screen.offscreen == nil {
            link = displayLink(target: self, selector: #selector(refresh(_:)))
            link?.add(to: .main, forMode: .common)
        }
        bar.needsDisplay = true
    }

    func pause() {
        playing = false
        link?.invalidate()
        link = nil
        bar.needsDisplay = true
    }

    func go(to i: Int) {
        at = min(max(i, 0), film.paths.count - 1)
        due = 0
        reader.go(to: at, ahead: true)
        draw(at)
        bar.needsDisplay = true
    }

    @objc private func refresh(_ l: CADisplayLink) { tick(l.targetTimestamp) }

    /// One refresh of the screen: the next frame, when it is due and there.
    func tick(_ now: CFTimeInterval) {
        guard playing else { return }
        if due == 0 {
            // a few frames in hand before it starts
            guard reader.inHand >= min(8, reader.most) else { return }
            due = now
        }
        guard now >= due - 0.001 else { return }
        let next = (at + 1) % film.paths.count
        switch reader.state(next) {
        case .waiting: return
        case .ready: guard screen.show(next, of: reader) else { return }
        // missing or damaged: its number is shown, over the picture before it
        case .none: break
        }
        unshown = false
        at = next
        reader.go(to: next, ahead: true)
        due += 1 / fps
        if due < now { due = now + 1 / fps }
        bar.needsDisplay = true
    }

    /// The picture is drawn `side` pixels large: a film read much smaller is read anew.
    func fit(_ side: Int) {
        reshape?.cancel()
        guard side > reader.side else { return }
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                let r = FilmReader(paths: self.film.paths, at: self.at, side: side, atOnce: self.reader.atOnce), device = self.screen.device
                DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                    let ok = r.start(device)
                    DispatchQueue.main.async {
                        MainActor.assumeIsolated {
                            guard let self, ok, r.side > self.reader.side, !self.ended else { return r.stop() }
                            self.reader.stop()
                            self.reader = r
                            self.hear(r)
                            self.go(to: self.at)
                        }
                    }
                }
            }
        }
        reshape = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3, execute: work)
    }

    private var ended = false
    func end() {
        ended = true
        pause()
        reshape?.cancel()
        reader.stop()
        removeFromSuperview()
        bar.removeFromSuperview()
    }

    /// The reading threads hold the reader: only `stop` lets go of it.
    deinit { reader.stop() }

    /// Nobody sees it: it stops playing and reading ahead, and is still on its frame when it is shown again.
    override func viewDidHide() {
        super.viewDidHide()
        pause()
        reader.go(to: at, ahead: false)
    }

    override var acceptsFirstResponder: Bool { true }
    override var mouseDownCanMoveWindow: Bool { false }
    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        toggle()
    }
    override func keyDown(with event: NSEvent) {
        switch event.keyCode {
        case 49: toggle()
        case 123, 124: pause(); go(to: at + (event.keyCode == 124 ? 1 : -1))
        default: super.keyDown(with: event)
        }
    }
}

/// The strip under the picture, as the Windows app's in a narrow pane: play or pause, the frame's number, the line of time.
@MainActor
final class FilmBar: HoverView {
    static let height: CGFloat = 40
    weak var film: FilmView?
    private var resumes = false, dragging = false
    private var font: NSFont { NSFont.monospacedDigitSystemFont(ofSize: Metrics.textXs.pointSize, weight: .regular) }
    private var button: NSRect { NSRect(x: 0, y: 5, width: 30, height: 30) }
    private var number: NSRect {
        let widest = film.map { f in [f.film.numbers.first, f.film.numbers.last].compactMap { $0 }.map { Draw.textWidth($0, font: font) }.max() ?? 0 } ?? 0
        return NSRect(x: 38, y: 0, width: ceil(widest) + 2, height: bounds.height)
    }
    private var track: NSRect { NSRect(x: number.maxX + 14, y: 0, width: max(bounds.width - number.maxX - 14 - 8, 1), height: bounds.height) }

    override func draw(_ dirtyRect: NSRect) {
        guard let film else { return }
        let p = Palette.of(self)
        if hoverPoint.map(button.contains) == true, hovered { Draw.roundedRect(button, radius: Metrics.radiusSmall, fill: p.hover) }
        Draw.icon(film.playing ? "pause" : "play", in: button, size: 16, color: p.text)
        Draw.text(film.film.numbers[film.at], in: number, font: font, color: film.reader.state(film.at) == .none ? p.textTertiary : p.text, align: .right)
        let t = track, last = max(film.film.paths.count - 1, 1), x = t.minX + t.width * CGFloat(film.at) / CGFloat(last)
        Draw.roundedRect(NSRect(x: t.minX, y: t.midY - 2, width: t.width, height: 4), radius: 2, fill: p.divider)
        Draw.roundedRect(NSRect(x: t.minX, y: t.midY - 2, width: x - t.minX, height: 4), radius: 2, fill: p.accent)
        Draw.roundedRect(NSRect(x: x - 6, y: t.midY - 6, width: 12, height: 12), radius: 6, fill: p.text)
    }

    override var mouseDownCanMoveWindow: Bool { false }
    private func seek(_ event: NSEvent) {
        guard let film else { return }
        let x = (convert(event.locationInWindow, from: nil).x - track.minX) / track.width
        let i = Int((min(max(x, 0), 1) * CGFloat(film.film.paths.count - 1)).rounded())
        if i != film.at { film.go(to: i) }
    }
    override func mouseDown(with event: NSEvent) {
        guard let film else { return }
        window?.makeFirstResponder(film)
        let pt = convert(event.locationInWindow, from: nil)
        if pt.x < number.minX { return film.toggle() }
        guard pt.x >= track.minX - 8 else { return }
        (dragging, resumes) = (true, film.playing)
        film.pause()
        seek(event)
    }
    override func mouseDragged(with event: NSEvent) { if dragging { seek(event) } }
    override func mouseUp(with event: NSEvent) {
        if dragging, resumes { film?.play() }
        dragging = false
    }
}
