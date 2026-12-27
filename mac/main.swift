// AirMic für macOS: Der Mac als kabelloses Mikrofon für den Linux-PC.

import AppKit
import Combine
import SwiftUI

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private let sender = Sender()
    private let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    private var window: NSWindow?
    private var changes: AnyCancellable?

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.mainMenu = mainMenu()
        let menu = NSMenu()
        menu.delegate = self
        item.menu = menu
        changes = sender.objectWillChange.receive(on: DispatchQueue.main).sink { [weak self] in self?.showState() }
        showState()
        // Beim Anmelden still in die Menüleiste, sonst mit Fenster.
        let event = NSAppleEventManager.shared().currentAppleEvent
        let atLogin = event?.paramDescriptor(forKeyword: keyAEPropData)?.enumCodeValue == keyAELaunchedAsLogInItem
        if !atLogin { showWindow() }
    }

    func applicationShouldHandleReopen(_ app: NSApplication, hasVisibleWindows: Bool) -> Bool {
        showWindow()
        return false
    }

    func applicationShouldTerminate(_ app: NSApplication) -> NSApplication.TerminateReply {
        sender.quit { app.reply(toApplicationShouldTerminate: true) }
        return .terminateLater
    }

    private var shown = ""

    private func showState() {
        // Der Pegel ändert sich ständig, das Symbol nur selten.
        guard shown != sender.symbol + sender.title else { return }
        shown = sender.symbol + sender.title
        item.button?.image = NSImage(systemSymbolName: sender.symbol, accessibilityDescription: "AirMic")
        item.button?.appearsDisabled = sender.link != .connected
        item.button?.toolTip = "AirMic: \(sender.title)"
    }

    @objc private func showWindow() {
        if window == nil {
            let content = NSHostingController(rootView: ContentView(sender: sender))
            // Das Fenster wächst und schrumpft mit dem Inhalt.
            content.sizingOptions = .preferredContentSize
            let window = NSWindow(contentViewController: content)
            window.title = "AirMic"
            window.styleMask = [.titled, .closable]
            window.isReleasedWhenClosed = false
            window.center()
            self.window = window
        }
        NSApp.activate(ignoringOtherApps: true)
        window?.makeKeyAndOrderFront(nil)
    }

    // MARK: Menüs

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        menu.addItem(withTitle: sender.title, action: nil, keyEquivalent: "")
        menu.addItem(.separator())
        if sender.link != .unpaired {
            add(menu, "Eingeschaltet", #selector(toggleEnabled), checked: sender.enabled)
            if sender.enabled { add(menu, "Stumm", #selector(toggleMuted), checked: sender.muted) }
            if sender.link == .standby { add(menu, "Jetzt übernehmen", #selector(takeOver)) }
            menu.addItem(.separator())
        }
        add(menu, "Fenster öffnen", #selector(showWindow))
        menu.addItem(withTitle: "AirMic beenden", action: #selector(NSApplication.terminate), keyEquivalent: "q")
    }

    private func add(_ menu: NSMenu, _ title: String, _ action: Selector, checked: Bool = false) {
        let entry = menu.addItem(withTitle: title, action: action, keyEquivalent: "")
        entry.target = self
        entry.state = checked ? .on : .off
    }

    @objc private func toggleEnabled() { sender.setEnabled(!sender.enabled) }
    @objc private func toggleMuted() { sender.setMuted(!sender.muted) }
    @objc private func takeOver() { sender.takeOverNow() }

    /// Unsichtbar, weil AirMic nur in der Menüleiste lebt. Ohne sie ginge aber Cmd+V im Fenster nicht.
    private func mainMenu() -> NSMenu {
        let main = NSMenu()
        let app = NSMenu(), edit = NSMenu(title: "Bearbeiten")
        app.addItem(withTitle: "Fenster schließen", action: #selector(NSWindow.performClose), keyEquivalent: "w")
        app.addItem(withTitle: "AirMic beenden", action: #selector(NSApplication.terminate), keyEquivalent: "q")
        edit.addItem(withTitle: "Ausschneiden", action: #selector(NSText.cut), keyEquivalent: "x")
        edit.addItem(withTitle: "Kopieren", action: #selector(NSText.copy), keyEquivalent: "c")
        edit.addItem(withTitle: "Einfügen", action: #selector(NSText.paste), keyEquivalent: "v")
        edit.addItem(withTitle: "Alles auswählen", action: #selector(NSText.selectAll), keyEquivalent: "a")
        for menu in [app, edit] {
            let entry = NSMenuItem()
            entry.submenu = menu
            main.addItem(entry)
        }
        return main
    }
}

let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
app.setActivationPolicy(.accessory)
app.run()
