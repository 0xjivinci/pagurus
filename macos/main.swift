// Pagurus.app: the pagurus chat as a normal macOS app.
//
// It starts `pagurus app --port 0 --no-open` in the background, reads the address it prints,
// and shows that page in a window. Quitting the app stops pagurus. Nothing else is bundled:
// the app uses the pagurus you installed (~/.local/bin, Homebrew, /usr/local/bin or $PAGURUS_BIN).
//
// Build: scripts/build-mac-app.sh

import Cocoa
import UserNotifications
import WebKit

/// The window has no title bar of its own (the page fills it): this strip over the page's
/// top bar moves it. The page reports where its buttons are, and clicks there go through.
final class DragStrip: NSView {
    static let height: CGFloat = 52 // the page's top bar (CSS `header`)
    var holes: [NSRect] = [] // in this view's coordinates
    override var mouseDownCanMoveWindow: Bool { true }
    override func hitTest(_ p: NSPoint) -> NSView? {
        let local = convert(p, from: superview)
        if !bounds.contains(local) || holes.contains(where: { $0.contains(local) }) { return nil }
        return self
    }
    override func mouseDown(with e: NSEvent) {
        if e.clickCount == 2 { window?.performZoom(nil) } else { window?.performDrag(with: e) }
    }
}

/// The page has a see-through background, which AppKit takes as "drag the window here":
/// in the title bar zone (the top 28 pt) that ate the top half of every button.
/// Moving the window is the DragStrip's job alone.
final class PageView: WKWebView {
    override var mouseDownCanMoveWindow: Bool { false }

