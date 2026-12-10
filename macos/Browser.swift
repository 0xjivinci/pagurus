// The built-in browser: a panel on the right of the window that pagurus's browser tool
// drives, step by step, while you watch. "Take over" pauses pagurus and the page is yours;
// "Hand back" lets it go on. Its cookies and logins live in a store of their own, apart
// from the chat page.

import Cocoa
import WebKit

final class BrowserPanel: NSView, WKNavigationDelegate, WKUIDelegate, NSTextFieldDelegate {
    let web: WKWebView
    private let bar = NSView()
    private let address = NSTextField()
    private let note = NSTextField(labelWithString: "")
    private let takeBtn = NSButton(title: "Take over", target: nil, action: nil)
    private let backBtn = NSButton()
    private let fwdBtn = NSButton()
    private let reloadBtn = NSButton()
    private let closeBtn = NSButton()
    private let line = NSView()
    private let edge = NSView()
    /// Who drives: pagurus (its steps run) or the person (its steps are refused).
    private(set) var userHasControl = false
    /// pagurus did something in the last few seconds: show it.
    private var lastStep = Date.distantPast
    private var loadWaiters: [(Bool, String?) -> Void] = []
    private var lastError: String?
    var onClose: (() -> Void)?

    static let barHeight: CGFloat = 52

    override init(frame: NSRect) {
        let cfg = WKWebViewConfiguration()
        if #available(macOS 14.0, *) {
            // a store of its own: logins made here stay, and never mix with the chat page's
            cfg.websiteDataStore = WKWebsiteDataStore(forIdentifier: UUID(uuidString: "6A1D2C3E-9B7F-4E21-8C55-70A9D1E2B3F4")!)
        }
        cfg.preferences.setValue(true, forKey: "developerExtrasEnabled")
        web = WKWebView(frame: .zero, configuration: cfg)
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor

        web.navigationDelegate = self
        web.uiDelegate = self
        web.allowsBackForwardNavigationGestures = true
        addSubview(web)

        addSubview(bar)
        edge.wantsLayer = true
        addSubview(edge)
        line.wantsLayer = true
        bar.addSubview(line)

