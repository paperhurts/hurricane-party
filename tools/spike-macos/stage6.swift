// stage6.swift [name]: docs/spike-macos.md stages 5 and 6, the edges of a
// display and two displays at different scales. Drags the docked group past
// each edge, on to the second display, on to the seam and back, and says where
// every window is after each drag against where the pointer says it should be.
// Everything is in points.
import AppKit
import CoreGraphics

setvbuf(stdout, nil, _IOLBF, 0)
let tag = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "run"
let owner = "hurricane-party"
func pause(_ s: Double) { usleep(UInt32(s * 1e6)) }

func displays() -> [(id: CGDirectDisplayID, b: CGRect, scale: Double)] {
    var ids = [CGDirectDisplayID](repeating: 0, count: 8), n: UInt32 = 0
    CGGetActiveDisplayList(8, &ids, &n)
    return ids.prefix(Int(n)).map { id in
        let m = CGDisplayCopyDisplayMode(id)
        return (id, CGDisplayBounds(id), m.map { Double($0.pixelWidth) / Double(max(1, $0.width)) } ?? 0)
    }
}

func frames() -> [Int: CGRect] {
    let all = CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    var at: [Int: CGRect] = [:]
    for w in all where (w[kCGWindowOwnerName as String] as? String) == owner {
        at[w[kCGWindowNumber as String] as! Int] = CGRect(dictionaryRepresentation: w[kCGWindowBounds as String] as! CFDictionary)!
    }
    return at
}
func onScreen() -> Set<Int> {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    return Set(all.map { $0[kCGWindowNumber as String] as! Int })
}

for d in displays() { print("display \(d.id): \(d.b) at \(d.scale)x") }
let shown = onScreen()
let ids = frames().filter { shown.contains($0.key) && $0.value.width == 275 }.sorted { $0.value.minY < $1.value.minY }.map { $0.key }
guard ids.count == 3 else { print("\(ids.count) classic windows on the screen, wanted 3"); for f in frames() { print("  \(f)") }; exit(2) }

func r(_ b: CGRect?) -> String { b.map { "\(Int($0.minX)),\(Int($0.minY)) \(Int($0.width))x\(Int($0.height))" } ?? "gone" }
var wrong = 0, told = 0
func look(_ what: String, _ want: CGPoint?) {
    let at = frames(), b = ids.map { at[$0] ?? .null }
    let flush = b[0].minX == b[1].minX && b[1].minX == b[2].minX && b[0].maxY == b[1].minY && b[1].maxY == b[2].minY
    let there = want.map { $0.x == b[0].minX && $0.y == b[0].minY } ?? true
    if !flush || !there { wrong += 1 }
    print("\(what): \(b.map { r($0) }.joined(separator: " | "))  \(flush ? "together" : "APART")"
        + (want.map { there ? ", where the pointer left it" : ", WANTED \(Int($0.x)),\(Int($0.y))" } ?? ""))
}

let source = CGEventSource(stateID: .hidSystemState)
func post(_ t: CGEventType, _ p: CGPoint) {
    let e = CGEvent(mouseEventSource: source, mouseType: t, mouseCursorPosition: p, mouseButton: .left)!
    if t == .leftMouseDown || t == .leftMouseUp { e.setIntegerValueField(.mouseEventClickState, value: 1) }
    e.post(tap: .cghidEventTap)
}
func click(_ dx: CGFloat, _ dy: CGFloat) {
    let b = frames()[ids[0]]!, p = CGPoint(x: b.minX + dx, y: b.minY + dy)
    post(.mouseMoved, p); pause(0.2); post(.leftMouseDown, p); pause(0.05); post(.leftMouseUp, p); pause(1)
}

