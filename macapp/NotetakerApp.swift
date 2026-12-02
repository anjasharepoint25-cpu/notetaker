// Notetaker.app: a small Mac app that starts the Notetaker server in the
// background, shows it in its own window, and stops it again on Quit.
//
// The project folder is read from the "NotetakerProjectDir" key in Info.plist
// (written by macapp/make_app.sh).

import AppKit
import Foundation
import WebKit

let port = 8765
let pageURL = URL(string: "http://127.0.0.1:\(port)")!
let busyStates: Set<String> = ["recording", "queued", "waiting", "transcribing", "minutes"]

/// Synchronous GET with a short timeout; nil when the server isn't answering.
func fetch(_ path: String, timeout: TimeInterval = 1.0) -> Data? {
    var request = URLRequest(url: pageURL.appendingPathComponent(path))
    request.timeoutInterval = timeout
    var result: Data?
    let done = DispatchSemaphore(value: 0)
    URLSession.shared.dataTask(with: request) { data, response, _ in
        if let http = response as? HTTPURLResponse, http.statusCode == 200 { result = data }
        done.signal()
    }.resume()
    _ = done.wait(timeout: .now() + timeout + 0.5)
    return result
}

func serverIsRunning() -> Bool { fetch("api/settings") != nil }

let startingPage = """
<html><head><meta name="color-scheme" content="light dark"></head>
<body style="font: 13px -apple-system; color: GrayText; display: flex; height: 100vh;
margin: 0; align-items: center; justify-content: center; background: Canvas">
Starting Notetaker…</body></html>
"""

