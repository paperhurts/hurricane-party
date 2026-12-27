// native.swift: the least a drag can cost on this Mac, to hold stage 1's
// numbers against. One borderless window the size of a classic one that puts
// itself under the pointer on every drag event: no web page, no engine, no
// neighbours. `stage1 native 1` measures it as it measures the app.
import AppKit

final class Mover: NSView {
    var from = NSPoint.zero, origin = NSPoint.zero
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) { from = NSEvent.mouseLocation; origin = window!.frame.origin }
    override func mouseDragged(with event: NSEvent) {
        let p = NSEvent.mouseLocation
        window!.setFrame(NSRect(origin: NSPoint(x: origin.x + p.x - from.x, y: origin.y + p.y - from.y), size: window!.frame.size), display: true)
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let h = NSScreen.screens[0].frame.height
let w = NSWindow(contentRect: NSRect(x: 120, y: h - 236, width: 275, height: 116), styleMask: [.borderless], backing: .buffered, defer: false)
w.backgroundColor = .systemTeal
w.contentView = Mover()
w.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
DispatchQueue.main.asyncAfter(deadline: .now() + 120) { exit(0) }
app.run()
