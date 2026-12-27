// cover.swift: another app, over the whole of the first display, until it is
// ended. `cover min` clicks the minimise button of the app's Main instead.
import AppKit
import CoreGraphics

if CommandLine.arguments.contains("min") {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    let classic = all.filter { ($0[kCGWindowOwnerName as String] as? String) == "hurricane-party" }
        .map { CGRect(dictionaryRepresentation: $0[kCGWindowBounds as String] as! CFDictionary)! }
        .filter { $0.width == 275 }.sorted { $0.minY < $1.minY }
    guard let m = classic.first else { print("no Main on the screen"); exit(2) }
    let p = CGPoint(x: m.minX + 213, y: m.minY + 7), s = CGEventSource(stateID: .hidSystemState)
    for t in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
        CGEvent(mouseEventSource: s, mouseType: t, mouseCursorPosition: p, mouseButton: .left)!.post(tap: .cghidEventTap)
        usleep(100_000)
    }
    exit(0)
}
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let w = NSWindow(contentRect: NSScreen.screens[0].frame, styleMask: [.titled], backing: .buffered, defer: false)
w.title = "cover"
w.backgroundColor = .systemOrange
w.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
DispatchQueue.main.asyncAfter(deadline: .now() + 300) { exit(0) }
app.run()