/// By (dx, dy) at 800 points a second. `free` says that nothing should stop
/// the group on the way.
func drag(_ what: String, _ dx: CGFloat, _ dy: CGFloat, free: Bool = true) {
    // A window lying over two displays shows only on the one with most of it,
    // so it is taken by a part of its title that can be seen.
    let start = frames()[ids[0]]!
    let on = displays().max { $0.b.intersection(start).width < $1.b.intersection(start).width }!
    let g = CGPoint(x: on.b.contains(CGPoint(x: start.minX + 60, y: start.minY + 6)) ? start.minX + 60 : start.minX + 190, y: start.minY + 6)
    post(.mouseMoved, g); pause(0.2); post(.leftMouseDown, g); pause(0.15)
    told = 0
    let n = max(1, Int(hypot(dx, dy) / 6.4))
    var last = start.minX, jump = 0.0, off = 0.0, jumpAt = 0.0
    for i in 1...n {
        let k = CGFloat(i) / CGFloat(n), p = CGPoint(x: (g.x + dx * k).rounded(), y: (g.y + dy * k).rounded())
        post(.leftMouseDragged, p); pause(0.008)
        let all = frames(), b = all[ids[0]] ?? .null
        if abs(b.minX - last) > 60, told < 6 {
            told += 1
            print("     step of \(Int(b.minX - last)) with the pointer at \(Int(p.x)): \(ids.map { r(all[$0]) }.joined(separator: " | "))")
        }
        if abs(b.minX - last) > jump { jump = abs(b.minX - last); jumpAt = p.x }
        off = max(off, abs((b.minX - start.minX) - (p.x - g.x)))
        last = b.minX
    }
    pause(0.3)
    look("  \(what), held", free ? CGPoint(x: start.minX + dx, y: start.minY + dy) : nil)
    post(.leftMouseUp, CGPoint(x: g.x + dx, y: g.y + dy)); pause(1)
    look("  \(what), let go", free ? CGPoint(x: start.minX + dx, y: start.minY + dy) : nil)
    print("     furthest from the pointer \(Int(off)), biggest step \(Int(jump)) with the pointer at x \(Int(jumpAt))")
}
func shot(_ name: String, _ display: Int) {
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    p.arguments = ["-x", "-D", "\(display)", "shots/\(tag)-\(name).png"]; try? p.run(); p.waitUntilExit()
}

look("at the start", nil)
let home = frames()[ids[0]]!
let a = displays().first { $0.b.contains(home.origin) }!

print("the edges of its own display")
drag("up past the menu bar", 0, -(home.minY - a.b.minY) - 60, free: false)
drag("back down", 0, 200, free: false)
drag("left past the edge", -(home.minX - a.b.minX) - 40, 0, free: false)
drag("back", 200, 0, free: false)

guard let b = displays().first(where: { $0.id != a.id }) else { print("no second display; \(wrong) wrong"); exit(0) }
let onRight = b.b.minX >= a.b.maxX
print("from \(a.scale)x to \(b.scale)x, on its \(onRight ? "right" : "left")")
// On the seam with 200 of its 275 points on the first display, or on the second.
let mostFirst = onRight ? b.b.minX - 200 : a.b.minX - 75
let mostSecond = onRight ? b.b.minX - 75 : a.b.minX - 200
func x() -> CGFloat { frames()[ids[0]]!.minX }
drag("over to the second display", b.b.minX + 300 - x(), 0)
shot("second", 2)
drag("along on it", 200, 0)
click(230, 6); look("  rolled up there", nil)
click(230, 6); look("  and unrolled", nil)
click(247, 6)
print("  at 2x: \(ids.map { r(frames()[$0]) }.joined(separator: " | "))")
shot("second-2x", 2)
let bb = frames()[ids[0]]!
if bb.width == 550 { let p = CGPoint(x: bb.minX + 494, y: bb.minY + 12); post(.mouseMoved, p); pause(0.2); post(.leftMouseDown, p); pause(0.05); post(.leftMouseUp, p); pause(1) }
look("  and back at 1x", nil)
drag("on to the seam, most of it on the second", mostSecond - x(), 0)
drag("along the seam, most of it on the first", mostFirst - x(), 0)
shot("seam-first", 1); shot("seam-second", 2)
drag("off the seam to the second", b.b.minX + 100 - x(), 0)
drag("home again", home.minX - x(), 0)
drag("and over once more", b.b.minX + 300 - x(), 0)
print("\(wrong) wrong")
