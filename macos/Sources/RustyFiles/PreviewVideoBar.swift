import AppKit
import AVFoundation

/// The bar under a video in the preview pane while the file details are off (issue 9403): mute,
/// back 10 seconds, play or pause, forward 10 seconds, and the position with a slider.
@MainActor
final class PreviewVideoBar: NSGlassEffectView {
    private let mute = NSButton(), back = NSButton(), play = NSButton(), forward = NSButton()
    private let slider = ScrubSlider()
    private let position = NSTextField(labelWithString: "0:00")
    private let length = NSTextField(labelWithString: "0:00")
    private let stack = NSStackView()
    /// The video's length in seconds, set before its player.
    var duration = 0.0
    /// The player to work; nil: none, and the bar hides.
    var player: AVPlayer? {
        willSet { if let observer { player?.removeTimeObserver(observer) } }
        didSet {
            target = nil
            resumeAfterDrag = false
            isHidden = player == nil
            // (also called when playing starts or stops, and after a seek from elsewhere)
            observer = player?.addPeriodicTimeObserver(forInterval: CMTime(value: 1, timescale: 10), queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.refresh() }
            }
            refresh()
        }
    }
    private var observer: Any?
    /// The place the last seek goes to, until the player is there.
    private var target: Double?
    private var resumeAfterDrag = false

    override init(frame: NSRect) {
        super.init(frame: frame)
        cornerRadius = 14
        for (b, action) in [(mute, #selector(toggleMute)), (back, #selector(goBack)), (play, #selector(togglePlay)), (forward, #selector(goForward))] {
            b.isBordered = false
            b.imagePosition = .imageOnly
            b.contentTintColor = .labelColor
            b.target = self
            b.action = action
            b.widthAnchor.constraint(equalToConstant: 32).isActive = true
            b.heightAnchor.constraint(equalToConstant: 28).isActive = true
        }
        Self.set(back, "gobackward.10", String(localized: "Back 10 seconds"))
        Self.set(forward, "goforward.10", String(localized: "Forward 10 seconds"))
        for l in [position, length] {
            l.font = .monospacedDigitSystemFont(ofSize: 11, weight: .regular)
            l.textColor = .labelColor
            l.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        slider.controlSize = .small
        slider.target = self
        slider.action = #selector(scrub)
        slider.setAccessibilityLabel(String(localized: "Position"))
        slider.onDrag = { [weak self] in self?.dragChanged($0) }

        let time = NSStackView(views: [position, slider, length])
        time.spacing = 6
        let buttons = NSStackView(views: [mute, back, play, forward])
        buttons.spacing = 4
        stack.addView(time, in: .center)
        stack.addView(buttons, in: .center)
        stack.spacing = 4
        stack.edgeInsets = NSEdgeInsets(top: 6, left: 12, bottom: 6, right: 12)
        contentView = stack
        isHidden = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    deinit {
        if let observer { player?.removeTimeObserver(observer) }
    }

    override var mouseDownCanMoveWindow: Bool { false }

    /// A pane that goes away (another tab, a page, a closed window) doesn't play on unseen.
    override func viewDidHide() {
        super.viewDidHide()
        player?.pause()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil { player?.pause() }
    }

    // MARK: layout

    /// Where the picture and the bar go in a box: the picture as large as it is without the bar,
    /// and the bar right under it, or over its lower edge when there is no room under it. The bar
    /// is a little narrower than the picture, but keeps the width its buttons need.
    static func frames(in box: NSSize, video: NSSize) -> (video: NSRect, bar: NSRect) {
        let gap: CGFloat = 12
        let scale = video.width > 0 && video.height > 0 ? min(box.width / video.width, box.height / video.height) : 0
        let w = video.width * scale, h = video.height * scale
        let picture = NSRect(x: (box.width - w) / 2, y: (box.height - h) / 2, width: w, height: h)
        let barW = min(max(w - gap * 2, 180), max(box.width - gap * 2, 0))
        let barH: CGFloat = oneRow(barW) ? 44 : 66
        let fitsUnder = picture.maxY + gap + barH + gap <= box.height
        let y = fitsUnder ? picture.maxY + gap : max(picture.maxY - gap - barH, 0)
        return (picture, NSRect(x: (box.width - barW) / 2, y: y, width: barW, height: barH))
    }

    /// A wide bar has the slider and the buttons in one row.
    private static func oneRow(_ width: CGFloat) -> Bool { width >= 400 }

    override func setFrameSize(_ size: NSSize) {
        super.setFrameSize(size)
        stack.orientation = Self.oneRow(size.width) ? .horizontal : .vertical
    }

    // MARK: what it shows

    private static func set(_ b: NSButton, _ symbol: String, _ name: String) {
        guard b.toolTip != name else { return }
        b.image = NSImage(systemSymbolName: symbol, accessibilityDescription: name)?.withSymbolConfiguration(.init(pointSize: 15, weight: .medium))
        b.toolTip = name
        b.setAccessibilityLabel(name)
    }

    /// Where the video is, or is going to (a player with nothing loaded has no time: NaN).
    private var place: Double {
        let now = player?.currentTime().seconds ?? 0
        return target ?? (now.isFinite ? max(now, 0) : 0)
    }

    private func refresh() {
        guard let player else { return }
        let playing = player.rate != 0 || resumeAfterDrag
        Self.set(play, playing ? "pause.fill" : "play.fill", playing ? String(localized: "Pause") : String(localized: "Play"))
        Self.set(mute, player.isMuted ? "speaker.slash.fill" : "speaker.wave.2.fill", player.isMuted ? String(localized: "Unmute") : String(localized: "Mute"))
        let at = place
        slider.maxValue = max(duration, 0.1)
        slider.doubleValue = at
        position.stringValue = PreviewPane.clock(at)
        length.stringValue = PreviewPane.clock(duration)
        slider.setAccessibilityValueDescription("\(position.stringValue) / \(length.stringValue)")
    }

    // MARK: what it does

    @objc private func toggleMute() {
        player?.isMuted.toggle()
        refresh()
    }

    @objc private func togglePlay() {
        guard let player else { return }
        if player.rate != 0 {
            player.pause()
        } else {
            if place >= duration - 0.05 { seek(to: 0) }
            player.play()
        }
        refresh()
    }

    @objc private func goBack() { skip(-10) }
    @objc private func goForward() { skip(10) }
    private func skip(_ by: Double) { seek(to: place + by) }

    @objc private func scrub() { seek(to: slider.doubleValue) }

    /// Holds the video still while the slider is dragged.
    private func dragChanged(_ dragging: Bool) {
        if dragging {
            resumeAfterDrag = (player?.rate ?? 0) != 0
            player?.pause()
        } else if resumeAfterDrag {
            resumeAfterDrag = false
            player?.play()
        }
        refresh()
    }

    /// One seek at a time, then on to the newest place: a seek for each step of a drag would
    /// cancel the one before it, and no picture would show until the drag ends.
    private func seek(to seconds: Double) {
        let busy = target != nil
        target = min(max(seconds, 0), duration)
        refresh()
        if !busy { seekToTarget() }
    }

    private func seekToTarget() {
        guard let player, let to = target else { return }
        player.seek(to: CMTime(seconds: to, preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero) { [weak self] _ in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let self, self.player === player else { return }
                    if self.target != to { return self.seekToTarget() }
                    self.target = nil
                    self.refresh()
                }
            }
        }
    }
}

/// A slider that tells when a drag begins and ends.
private final class ScrubSlider: NSSlider {
    var onDrag: ((Bool) -> Void)?

    override var mouseDownCanMoveWindow: Bool { false }

    override func mouseDown(with event: NSEvent) {
        onDrag?(true)
        super.mouseDown(with: event) // returns when the button is released
        onDrag?(false)
    }
}