    /// A web page can't see where a dropped folder is: hand folder paths to the page here,
    /// and let WebKit deliver the files as usual (the page skips the folders).
    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let urls = sender.draggingPasteboard.readObjects(forClasses: [NSURL.self],
                                                         options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
        let dirs = urls.filter { (try? $0.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true }
        if !dirs.isEmpty { attachFolders(dirs) }
        if dirs.count == urls.count && !urls.isEmpty { return true }
        return super.performDragOperation(sender)
    }

    func attachFolders(_ dirs: [URL]) {
        guard let data = try? JSONSerialization.data(withJSONObject: dirs.map { $0.path }),
              let list = String(data: data, encoding: .utf8) else { return }
        evaluateJavaScript("window.attachFolders && window.attachFolders(\(list))")
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, WKNavigationDelegate, WKUIDelegate, NSWindowDelegate,
    WKScriptMessageHandler, UNUserNotificationCenterDelegate {
    var window: NSWindow!
    var web: WKWebView!
    var strip: DragStrip!
    var proc: Process?
    var base: URL?
    var status: NSTextField!
    var log = ""
    /// The startup screen: types "pagurus", dissolves the shell in, then fades into the chat.
    var splash: WKWebView?
    var splashDone = false
    var pageReady = false
    /// The built-in browser on the right, made the first time it is needed.
    var browser: BrowserPanel?
    var browserOpen = false

    func applicationDidFinishLaunching(_ note: Notification) {
        buildMenu()
        applySavedTheme()
        let frame = NSRect(x: 0, y: 0, width: 1180, height: 800)
        window = NSWindow(contentRect: frame, styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                          backing: .buffered, defer: false)
        window.title = "pagurus"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.minSize = NSSize(width: 640, height: 480)
        window.setFrameAutosaveName("PagurusMain")
        if !window.setFrameUsingName("PagurusMain") { window.center() }
        window.delegate = self

        let cfg = WKWebViewConfiguration()
        cfg.userContentController.add(self, name: "nodrag")
        cfg.userContentController.add(self, name: "notify")
        cfg.userContentController.add(self, name: "theme")
        cfg.userContentController.add(self, name: "browser")
        UNUserNotificationCenter.current().delegate = self
        cfg.preferences.setValue(true, forKey: "developerExtrasEnabled")
        web = PageView(frame: window.contentView!.bounds, configuration: cfg)
        web.autoresizingMask = [.width, .height]
        web.navigationDelegate = self
        web.uiDelegate = self
        web.setValue(false, forKey: "drawsBackground")
        window.contentView!.addSubview(web)
        web.isHidden = true
        addSplash()
        // placed from the restored window's size, not the default one
        let b = window.contentView!.bounds
        strip = DragStrip(frame: NSRect(x: 0, y: b.height - DragStrip.height, width: b.width, height: DragStrip.height))
        strip.autoresizingMask = [.width, .minYMargin]
        window.contentView!.addSubview(strip)

        status = NSTextField(labelWithString: "Starting pagurus…")
        status.font = NSFont.monospacedSystemFont(ofSize: 12, weight: .regular)
        status.textColor = .secondaryLabelColor
        status.alignment = .center
        status.maximumNumberOfLines = 0
        status.frame = NSRect(x: 40, y: frame.height / 2 - 60, width: frame.width - 80, height: 120)
        status.autoresizingMask = [.width, .minYMargin, .maxYMargin]
        status.isHidden = splash != nil
        window.contentView!.addSubview(status)

        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        start()
    }

    // MARK: pagurus in the background

    func findPagurus() -> String? {
        let env = ProcessInfo.processInfo.environment
        var candidates: [String] = []
        if let b = env["PAGURUS_BIN"] { candidates.append(b) }
        let home = NSHomeDirectory()
        candidates += ["\(home)/.local/bin/pagurus", "/opt/homebrew/bin/pagurus", "/usr/local/bin/pagurus", "\(home)/.cargo/bin/pagurus"]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    func start() {
        guard let bin = findPagurus() else {
            fail("pagurus isn't installed.\n\nInstall it, then open this app again:\ncurl -fsSL https://raw.githubusercontent.com/0xjivinci/pagurus/main/install.sh | sh -s -- --uge")
            return
        }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: bin)
        p.arguments = ["app", "--port", "0", "--no-open"]
        // apps opened from the Dock get a bare PATH: give pagurus the usual tool folders
        var env = ProcessInfo.processInfo.environment
        let home = NSHomeDirectory()
        let extra = ["\(home)/.local/bin", "/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin", "\(home)/.cargo/bin"]
        let path = (extra + (env["PATH"] ?? "/usr/bin:/bin:/usr/sbin:/sbin").split(separator: ":").map(String.init))
        var seen = Set<String>()
        env["PATH"] = path.filter { seen.insert($0).inserted }.joined(separator: ":")
        env["TERM"] = "dumb"
        p.environment = env
        p.currentDirectoryURL = URL(fileURLWithPath: home)
        let out = Pipe()
        p.standardOutput = out
        p.standardError = out
        p.standardInput = FileHandle.nullDevice
        out.fileHandleForReading.readabilityHandler = { [weak self] h in
            let data = h.availableData
            guard !data.isEmpty, let s = String(data: data, encoding: .utf8) else { return }
            DispatchQueue.main.async { self?.output(s) }
        }
        p.terminationHandler = { [weak self] proc in
            DispatchQueue.main.async {
                guard let self = self, self.proc === proc else { return }
                self.proc = nil
                let tail = self.log.split(separator: "\n").suffix(6).joined(separator: "\n")
                self.fail("pagurus stopped (exit \(proc.terminationStatus)).\n\n\(tail)\n\nChoose File › Restart pagurus to try again.")
            }
        }
        do {
            try p.run()
            proc = p
        } catch {
            fail("Could not start \(bin): \(error.localizedDescription)")
        }
    }

    func output(_ s: String) {
        log += s
        if log.count > 20000 { log = String(log.suffix(10000)) }
        guard base == nil else { return }
        for line in log.split(separator: "\n") where line.hasPrefix("pagurus app: ") {
            if let u = URL(string: String(line.dropFirst("pagurus app: ".count)).trimmingCharacters(in: .whitespaces)) {
                base = u
                web.load(URLRequest(url: u))
                return
            }
        }
    }

    func fail(_ msg: String) {
        web.isHidden = true
        if let sp = splash {
            sp.isHidden = false
            sp.alphaValue = 1
            sp.evaluateJavaScript("window.splashFail && window.splashFail(\(jsString(msg)))")
            return
        }
        status.stringValue = msg
        status.isHidden = false
    }

    // MARK: startup screen

    /// The theme chosen in the app (state/app.json), set before the first frame so nothing flashes.
    func applySavedTheme() {
        let url = URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent(".pagurus/state/app.json")
        guard let data = try? Data(contentsOf: url),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let t = obj["theme"] as? String else { return }
        NSApp.appearance = t == "light" ? NSAppearance(named: .aqua) : t == "dark" ? NSAppearance(named: .darkAqua) : nil
    }

    func addSplash() {
        guard let dir = Bundle.main.resourceURL, FileManager.default.fileExists(atPath: dir.appendingPathComponent("splash.html").path) else { return }
        let cfg = WKWebViewConfiguration()
        cfg.userContentController.add(self, name: "splash")
        let sp = PageView(frame: window.contentView!.bounds, configuration: cfg)
        sp.autoresizingMask = [.width, .height]
        sp.setValue(false, forKey: "drawsBackground")
        sp.loadFileURL(dir.appendingPathComponent("splash.html"), allowingReadAccessTo: dir)
        window.contentView!.addSubview(sp)
        splash = sp
    }

    /// Show the chat once both the page has loaded and the intro has played.
    func maybeReveal() {
        guard pageReady, let sp = splash, !sp.isHidden else {
            if pageReady && splash == nil { status.isHidden = true; web.isHidden = false }
            return
        }
        guard splashDone else { return }
        sp.evaluateJavaScript("window.splashLeave && window.splashLeave()")
        web.alphaValue = 0
        web.isHidden = false
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) {
            NSAnimationContext.runAnimationGroup({ ctx in
                ctx.duration = 0.35
                ctx.timingFunction = CAMediaTimingFunction(name: .easeOut)
                self.web.animator().alphaValue = 1
                sp.animator().alphaValue = 0
            }, completionHandler: {
                if self.pageReady { sp.isHidden = true }
                self.window.makeFirstResponder(self.web)
            })
        }
    }

    func jsString(_ s: String) -> String {
        guard let d = try? JSONSerialization.data(withJSONObject: [s]), let a = String(data: d, encoding: .utf8) else { return "\"\"" }
        return String(a.dropFirst().dropLast())
    }

    @objc func restart(_ sender: Any?) {
        stop()
        base = nil
        log = ""
        pageReady = false
        web.isHidden = true
        if let sp = splash {
            sp.isHidden = false
            sp.alphaValue = 1
            sp.evaluateJavaScript("window.splashReset && window.splashReset()")
        } else {
            status.stringValue = "Starting pagurus…"
            status.isHidden = false
        }
        start()
    }

    func stop() {
        guard let p = proc else { return }
        proc = nil
        p.terminate()
        DispatchQueue.global().async {
            Thread.sleep(forTimeInterval: 2)
            if p.isRunning { kill(p.processIdentifier, SIGKILL) }
        }
    }

    // the page's buttons in the top bar, in CSS pixels from the top left
    func userContentController(_ c: WKUserContentController, didReceive m: WKScriptMessage) {
        if m.name == "notify", let d = m.body as? [String: Any] {
            notify(d["title"] as? String ?? "pagurus", d["body"] as? String ?? "", d["attention"] as? Bool ?? false)
            return
        }
        if m.name == "splash" {
            splashDone = true
            maybeReveal()
            return
        }
        if m.name == "browser", let d = m.body as? [String: Any] {
            browserMessage(d)
            return
        }
        if m.name == "theme", let t = m.body as? String {
            NSApp.appearance = t == "light" ? NSAppearance(named: .aqua) : t == "dark" ? NSAppearance(named: .darkAqua) : nil
            return
        }
        guard let list = m.body as? [[Double]] else { return }
        let z = web.pageZoom
        strip.holes = list.compactMap { r in
            guard r.count == 4 else { return nil }
            let (x, y, w, h) = (r[0] * z, r[1] * z, r[2] * z, r[3] * z)
            // the strip's own coordinates: y up from its bottom edge
            return NSRect(x: x - 4, y: strip.bounds.height - (y + h) - 4, width: w + 8, height: h + 8)
        }
    }

    // MARK: the built-in browser

    func browserMessage(_ d: [String: Any]) {
        let op = d["op"] as? String ?? ""
        if op == "toggle" { setBrowser(!browserOpen); return }
        guard let id = d["id"] as? Int else { return }
        let answer = { (ok: Bool, v: Any) in
            self.web.evaluateJavaScript("window.browserDone && window.browserDone(\(id), \(ok), \(self.jsonLiteral(v)))")
        }
        switch op {
        case "show": setBrowser(true); answer(true, true)
        case "hide": setBrowser(false); answer(true, true)
        case "url" where browser == nil: answer(true, "")
        default:
            // pagurus is about to browse: open the panel so you can see it
            if !browserOpen && op != "url" { setBrowser(true) }
            browser!.step(op, d["arg"] is NSNull ? nil : d["arg"], answer)
        }
    }

    func jsonLiteral(_ v: Any) -> String {
        guard let data = try? JSONSerialization.data(withJSONObject: v, options: [.fragmentsAllowed]),
              let s = String(data: data, encoding: .utf8) else { return "null" }
        return s
    }

    func setBrowser(_ on: Bool) {
        if on && browser == nil {
            let b = BrowserPanel(frame: .zero)
            b.onClose = { [weak self] in self?.setBrowser(false) }
            window.contentView!.addSubview(b, positioned: .below, relativeTo: strip)
            browser = b
        }
        browserOpen = on
        browser?.isHidden = !on
        layoutPanes()
        web.evaluateJavaScript("window.browserShown && window.browserShown(\(on))")
    }

    @objc func toggleBrowser(_ sender: Any?) { setBrowser(!browserOpen) }

    /// The chat on the left, the browser (when open) on the right; the drag strip only over the chat.
    func layoutPanes() {
        let b = window.contentView!.bounds
        var chatW = b.width
        if browserOpen, let br = browser {
            let w = min(max(b.width * 0.48, 420), b.width - 380)
            chatW = b.width - w
            br.frame = NSRect(x: chatW, y: 0, width: w, height: b.height)
        }
        web.frame = NSRect(x: 0, y: 0, width: chatW, height: b.height)
        let z = web.pageZoom
        strip.frame = NSRect(x: 0, y: b.height - DragStrip.height * z, width: chatW, height: DragStrip.height * z)
    }

    func windowDidResize(_ notification: Notification) { if browser != nil { layoutPanes() } }

    // MARK: notifications: only while you're in another app (or the window is minimized)

    var asked = false
    func notify(_ title: String, _ body: String, _ attention: Bool) {
        if NSApp.isActive && window.isKeyWindow && !window.isMiniaturized { return }
        if attention {
            NSApp.dockTile.badgeLabel = "1"
            NSApp.requestUserAttention(.informationalRequest)
        }
        let center = UNUserNotificationCenter.current()
        let post = {
            let c = UNMutableNotificationContent()
            c.title = title
            c.body = body
            c.sound = attention ? .default : nil
            center.add(UNNotificationRequest(identifier: "pagurus-\(attention ? "needs-you" : "done")", content: c, trigger: nil))
        }
        if asked { post(); return }
        center.requestAuthorization(options: [.alert, .sound, .badge]) { ok, _ in
            DispatchQueue.main.async {
                self.asked = true
                if ok { post() }
            }
        }
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                withCompletionHandler done: @escaping () -> Void) {
        DispatchQueue.main.async {
            NSApp.activate(ignoringOtherApps: true)
            if self.window.isMiniaturized { self.window.deminiaturize(nil) }
            self.window.makeKeyAndOrderFront(nil)
        }
        done()
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent n: UNNotification,
                                withCompletionHandler done: @escaping (UNNotificationPresentationOptions) -> Void) {
        done([.banner, .sound])
    }

    func applicationDidBecomeActive(_ note: Notification) { clearBadge() }
    func windowDidBecomeKey(_ note: Notification) { clearBadge() }
    func clearBadge() {
        NSApp.dockTile.badgeLabel = nil
        UNUserNotificationCenter.current().removeAllDeliveredNotifications()
    }

    func applicationWillTerminate(_ note: Notification) { stop() }
    func applicationShouldTerminateAfterLastWindowClosed(_ app: NSApplication) -> Bool { true }

    // MARK: web view

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard webView === web else { return }
        pageReady = true
        maybeReveal()
    }

    // links that leave the app open in the default browser
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        if let u = action.request.url, let b = base, u.host != b.host || u.port != b.port, action.targetFrame?.isMainFrame ?? true {
            if u.scheme == "http" || u.scheme == "https" || u.scheme == "mailto" { NSWorkspace.shared.open(u) }
            decisionHandler(.cancel)
            return
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                 for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        if let u = action.request.url { NSWorkspace.shared.open(u) }
        return nil
    }

    // the attach button: files go to the page, folders as paths
    func webView(_ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping ([URL]?) -> Void) {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        panel.canChooseDirectories = true
        panel.canChooseFiles = true
        panel.beginSheetModal(for: window) { r in
            guard r == .OK else { return completionHandler(nil) }
            let isDir = { (u: URL) in (try? u.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true }
            let dirs = panel.urls.filter(isDir)
            if !dirs.isEmpty, let page = self.web as? PageView { page.attachFolders(dirs) }
            let files = panel.urls.filter { !isDir($0) }
            completionHandler(files.isEmpty ? nil : files)
        }
    }

    // confirm(): without this WebKit answers "Cancel" by itself
    func webView(_ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (Bool) -> Void) {
        let a = NSAlert()
        a.messageText = message
        a.addButton(withTitle: "OK")
        a.addButton(withTitle: "Cancel")
        a.beginSheetModal(for: window) { r in completionHandler(r == .alertFirstButtonReturn) }
    }

    func webView(_ webView: WKWebView, runJavaScriptAlertPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping () -> Void) {
        let a = NSAlert()
        a.messageText = message
        a.beginSheetModal(for: window) { _ in completionHandler() }
    }

    @objc func newChat(_ sender: Any?) { web.evaluateJavaScript("newChat()") }
    @objc func reload(_ sender: Any?) { if let b = base { web.load(URLRequest(url: b)) } }
    @objc func openInBrowser(_ sender: Any?) { if let b = base { NSWorkspace.shared.open(b) } }
    @objc func zoomIn(_ sender: Any?) { setZoom(min(web.pageZoom + 0.1, 2.0)) }
    @objc func zoomOut(_ sender: Any?) { setZoom(max(web.pageZoom - 0.1, 0.6)) }
    @objc func zoomReset(_ sender: Any?) { setZoom(1.0) }
    func setZoom(_ z: CGFloat) {
        web.pageZoom = z
        // the top bar grows with the page; the page then reports its buttons again (resize)
        layoutPanes()
    }

    // MARK: menus (the Edit menu is what makes ⌘C / ⌘V work in the web view)

    func buildMenu() {
        let main = NSMenu()
        func menu(_ title: String, _ items: [NSMenuItem]) {
            let top = NSMenuItem()
            let m = NSMenu(title: title)
            items.forEach { m.addItem($0) }
            top.submenu = m
            main.addItem(top)
        }
        func item(_ t: String, _ a: Selector?, _ k: String, _ mods: NSEvent.ModifierFlags = .command) -> NSMenuItem {
            let i = NSMenuItem(title: t, action: a, keyEquivalent: k)
            i.keyEquivalentModifierMask = mods
            return i
        }
        menu("pagurus", [
            item("About pagurus", #selector(NSApplication.orderFrontStandardAboutPanel(_:)), ""),
            .separator(),
            item("Hide pagurus", #selector(NSApplication.hide(_:)), "h"),
            item("Hide Others", #selector(NSApplication.hideOtherApplications(_:)), "h", [.command, .option]),
            item("Show All", #selector(NSApplication.unhideAllApplications(_:)), ""),
            .separator(),
            item("Quit pagurus", #selector(NSApplication.terminate(_:)), "q"),
        ])
        menu("File", [
            item("New Chat", #selector(newChat(_:)), "n"),
            .separator(),
            item("Open in Browser", #selector(openInBrowser(_:)), "o", [.command, .shift]),
            item("Restart pagurus", #selector(restart(_:)), "r", [.command, .shift]),
            .separator(),
            item("Close Window", #selector(NSWindow.performClose(_:)), "w"),
        ])
        menu("Edit", [
            item("Undo", Selector(("undo:")), "z"),
            item("Redo", Selector(("redo:")), "z", [.command, .shift]),
            .separator(),
            item("Cut", #selector(NSText.cut(_:)), "x"),
            item("Copy", #selector(NSText.copy(_:)), "c"),
            item("Paste", #selector(NSText.paste(_:)), "v"),
            item("Select All", #selector(NSText.selectAll(_:)), "a"),
        ])
        menu("View", [
            item("Reload", #selector(reload(_:)), "r"),
            .separator(),
            item("Browser Panel", #selector(toggleBrowser(_:)), "b", [.command, .shift]),
            .separator(),
            item("Actual Size", #selector(zoomReset(_:)), "0"),
            item("Zoom In", #selector(zoomIn(_:)), "+"),
            item("Zoom Out", #selector(zoomOut(_:)), "-"),
            .separator(),
            item("Enter Full Screen", #selector(NSWindow.toggleFullScreen(_:)), "f", [.command, .control]),
        ])
        menu("Window", [
            item("Minimize", #selector(NSWindow.performMiniaturize(_:)), "m"),
            item("Zoom", #selector(NSWindow.performZoom(_:)), ""),
        ])
        NSApp.mainMenu = main
    }
}

let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()