/// The empty strip along the top of the window: drag it to move the window,
/// double-click it to zoom, like a normal title bar.
final class TitleStrip: NSView {
    override var mouseDownCanMoveWindow: Bool { true }
    override func mouseDown(with event: NSEvent) {
        if event.clickCount == 2 { window?.performZoom(nil) } else { window?.performDrag(with: event) }
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, WKNavigationDelegate, WKUIDelegate,
    WKDownloadDelegate, WKScriptMessageHandler {
    var server: Process?
    var quitting = false
    var ready = false
    var window: NSWindow!
    var web: WKWebView!

    func applicationDidFinishLaunching(_ notification: Notification) {
        buildMenu()
        buildWindow()
        if serverIsRunning() {  // already started (e.g. from Start Notetaker.command)
            ready = true
            openPage()
            return
        }
        startServer()
    }

    // Clicking the Dock icon brings the window back.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        window.makeKeyAndOrderFront(nil)
        return true
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard server != nil, meetingIsBusy() else { return .terminateNow }
        let alert = NSAlert()
        alert.messageText = "A meeting is still being recorded or processed"
        alert.informativeText = "If you quit now, it stops halfway. A recording is saved and "
            + "finished the next time you open Notetaker."
        alert.addButton(withTitle: "Keep Notetaker open")
        alert.addButton(withTitle: "Quit anyway")
        NSApp.activate(ignoringOtherApps: true)
        return alert.runModal() == .alertFirstButtonReturn ? .terminateCancel : .terminateNow
    }

    func applicationWillTerminate(_ notification: Notification) {
        quitting = true
        guard let server = server, server.isRunning else { return }
        server.interrupt()  // same as Ctrl-C: saves an active recording
        let deadline = Date().addingTimeInterval(15)
        while server.isRunning && Date() < deadline { usleep(100_000) }
        if server.isRunning { server.terminate() }
    }

    // MARK: -

    func projectDir() -> URL? {
        guard let path = Bundle.main.object(forInfoDictionaryKey: "NotetakerProjectDir") as? String
        else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
    }

    func startServer() {
        guard let dir = projectDir() else { return fatal("The app was built without its folder.") }
        let python = dir.appendingPathComponent(".venv/bin/python")
        guard FileManager.default.isExecutableFile(atPath: python.path) else {
            return fatal("Notetaker isn't set up yet. Open the Notetaker Apps folder, "
                + "double-click 'Start Notetaker.command' once, then open this app again.")
        }
        let home = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Notetaker")
        try? FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        let logURL = home.appendingPathComponent("notetaker.log")
        FileManager.default.createFile(atPath: logURL.path, contents: nil)
        let log = try? FileHandle(forWritingTo: logURL)

        let process = Process()
        process.executableURL = python
        process.arguments = ["-m", "notetaker.app"]
        process.currentDirectoryURL = dir
        var env = ProcessInfo.processInfo.environment
        env["NOTETAKER_NO_BROWSER"] = "1"
        env["NOTETAKER_APP"] = "1"
        // apps opened from the Dock get a bare PATH; ffmpeg usually lives in Homebrew
        env["PATH"] = "/opt/homebrew/bin:/usr/local/bin:" + (env["PATH"] ?? "/usr/bin:/bin")
        process.environment = env
        process.standardInput = Pipe()
        process.standardOutput = log
        process.standardError = log
        process.terminationHandler = { [weak self] proc in
            DispatchQueue.main.async {
                guard let self = self, !self.quitting else { return }
                self.fatal("Notetaker stopped unexpectedly (code \(proc.terminationStatus)). "
                    + "Details are in Notetaker/notetaker.log in your home folder.")
            }
        }
        do { try process.run() } catch {
            return fatal("Notetaker could not start: \(error.localizedDescription)")
        }
        server = process

        DispatchQueue.global().async {
            for _ in 0..<240 {  // up to 60 s (first start loads a lot)
                if serverIsRunning() {
                    DispatchQueue.main.async {
                        self.ready = true
                        self.openPage()
                    }
                    return
                }
                if !process.isRunning { return }
                usleep(250_000)
            }
            DispatchQueue.main.async { self.fatal("Notetaker took too long to start.") }
        }
    }

    func meetingIsBusy() -> Bool {
        guard let data = fetch("api/meetings", timeout: 2),
              let list = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]]
        else { return false }
        return list.contains { busyStates.contains($0["status"] as? String ?? "") }
    }

    @objc func openPage() {
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        if ready { web.load(URLRequest(url: pageURL)) }
    }

    @objc func reload() { if ready { web.reload() } }

    // MARK: - Window

    func buildWindow() {
        let config = WKWebViewConfiguration()
        // "Copy text" button: put the text on the Mac clipboard directly
        config.userContentController.add(self, name: "copy")
        config.userContentController.addUserScript(WKUserScript(source: """
            navigator.clipboard.writeText = t => {
              window.webkit.messageHandlers.copy.postMessage(String(t));
              return Promise.resolve();
            };
            """, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        let frame = NSRect(x: 0, y: 0, width: 1200, height: 800)
        web = WKWebView(frame: frame, configuration: config)
        web.navigationDelegate = self
        web.uiDelegate = self
        web.setValue(false, forKey: "drawsBackground")  // let the sidebar material show through
        web.autoresizingMask = [.width, .height]
        web.loadHTMLString(startingPage, baseURL: nil)

        // frosted sidebar material behind the page (the page paints its own main area)
        let material = NSVisualEffectView(frame: frame)
        material.material = .sidebar
        material.blendingMode = .behindWindow
        material.state = .followsWindowActiveState
        material.autoresizingMask = [.width, .height]
        material.addSubview(web)
        let strip = TitleStrip(frame: NSRect(x: 0, y: frame.height - 40, width: frame.width, height: 40))
        strip.autoresizingMask = [.width, .minYMargin]
        material.addSubview(strip)

        window = NSWindow(contentRect: frame,
                          styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                          backing: .buffered, defer: false)
        window.title = "Notetaker"
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.minSize = NSSize(width: 760, height: 520)
        window.contentView = material
        window.center()
        window.setFrameAutosaveName("NotetakerMain")
        window.isReleasedWhenClosed = false
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func userContentController(_ controller: WKUserContentController,
                               didReceive message: WKScriptMessage) {
        guard let text = message.body as? String else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    // Download buttons save to Downloads; links to other websites open in the browser.
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url else { return decisionHandler(.allow) }
        if url.path.contains("/download/") { return decisionHandler(.download) }
        if let host = url.host, host != "127.0.0.1", host != "localhost" {
            NSWorkspace.shared.open(url)
            return decisionHandler(.cancel)
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse,
                 decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void) {
        let disposition = (response.response as? HTTPURLResponse)?
            .value(forHTTPHeaderField: "Content-Disposition") ?? ""
        decisionHandler(disposition.hasPrefix("attachment") || !response.canShowMIMEType
                        ? .download : .allow)
    }

    func webView(_ webView: WKWebView, navigationAction: WKNavigationAction,
                 didBecome download: WKDownload) { download.delegate = self }

    func webView(_ webView: WKWebView, navigationResponse: WKNavigationResponse,
                 didBecome download: WKDownload) { download.delegate = self }

    var savedFiles: [ObjectIdentifier: URL] = [:]

    func download(_ download: WKDownload, decideDestinationUsing response: URLResponse,
                  suggestedFilename: String, completionHandler: @escaping (URL?) -> Void) {
        let folder = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask)[0]
        let name = suggestedFilename as NSString
        var target = folder.appendingPathComponent(suggestedFilename)
        var n = 2
        while FileManager.default.fileExists(atPath: target.path) {
            let base = name.deletingPathExtension, ext = name.pathExtension
            target = folder.appendingPathComponent(ext.isEmpty ? "\(base) \(n)" : "\(base) \(n).\(ext)")
            n += 1
        }
        savedFiles[ObjectIdentifier(download)] = target
        completionHandler(target)
    }

    func downloadDidFinish(_ download: WKDownload) {
        if let url = savedFiles.removeValue(forKey: ObjectIdentifier(download)) {
            NSWorkspace.shared.activateFileViewerSelecting([url])  // show it in Finder
        }
    }

    func download(_ download: WKDownload, didFailWithError error: Error, resumeData: Data?) {
        savedFiles.removeValue(forKey: ObjectIdentifier(download))
        showMessage("The file could not be saved: \(error.localizedDescription)")
    }

    // Pop-up messages, yes/no questions and "choose a file" from the page.
    func webView(_ webView: WKWebView, runJavaScriptAlertPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping () -> Void) {
        showMessage(message)
        completionHandler()
    }

    func webView(_ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo,
                 completionHandler: @escaping (Bool) -> Void) {
        let alert = NSAlert()
        alert.messageText = message
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        completionHandler(alert.runModal() == .alertFirstButtonReturn)
    }

    func webView(_ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters,
                 initiatedByFrame frame: WKFrameInfo,
                 completionHandler: @escaping ([URL]?) -> Void) {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        panel.canChooseDirectories = false
        panel.beginSheetModal(for: window) { result in
            completionHandler(result == .OK ? panel.urls : nil)
        }
    }

    func showMessage(_ message: String) {
        let alert = NSAlert()
        alert.messageText = message
        alert.runModal()
    }

    func fatal(_ message: String) {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = "Notetaker"
        alert.informativeText = message
        NSApp.activate(ignoringOtherApps: true)
        alert.runModal()
        NSApp.terminate(nil)
    }

    func buildMenu() {
        let main = NSMenu()
        let appItem = NSMenuItem()
        main.addItem(appItem)
        let appMenu = NSMenu()
        appMenu.addItem(withTitle: "Quit Notetaker",
                        action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        appItem.submenu = appMenu

        // Edit menu: makes Cmd-C / Cmd-V / Cmd-A / Cmd-Z work in text boxes
        let editItem = NSMenuItem()
        main.addItem(editItem)
        let edit = NSMenu(title: "Edit")
        edit.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
        edit.addItem(withTitle: "Redo", action: Selector(("redo:")), keyEquivalent: "Z")
        edit.addItem(.separator())
        edit.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)),
                     keyEquivalent: "a")
        editItem.submenu = edit

        let viewItem = NSMenuItem()
        main.addItem(viewItem)
        let view = NSMenu(title: "View")
        view.addItem(withTitle: "Reload", action: #selector(reload), keyEquivalent: "r")
        viewItem.submenu = view

        let windowItem = NSMenuItem()
        main.addItem(windowItem)
        let windowMenu = NSMenu(title: "Window")
        windowMenu.addItem(withTitle: "Minimize", action: #selector(NSWindow.miniaturize(_:)),
                           keyEquivalent: "m")
        windowMenu.addItem(withTitle: "Close", action: #selector(NSWindow.performClose(_:)),
                           keyEquivalent: "w")
        windowItem.submenu = windowMenu
        NSApp.mainMenu = main
    }
}

let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()
