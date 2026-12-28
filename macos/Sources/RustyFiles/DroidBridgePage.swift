import AppKit

/// Browsing an Android phone's MTP storage inside a RustyFiles tab (`rustyfiles:droidbridge?...`).
@MainActor
final class DroidBridgePageView: FlippedView, NSTableViewDataSource, NSTableViewDelegate, NSMenuDelegate {
    private var target: DroidBridge.Target?
    private var details: DroidBridge.DeviceDetails?
    private var storages: [DroidBridge.Storage] = []
    private var activeStorage: DroidBridge.Storage?
    private var currentPath = ""
    private var entries: [DroidBridge.Entry] = []
    private var statusMessage: String?
    private var loading = false

    private let upBtn = IconButton(icon: "arrow-up", size: NSSize(width: 28, height: 28), tooltip: String(localized: "Up"))
    private let refreshBtn = IconButton(icon: "rotate-cw", size: NSSize(width: 28, height: 28), tooltip: String(localized: "Refresh"))
    private let newFolderBtn = PlainButton(String(localized: "New folder"), action: nil)
    private let uploadBtn = PlainButton(String(localized: "Upload…"), action: nil)
    private let openAppBtn = PlainButton(String(localized: "Open DroidBridge"), action: nil)
    private var storageButtons: [PlainButton] = []

    private let scroll = NSScrollView()
    private let table = AndroidTableView()

    var onNavigate: ((DroidBridge.Target) -> Void)?
    var onSelectionChanged: (() -> Void)?

    var selectedEntries: [DroidBridge.Entry] {
        let rows = table.selectedRowIndexes
        return rows.compactMap { entries.indices.contains($0) ? entries[$0] : nil }
    }

    var hasActiveDirectory: Bool { !currentPath.isEmpty }
    var canWriteHere: Bool { !currentPath.isEmpty && (activeStorage?.is_writable ?? true) }
    var canPasteHere: Bool { canWriteHere && (Clipboard.hasFiles || DroidBridge.hasClipboardItems) }
    var canRenameSelection: Bool { selectedEntries.count == 1 && (details?.can_rename ?? true) }
    var canDeleteSelection: Bool { !selectedEntries.isEmpty && (details?.can_delete ?? true) }
    var canCreateFolderHere: Bool { !currentPath.isEmpty && (details?.can_create_folder ?? true) }

    override init(frame: NSRect) {
        super.init(frame: frame)
        upBtn.action = { [weak self] _ in self?.goUp() }
        refreshBtn.action = { [weak self] _ in self?.reload() }
        newFolderBtn.action = { [weak self] in self?.createFolder() }
        uploadBtn.action = { [weak self] in self?.promptUpload() }
        openAppBtn.action = { [weak self] in
            if let devId = self?.target?.deviceId {
                Addons.open(DroidBridge.id, arguments: ["--device", devId])
            } else {
                Addons.open(DroidBridge.id)
            }
        }

        let nameCol = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("name"))
        nameCol.title = String(localized: "Name")
        nameCol.width = 340
        nameCol.resizingMask = .autoresizingMask