        func icon(_ b: NSButton, _ symbol: String, _ tip: String, _ sel: Selector) {
            b.bezelStyle = .texturedRounded
            b.isBordered = false
            b.image = NSImage(systemSymbolName: symbol, accessibilityDescription: tip)
            b.toolTip = tip
            b.target = self
            b.action = sel
            bar.addSubview(b)
        }
        icon(backBtn, "chevron.left", "Back", #selector(goBack))
        icon(fwdBtn, "chevron.right", "Forward", #selector(goForward))
        icon(reloadBtn, "arrow.clockwise", "Reload", #selector(reloadPage))
        icon(closeBtn, "xmark", "Close the browser panel (⌘⇧B)", #selector(closePanel))

        address.placeholderString = "Address"
        address.font = NSFont.monospacedSystemFont(ofSize: 11.5, weight: .regular)
        address.bezelStyle = .roundedBezel
        address.focusRingType = .none
        address.lineBreakMode = .byTruncatingTail
        address.cell?.usesSingleLineMode = true
        address.delegate = self
        address.target = self
        address.action = #selector(addressEntered)
        bar.addSubview(address)

        note.font = NSFont.systemFont(ofSize: 11.5, weight: .medium)
        note.textColor = .secondaryLabelColor
        note.lineBreakMode = .byTruncatingTail
        bar.addSubview(note)

        takeBtn.bezelStyle = .rounded
        takeBtn.controlSize = .small
        takeBtn.font = NSFont.systemFont(ofSize: 11.5, weight: .medium)
        takeBtn.target = self
        takeBtn.action = #selector(toggleControl)
        bar.addSubview(takeBtn)

        showNote()
        updateColors()
        layoutParts()
        Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in self?.showNote() }
        web.loadHTMLString(Self.blank, baseURL: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    static let blank = """
    <html><meta name="color-scheme" content="light dark"><body style="font:13px -apple-system;color:#888;display:grid;place-items:center;height:90vh;margin:0">
    <div style="text-align:center;max-width:300px;line-height:1.5">Ask pagurus to open a page, or type an address above.<br>
    You can take over at any time.</div></body></html>
    """

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        updateColors()
    }

    private func updateColors() {
        effectiveAppearance.performAsCurrentDrawingAppearance {
            layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
            line.layer?.backgroundColor = NSColor.separatorColor.cgColor
            edge.layer?.backgroundColor = NSColor.separatorColor.cgColor
        }
    }

    override func resizeSubviews(withOldSize oldSize: NSSize) { layoutParts() }

    private func layoutParts() {
        let b = bounds, h = Self.barHeight
        edge.frame = NSRect(x: 0, y: 0, width: 1, height: b.height)
        bar.frame = NSRect(x: 1, y: b.height - h, width: b.width - 1, height: h)
        web.frame = NSRect(x: 1, y: 0, width: b.width - 1, height: b.height - h)
        line.frame = NSRect(x: 0, y: 0, width: bar.bounds.width, height: 1)
        let y: CGFloat = 14, s: CGFloat = 24
        backBtn.frame = NSRect(x: 10, y: y, width: s, height: s)
        fwdBtn.frame = NSRect(x: 36, y: y, width: s, height: s)
        reloadBtn.frame = NSRect(x: 62, y: y, width: s, height: s)
        closeBtn.frame = NSRect(x: bar.bounds.width - 34, y: y, width: s, height: s)
        takeBtn.sizeToFit()
        let tw = max(takeBtn.frame.width, 84)
        takeBtn.frame = NSRect(x: closeBtn.frame.minX - 8 - tw, y: y, width: tw, height: s)
        let noteW: CGFloat = bar.bounds.width > 620 ? 150 : 0
        note.isHidden = noteW == 0
        note.frame = NSRect(x: takeBtn.frame.minX - 8 - noteW, y: y + 4, width: noteW, height: 16)
        let ax: CGFloat = 94
        address.frame = NSRect(x: ax, y: y, width: max(80, (noteW > 0 ? note.frame.minX : takeBtn.frame.minX) - 10 - ax), height: s)
    }

    // MARK: who drives

    private func showNote() {
        if userHasControl {
            note.stringValue = "You have control"
            note.textColor = .controlAccentColor
            takeBtn.title = "Hand back"
        } else if Date().timeIntervalSince(lastStep) < 4 {
            note.stringValue = "pagurus is browsing…"
            note.textColor = .labelColor
            takeBtn.title = "Take over"
        } else {
            note.stringValue = "pagurus can use this"
            note.textColor = .secondaryLabelColor
            takeBtn.title = "Take over"
        }
        backBtn.isEnabled = web.canGoBack
        fwdBtn.isEnabled = web.canGoForward
    }

    @objc private func toggleControl() {
        userHasControl.toggle()
        showNote()
        layoutParts()
        if userHasControl { window?.makeFirstResponder(web) }
    }

    @objc private func goBack() { web.goBack() }
    @objc private func goForward() { web.goForward() }
    @objc private func reloadPage() { web.reload() }
    @objc private func closePanel() { onClose?() }

    @objc private func addressEntered() {
        let t = address.stringValue.trimmingCharacters(in: .whitespaces)
        guard !t.isEmpty, let u = Self.url(from: t) else { return }
        load(u)
        window?.makeFirstResponder(web)
    }

    static func url(from t: String) -> URL? {
        if t.hasPrefix("/") { return URL(fileURLWithPath: t) }
        if t.contains("://") { return URL(string: t) }
        if t.hasPrefix("localhost") || t.hasPrefix("127.") { return URL(string: "http://" + t) }
        if t.contains(".") && !t.contains(" ") { return URL(string: "https://" + t) }
        var c = URLComponents(string: "https://duckduckgo.com/")!
        c.queryItems = [URLQueryItem(name: "q", value: t)]
        return c.url
    }

    private func load(_ u: URL) {
        if u.isFileURL {
            web.loadFileURL(u, allowingReadAccessTo: u.deletingLastPathComponent())
        } else {
            web.load(URLRequest(url: u))
        }
    }

    // MARK: steps from pagurus (answer: ok + a JSON value, or an error text)

    func step(_ op: String, _ arg: Any?, _ done: @escaping (Bool, Any) -> Void) {
        if userHasControl && op != "show" && op != "hide" && op != "url" {
            done(false, "the user has taken over the browser panel; wait for them to hand it back, or ask them what they did")
            return
        }
        lastStep = Date()
        showNote()
        switch op {
        case "navigate":
            guard let s = arg as? String, let u = Self.url(from: s) else { return done(false, "bad address") }
            lastError = nil
            load(u)
            waitLoad(45) { ok, err in
                if ok { self.pause(0.6) { done(true, self.web.url?.absoluteString ?? s) } }
                else { done(false, "couldn't open \(s): \(err ?? "it didn't load")") }
            }
        case "eval":
            guard let js = arg as? String else { return done(false, "no script") }
            web.evaluateJavaScript(js) { v, e in
                if let e = e { done(false, "script error: \(e.localizedDescription)") } else { done(true, v ?? NSNull()) }
            }
        case "settle":
            let secs = (arg as? Double) ?? 10
            pause(0.35) {
                if self.web.isLoading { self.waitLoad(secs) { _, _ in self.pause(0.6) { done(true, true) } } }
                else { self.pause(0.4) { done(true, true) } }
            }
        case "back":
            guard web.canGoBack else { return done(false, "there is no earlier page") }
            web.goBack()
            pause(0.3) { self.waitLoad(20) { _, _ in self.pause(0.5) { done(true, true) } } }
        case "url":
            done(true, web.url?.absoluteString ?? "")
        case "snapshot":
            web.takeSnapshot(with: nil) { img, e in
                guard let img = img, let tiff = img.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff),
                      let jpg = rep.representation(using: .jpeg, properties: [.compressionFactor: 0.75]) else {
                    return done(false, "couldn't take a screenshot: \(e?.localizedDescription ?? "?")")
                }
                done(true, jpg.base64EncodedString())
            }
        case "pdf":
            web.createPDF { r in
                switch r {
                case .success(let d): done(true, d.base64EncodedString())
                case .failure(let e): done(false, "couldn't make a PDF: \(e.localizedDescription)")
                }
            }
        default:
            done(false, "unknown step \(op)")
        }
    }

    private func pause(_ s: Double, _ then: @escaping () -> Void) {
        DispatchQueue.main.asyncAfter(deadline: .now() + s, execute: then)
    }

    private func waitLoad(_ secs: Double, _ then: @escaping (Bool, String?) -> Void) {
        var fired = false
        let once: (Bool, String?) -> Void = { ok, e in if !fired { fired = true; then(ok, e) } }
        loadWaiters.append(once)
        pause(secs) { once(!self.web.isLoading, self.web.isLoading ? "it took over \(Int(secs)) s" : nil) }
    }

    private func finishLoad(_ ok: Bool, _ err: String?) {
        let w = loadWaiters
        loadWaiters = []
        w.forEach { $0(ok, err) }
        address.stringValue = web.url?.isFileURL == true ? (web.url?.path ?? "") : (web.url?.absoluteString ?? "")
        if web.url?.absoluteString == "about:blank" { address.stringValue = "" }
        showNote()
    }

    // MARK: navigation

    func webView(_ w: WKWebView, didCommit navigation: WKNavigation!) {
        address.stringValue = w.url?.absoluteString == "about:blank" ? "" : (w.url?.absoluteString ?? "")
    }

    func webView(_ w: WKWebView, didFinish navigation: WKNavigation!) { finishLoad(true, nil) }

    func webView(_ w: WKWebView, didFail navigation: WKNavigation!, withError e: Error) {
        finishLoad(false, e.localizedDescription)
    }

    func webView(_ w: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError e: Error) {
        finishLoad(false, e.localizedDescription)
    }

    /// Only web pages and local files; other schemes (mailto:, apps) go to macOS when you click them.
    func webView(_ w: WKWebView, decidePolicyFor a: WKNavigationAction, decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let u = a.request.url, let scheme = u.scheme?.lowercased() else { return decisionHandler(.cancel) }
        if ["http", "https", "file", "about", "data", "blob"].contains(scheme) { return decisionHandler(.allow) }
        if a.navigationType == .linkActivated && userHasControl { NSWorkspace.shared.open(u) }
        decisionHandler(.cancel)
    }

    /// target=_blank and window.open: stay in this one panel.
    func webView(_ w: WKWebView, createWebViewWith c: WKWebViewConfiguration, for a: WKNavigationAction,
                 windowFeatures: WKWindowFeatures) -> WKWebView? {
        if let u = a.request.url { w.load(URLRequest(url: u)) }
        return nil
    }

    func webView(_ w: WKWebView, runJavaScriptAlertPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping () -> Void) {
        guard let win = window else { return completionHandler() }
        let a = NSAlert()
        a.messageText = message
        a.beginSheetModal(for: win) { _ in completionHandler() }
    }

    func webView(_ w: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (Bool) -> Void) {
        guard let win = window else { return completionHandler(false) }
        let a = NSAlert()
        a.messageText = message
        a.addButton(withTitle: "OK")
        a.addButton(withTitle: "Cancel")
        a.beginSheetModal(for: win) { r in completionHandler(r == .alertFirstButtonReturn) }
    }

    func webView(_ w: WKWebView, runOpenPanelWith p: WKOpenPanelParameters, initiatedByFrame f: WKFrameInfo,
                 completionHandler: @escaping ([URL]?) -> Void) {
        guard let win = window else { return completionHandler(nil) }
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = p.allowsMultipleSelection
        panel.beginSheetModal(for: win) { r in completionHandler(r == .OK ? panel.urls : nil) }
    }
}
