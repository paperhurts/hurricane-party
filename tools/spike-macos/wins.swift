// wins.swift [owner-name]: the displays, and every window of the player as the
// window server has it, front to back. docs/spike-macos.md stage 0.
//
//   swiftc -O tools/spike-macos/wins.swift -o /tmp/wins && /tmp/wins
//
// Bounds are in points, from the top left of the first display, which is the
// space CGEvent and CGWindowList both use. Reading them needs no permission;
// a window's title does (Screen Recording), so it is printed only when given.
import AppKit
import CoreGraphics

let owner = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "hurricane-party"

for (i, s) in NSScreen.screens.enumerated() {
    let id = s.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as! CGDirectDisplayID
    let b = CGDisplayBounds(id)
    let mode = CGDisplayCopyDisplayMode(id)
    print("display \(i): bounds \(b.origin.x),\(b.origin.y) \(b.width)x\(b.height) pt, "
        + "scale \(s.backingScaleFactor), pixels \(mode?.pixelWidth ?? 0)x\(mode?.pixelHeight ?? 0), "
        + "refresh \(mode?.refreshRate ?? 0), work (bottom-left origin) \(s.visibleFrame), "
        + "safe area top \(s.safeAreaInsets.top)")
}

let all = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as! [[String: Any]]
var n = 0
for w in all where (w[kCGWindowOwnerName as String] as? String) == owner {
    let b = CGRect(dictionaryRepresentation: w[kCGWindowBounds as String] as! CFDictionary)!
    if b.width < 2 || b.height < 2 { continue }
    let on = (w[kCGWindowIsOnscreen as String] as? Bool) ?? false
    let layer = w[kCGWindowLayer as String] as! Int
    let id = w[kCGWindowNumber as String] as! Int
    let alpha = (w[kCGWindowAlpha as String] as? Double) ?? 1
    let title = (w[kCGWindowName as String] as? String) ?? "(no title given)"
    print("window \(id): \(Int(b.minX)),\(Int(b.minY)) \(Int(b.width))x\(Int(b.height)) "
        + "layer \(layer) onscreen \(on) alpha \(alpha) \(title)")
    n += 1
}
print("\(n) windows of \(owner)")