        let sizeCol = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("size"))
        sizeCol.title = String(localized: "Size")
        sizeCol.width = 110

        let dateCol = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("date"))
        dateCol.title = String(localized: "Date modified")
        dateCol.width = 160

        [nameCol, sizeCol, dateCol].forEach(table.addTableColumn)
        table.dataSource = self
        table.delegate = self
        table.rowHeight = 28
        table.usesAlternatingRowBackgroundColors = false
        table.backgroundColor = .clear
        table.allowsMultipleSelection = true
        table.target = self
        table.doubleAction = #selector(rowDoubleClicked)
        table.onEnter = { [weak self] in self?.openSelection() }
        table.onDelete = { [weak self] in self?.deleteSelected() }

        let menu = NSMenu()
        menu.delegate = self
        table.menu = menu

        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        registerForDraggedTypes([.fileURL])

        [upBtn, refreshBtn, newFolderBtn, uploadBtn, openAppBtn, scroll].forEach(addSubview)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func show(_ target: DroidBridge.Target) {
        let sameDevice = self.target?.deviceId == target.deviceId
        self.target = target
        if let p = target.path, !p.isEmpty {
            currentPath = p
        } else if !sameDevice {
            currentPath = ""
        }
        reload()
    }

    func reload() {
        guard let target else { return }
        loading = true
        statusMessage = nil
        needsDisplay = true
        let deviceId = target.deviceId
        let requestedPath = currentPath
        Task.detached(priority: .userInitiated) {
            do {
                let rpc = try DroidBridge.connect()
                let det = try rpc.call("db.connect", ["device_id": deviceId], as: DroidBridge.DeviceDetails.self)
                let path: String
                if !requestedPath.isEmpty {
                    path = requestedPath
                } else if let first = det.storages.first {
                    path = first.storage_key
                } else {
                    path = ""
                }
                let listed: [DroidBridge.Entry] = path.isEmpty ? [] : try rpc.call("db.list", ["device_id": deviceId, "path": path], as: [DroidBridge.Entry].self)
                await MainActor.run {
                    self.loading = false
                    self.details = det
                    self.storages = det.storages
                    self.currentPath = path
                    self.activeStorage = det.storages.first { path.hasPrefix($0.storage_key) } ?? det.storages.first
                    self.entries = listed
                    self.statusMessage = det.device.status_message
                    self.rebuildStorageButtons()
                    self.table.reloadData()
                    self.onSelectionChanged?()
                    self.needsLayout = true
                    self.needsDisplay = true
                }
            } catch {
                await MainActor.run {
                    self.loading = false
                    self.entries = []
                    self.statusMessage = error.localizedDescription
                    self.table.reloadData()
                    self.onSelectionChanged?()
                    self.needsDisplay = true
                }
            }
        }
    }

    private func rebuildStorageButtons() {
        storageButtons.forEach { $0.removeFromSuperview() }
        storageButtons = storages.map { s in
            let b = PlainButton(s.description) { [weak self] in
                guard let self, let devId = self.target?.deviceId else { return }
                let dest = DroidBridge.Target(deviceId: devId, path: s.storage_key)
                if let onNavigate = self.onNavigate {
                    onNavigate(dest)
                } else {
                    self.currentPath = s.storage_key
                    self.reload()
                }
            }
            addSubview(b)
            return b
        }
    }

    private func goUp() {
        guard let slash = currentPath.lastIndex(of: "/"), slash > currentPath.startIndex, let devId = target?.deviceId else { return }
        let parent = String(currentPath[..<slash])
        let dest = DroidBridge.Target(deviceId: devId, path: parent)
        if let onNavigate {
            onNavigate(dest)
        } else {
            currentPath = parent
            reload()
        }
    }

    func createFolder() {
        guard let devId = target?.deviceId, !currentPath.isEmpty else { return }
        let a = NSAlert()
        a.messageText = String(localized: "New folder")
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 280, height: 24))
        a.accessoryView = field
        a.addButton(withTitle: String(localized: "Create"))
        a.addButton(withTitle: String(localized: "Cancel"))
        a.window.initialFirstResponder = field
        guard a.runModal() == .alertFirstButtonReturn else { return }
        let name = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return }
        let newPath = "\(currentPath)/\(name)"
        Task.detached(priority: .userInitiated) {
            do {
                _ = try DroidBridge.connect().callRaw("db.createDirectory", ["device_id": devId, "path": newPath])
                await MainActor.run { self.reload() }
            } catch {
                await MainActor.run { self.statusMessage = error.localizedDescription; self.needsDisplay = true }
            }
        }
    }

    private func promptUpload() {
        guard let devId = target?.deviceId, !currentPath.isEmpty else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        guard panel.runModal() == .OK else { return }
        uploadURLs(panel.urls, intoDevice: devId, remoteDir: currentPath, cut: false)
    }

    private func uploadURLs(_ urls: [URL], intoDevice devId: String, remoteDir: String, cut: Bool, onAccepted: (@MainActor () -> Void)? = nil) {
        let items: [[String: Any]] = urls.map { ["transport": "local", "path": $0.path] }
        let dest: [String: Any] = ["transport": "android", "device_id": devId, "path": remoteDir]
        let label = activeStorage?.description ?? remoteDir
        DroidBridge.paste(
            items: items,
            destination: dest,
            destinationLabel: label,
            cut: cut,
            folderForCard: nil,
            window: window,
            onAccepted: onAccepted,
            onDone: { [weak self] in self?.reload() }
        )
    }

    // MARK: Selection & Context Menu (NSMenuDelegate)

    func tableViewSelectionDidChange(_ notification: Notification) {
        onSelectionChanged?()
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        let clicked = table.clickedRow
        if clicked >= 0 && entries.indices.contains(clicked) {
            if !table.selectedRowIndexes.contains(clicked) {
                table.selectRowIndexes(IndexSet(integer: clicked), byExtendingSelection: false)
            }
            let sel = selectedEntries
            let single = sel.count == 1
            let openTitle = (sel.first?.isDir == false)
                ? String(localized: "Open / Download")
                : String(localized: "Open")
            let openItem = NSMenuItem(title: openTitle, action: #selector(menuOpen), keyEquivalent: "")
            openItem.target = self
            openItem.isEnabled = single
            menu.addItem(openItem)

            let copyItem = NSMenuItem(title: String(localized: "Copy"), action: #selector(copySelection(_:)), keyEquivalent: "c")
            copyItem.target = self
            copyItem.isEnabled = !sel.isEmpty
            menu.addItem(copyItem)

            let cutItem = NSMenuItem(title: String(localized: "Cut"), action: #selector(cutSelection(_:)), keyEquivalent: "x")
            cutItem.target = self
            cutItem.isEnabled = !sel.isEmpty && (details?.can_delete ?? true)
            menu.addItem(cutItem)

            menu.addItem(.separator())

            let renItem = NSMenuItem(title: String(localized: "Rename…"), action: #selector(menuRename), keyEquivalent: "")
            renItem.target = self
            renItem.isEnabled = canRenameSelection
            menu.addItem(renItem)

            let delItem = NSMenuItem(title: String(localized: "Delete…"), action: #selector(menuDelete), keyEquivalent: "")
            delItem.target = self
            delItem.isEnabled = canDeleteSelection
            menu.addItem(delItem)

            menu.addItem(.separator())

            let infoItem = NSMenuItem(title: String(localized: "Get Info"), action: #selector(menuGetInfo), keyEquivalent: "")
            infoItem.target = self
            infoItem.isEnabled = single
            menu.addItem(infoItem)

            let selAllItem = NSMenuItem(title: String(localized: "Select All"), action: #selector(selectAllRows(_:)), keyEquivalent: "a")
            selAllItem.target = self
            selAllItem.isEnabled = !entries.isEmpty
            menu.addItem(selAllItem)
        } else {
            let pasteItem = NSMenuItem(title: String(localized: "Paste"), action: #selector(menuPaste), keyEquivalent: "v")
            pasteItem.target = self
            pasteItem.isEnabled = canPasteHere
            menu.addItem(pasteItem)

            let nfItem = NSMenuItem(title: String(localized: "New Folder"), action: #selector(menuNewFolder), keyEquivalent: "")
            nfItem.target = self
            nfItem.isEnabled = canCreateFolderHere
            menu.addItem(nfItem)

            let refItem = NSMenuItem(title: String(localized: "Refresh"), action: #selector(menuRefresh), keyEquivalent: "r")
            refItem.target = self
            refItem.isEnabled = target != nil
            menu.addItem(refItem)

            menu.addItem(.separator())

            let selAllItem = NSMenuItem(title: String(localized: "Select All"), action: #selector(selectAllRows(_:)), keyEquivalent: "a")
            selAllItem.target = self
            selAllItem.isEnabled = !entries.isEmpty
            menu.addItem(selAllItem)
        }
    }

    // MARK: Actions (Context Menu, Menu Bar & Keyboard)

    @objc private func rowDoubleClicked() { openSelection() }
    @objc private func menuOpen() { openSelection() }
    @objc private func menuPaste() { pasteHere() }
    @objc private func menuNewFolder() { createFolder() }
    @objc private func menuRefresh() { reload() }
    @objc private func menuRename() { beginRenameSelected() }
    @objc private func menuDelete() { deleteSelected() }
    @objc private func menuGetInfo() { showInfoSelected() }

    func openSelection() {
        let sel = selectedEntries
        guard let devId = target?.deviceId else { return }
        if sel.count == 1, let entry = sel.first {
            if entry.isDir {
                let dest = DroidBridge.Target(deviceId: devId, path: entry.path)
                if let onNavigate {
                    onNavigate(dest)
                } else {
                    currentPath = entry.path
                    reload()
                }
            } else {
                let dl = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask)[0]
                DroidBridge.download(deviceId: devId, remotePath: entry.path, name: entry.name, into: dl)
            }
        }
    }

    @objc func copySelection(_ sender: Any? = nil) {
        guard let devId = target?.deviceId else { return }
        let sel = selectedEntries
        guard !sel.isEmpty else { return }
        DroidBridge.copyToClipboard(sel, deviceId: devId, cut: false)
        table.reloadData()
        onSelectionChanged?()
    }

    @objc func cutSelection(_ sender: Any? = nil) {
        guard let devId = target?.deviceId, (details?.can_delete ?? true) else { return }
        let sel = selectedEntries
        guard !sel.isEmpty else { return }
        DroidBridge.copyToClipboard(sel, deviceId: devId, cut: true)
        table.reloadData()
        onSelectionChanged?()
    }

    func pasteHere(forceMove: Bool = false) {
        guard let devId = target?.deviceId, canWriteHere else { return }
        let destDir = currentPath
        if let (urls, move) = Clipboard.peek() {
            uploadURLs(urls, intoDevice: devId, remoteDir: destDir, cut: move || forceMove, onAccepted: {
                if move { Clipboard.consumeCut() }
            })
            return
        }
        if let payload = DroidBridge.readClipboard(), !payload.items.isEmpty {
            let cut = payload.cut || forceMove
            let wireItems: [[String: Any]] = payload.items.map {
                ["transport": "android", "device_id": payload.deviceId, "path": $0.path]
            }
            let wireDest: [String: Any] = ["transport": "android", "device_id": devId, "path": destDir]
            let label = activeStorage?.description ?? destDir
            DroidBridge.paste(
                items: wireItems,
                destination: wireDest,
                destinationLabel: label,
                cut: cut,
                folderForCard: nil,
                window: window,
                onAccepted: {
                    if payload.cut { DroidBridge.clearClipboardIfOwned() }
                },
                onDone: { [weak self] in self?.reload() }
            )
        }
    }

    @objc func selectAllRows(_ sender: Any? = nil) {
        guard !entries.isEmpty else { return }
        table.selectRowIndexes(IndexSet(integersIn: 0..<entries.count), byExtendingSelection: false)
        onSelectionChanged?()
    }

    func beginRenameSelected() {
        let sel = selectedEntries
        guard sel.count == 1, let entry = sel.first, let devId = target?.deviceId else { return }
        let a = NSAlert()
        a.messageText = String(localized: "Rename “\(entry.name)”")
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 280, height: 24))
        field.stringValue = entry.name
        a.accessoryView = field
        a.addButton(withTitle: String(localized: "Rename"))
        a.addButton(withTitle: String(localized: "Cancel"))
        a.window.initialFirstResponder = field
        guard a.runModal() == .alertFirstButtonReturn else { return }
        let next = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !next.isEmpty, next != entry.name else { return }
        Task.detached(priority: .userInitiated) {
            do {
                _ = try DroidBridge.connect().callRaw("db.rename", ["device_id": devId, "path": entry.path, "new_name": next])
                await MainActor.run { self.reload() }
            } catch {
                await MainActor.run { self.statusMessage = error.localizedDescription; self.needsDisplay = true }
            }
        }
    }

    func deleteSelected() {
        let sel = selectedEntries
        guard !sel.isEmpty, let devId = target?.deviceId else { return }
        let a = NSAlert()
        if sel.count == 1, let first = sel.first {
            a.messageText = String(localized: "Delete “\(first.name)” from Android device?")
        } else {
            a.messageText = String(localized: "Delete \(sel.count) items from Android device?")
        }
        a.informativeText = String(localized: "Items deleted over MTP do not go to Trash.")
        a.alertStyle = .warning
        a.addButton(withTitle: String(localized: "Delete"))
        a.addButton(withTitle: String(localized: "Cancel"))
        guard a.runModal() == .alertFirstButtonReturn else { return }
        let paths = sel.map(\.path)
        Task.detached(priority: .userInitiated) {
            do {
                let rpc = try DroidBridge.connect()
                for path in paths {
                    _ = try rpc.callRaw("db.delete", ["device_id": devId, "path": path])
                }
                await MainActor.run { self.reload() }
            } catch {
                await MainActor.run { self.statusMessage = error.localizedDescription; self.needsDisplay = true }
            }
        }
    }

    func showInfoSelected() {
        guard let entry = selectedEntries.first else { return }
        let a = NSAlert()
        a.messageText = entry.name
        let kind = entry.isDir ? String(localized: "Folder") : String(localized: "File")
        let sizeText = entry.isDir ? "—" : "\(formatSize(bytes: entry.size)) (\(entry.size) bytes)"
        let dateText = entry.modified_unix_ms.map { ItemDisplay.date($0, style: AppSettings.dateStyle) } ?? "—"
        let storageName = activeStorage?.description ?? entry.storage_key
        a.informativeText = """
        Kind: \(kind)
        Size: \(sizeText)
        Modified: \(dateText)
        Storage: \(storageName)
        Path: \(entry.path)
        """
        a.addButton(withTitle: String(localized: "OK"))
        a.runModal()
    }

    // MARK: Drag & Drop Upload (files and folders)

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        canWriteHere ? .copy : []
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        guard let devId = target?.deviceId, canWriteHere,
            let urls = sender.draggingPasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL],
            !urls.isEmpty
        else { return false }
        uploadURLs(urls, intoDevice: devId, remoteDir: currentPath, cut: false)
        return true
    }

    // MARK: Layout & Draw

    override func layout() {
        super.layout()
        let barY: CGFloat = 58
        var x: CGFloat = 20
        upBtn.isEnabled = currentPath.contains("/")
        upBtn.frame = NSRect(x: x, y: barY, width: 28, height: 28)
        x += 34
        refreshBtn.frame = NSRect(x: x, y: barY, width: 28, height: 28)
        x += 38
        for b in storageButtons {
            let s = b.intrinsicContentSize
            b.frame = NSRect(x: x, y: barY, width: s.width, height: 28)
            x += s.width + 6
        }
        let openS = openAppBtn.intrinsicContentSize
        openAppBtn.frame = NSRect(x: bounds.width - 20 - openS.width, y: 16, width: openS.width, height: openS.height)
        let upS = uploadBtn.intrinsicContentSize
        uploadBtn.frame = NSRect(x: bounds.width - 20 - upS.width, y: barY, width: upS.width, height: 28)
        let nfS = newFolderBtn.intrinsicContentSize
        newFolderBtn.frame = NSRect(x: uploadBtn.frame.minX - 8 - nfS.width, y: barY, width: nfS.width, height: 28)

        let top = statusMessage == nil ? 96 : 124
        scroll.frame = NSRect(x: 16, y: CGFloat(top), width: max(bounds.width - 32, 0), height: max(bounds.height - CGFloat(top) - 12, 0))
    }

    override func draw(_ dirtyRect: NSRect) {
        let p = Palette.of(self)
        let title = details?.device.name ?? target?.deviceId ?? "Android Device"
        Draw.icon("usb", in: NSRect(x: 20, y: 16, width: 28, height: 28), size: 20, color: p.accent)
        Draw.text(title, in: NSRect(x: 56, y: 14, width: bounds.width - 240, height: 22), font: Metrics.textSmMedium, color: p.text)
        let sub = loading
            ? String(localized: "Loading storage…")
            : activeStorage.map { "\($0.description) · \(formatSize(bytes: $0.free_space)) free · \(currentPath)" } ?? currentPath
        Draw.text(sub, in: NSRect(x: 56, y: 34, width: bounds.width - 240, height: 16), font: Metrics.textXs, color: p.textSecondary)
        if let msg = statusMessage {
            Draw.text(msg, in: NSRect(x: 20, y: 94, width: bounds.width - 40, height: 20), font: Metrics.textXs, color: p.danger)
        }
    }

    // MARK: NSTableView

    func numberOfRows(in tableView: NSTableView) -> Int { entries.count }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let e = entries[row]
        let p = Palette.of(tableView)
        let isCut = target.map { DroidBridge.isCutPath(e.path, deviceId: $0.deviceId) } ?? false
        let id = tableColumn?.identifier.rawValue ?? "name"
        if id == "name" {
            let cell = (tableView.makeView(withIdentifier: NSUserInterfaceItemIdentifier("name"), owner: nil) as? NSTableCellView)
                ?? {
                    let v = NSTableCellView()
                    v.identifier = NSUserInterfaceItemIdentifier("name")
                    let img = NSImageView()
                    img.translatesAutoresizingMaskIntoConstraints = false
                    img.imageScaling = .scaleProportionallyUpOrDown
                    let tf = NSTextField(labelWithString: "")
                    tf.translatesAutoresizingMaskIntoConstraints = false
                    tf.lineBreakMode = .byTruncatingMiddle
                    tf.font = Metrics.textSm
                    v.addSubview(img)
                    v.addSubview(tf)
                    v.imageView = img
                    v.textField = tf
                    NSLayoutConstraint.activate([
                        img.leadingAnchor.constraint(equalTo: v.leadingAnchor, constant: 6),
                        img.centerYAnchor.constraint(equalTo: v.centerYAnchor),
                        img.widthAnchor.constraint(equalToConstant: 16),
                        img.heightAnchor.constraint(equalToConstant: 16),
                        tf.leadingAnchor.constraint(equalTo: img.trailingAnchor, constant: 8),
                        tf.trailingAnchor.constraint(equalTo: v.trailingAnchor, constant: -6),
                        tf.centerYAnchor.constraint(equalTo: v.centerYAnchor),
                    ])
                    return v
                }()
            let iconName: String = if e.isDir {
                "folder"
            } else {
                switch e.mime_hint {
                case "image": "image"
                case "video": "video"
                case "audio": "music"
                default: "file"
                }
            }
            cell.imageView?.image = Icons.named(iconName)
            cell.imageView?.contentTintColor = e.isDir ? p.accent : p.textSecondary
            cell.textField?.textColor = p.text
            cell.textField?.stringValue = e.name
            cell.alphaValue = isCut ? 0.55 : 1.0
            return cell
        }
        let cell = (tableView.makeView(withIdentifier: NSUserInterfaceItemIdentifier(id), owner: nil) as? NSTextField)
            ?? NSTextField(labelWithString: "")
        cell.identifier = NSUserInterfaceItemIdentifier(id)
        cell.lineBreakMode = .byTruncatingMiddle
        cell.font = Metrics.textSm
        cell.alphaValue = isCut ? 0.55 : 1.0
        switch id {
        case "size":
            cell.alignment = .right
            cell.textColor = p.textSecondary
            cell.stringValue = e.isDir ? "—" : formatSize(bytes: e.size)
        case "date":
            cell.alignment = .right
            cell.textColor = p.textSecondary
            cell.stringValue = e.modified_unix_ms.map { ItemDisplay.date($0, style: AppSettings.dateStyle) } ?? "—"
        default:
            break
        }
        return cell
    }
}

private final class AndroidTableView: NSTableView {
    var onEnter: (() -> Void)?
    var onDelete: (() -> Void)?

    override func keyDown(with event: NSEvent) {
        switch event.keyCode {
        case 36, 76: onEnter?() // Return / Enter
        case 51, 117: onDelete?() // Backspace / Forward Delete
        default: super.keyDown(with: event)
        }
    }
}
