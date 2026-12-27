// stage4.swift: docs/spike-macos.md stages 3 to 5, resizing and undocking.
// Pulls the playlist's grip, breaks the seam between Main and the EQ with a
// double-click, moves each part, and docks Main again. Says where every window
// is after each step, and whether they are together. Everything is in points.
import AppKit
import CoreGraphics

setvbuf(stdout, nil, _IOLBF, 0)
let owner = "hurricane-party"
func pause(_ s: Double) { usleep(UInt32(s * 1e6)) }
func list(_ o: CGWindowListOption) -> [[String: Any]] {
    (CGWindowListCopyWindowInfo(o, kCGNullWindowID) as? [[String: Any]] ?? []).filter { ($0[kCGWindowOwnerName as String] as? String) == owner }
}
func box(_ w: [String: Any]) -> CGRect { CGRect(dictionaryRepresentation: w[kCGWindowBounds as String] as! CFDictionary)! }
let ids = list([.optionOnScreenOnly]).filter { box($0).width == 275 }.sorted { box($0).minY < box($1).minY }.map { $0[kCGWindowNumber as String] as! Int }
guard ids.count == 3 else { print("\(ids.count) classic windows on the screen, wanted 3"); exit(2) }
func now() -> [CGRect] {
    let all = list([.optionAll])
    return ids.map { id in all.first { $0[kCGWindowNumber as String] as! Int == id }.map(box) ?? .null }
}
func r(_ b: CGRect) -> String { b.isNull ? "gone" : "\(Int(b.minX)),\(Int(b.minY)) \(Int(b.width))x\(Int(b.height))" }
var wrong = 0
func say(_ what: String, _ ok: Bool) {
    if !ok { wrong += 1 }
    print("\(what): \(now().map(r).joined(separator: " | "))  \(ok ? "right" : "WRONG")")
}
let source = CGEventSource(stateID: .hidSystemState)
func post(_ t: CGEventType, _ p: CGPoint, _ n: Int64 = 1) {
    let e = CGEvent(mouseEventSource: source, mouseType: t, mouseCursorPosition: p, mouseButton: .left)!
    if t != .mouseMoved { e.setIntegerValueField(.mouseEventClickState, value: n) }
    e.post(tap: .cghidEventTap)
}
/// Pulls from a point by (dx, dy), and counts the readings on the way in which
/// a pair of windows that should touch does not.
func pull(_ from: CGPoint, _ dx: CGFloat, _ dy: CGFloat, _ pairs: [(Int, Int)] = []) -> String {
    post(.mouseMoved, from); pause(0.25); post(.leftMouseDown, from); pause(0.15)
    let n = max(1, Int(hypot(dx, dy) / 5))
    var apart = 0, worst: CGFloat = 0, sizes = Set<String>()
    for i in 1...n {
        post(.leftMouseDragged, CGPoint(x: from.x + dx * CGFloat(i) / CGFloat(n), y: from.y + dy * CGFloat(i) / CGFloat(n)))
        pause(0.008)
        let b = now()
        sizes.insert("\(Int(b[2].width))x\(Int(b[2].height))")
        for (u, v) in pairs {
            let gap = abs(b[u].maxY - b[v].minY)
            if gap > 0 { apart += 1; worst = max(worst, gap) }
        }
    }
    pause(0.3); post(.leftMouseUp, CGPoint(x: from.x + dx, y: from.y + dy)); pause(1)
    return "     on the way: apart in \(apart) of \(n * max(1, pairs.count)) readings, worst \(Int(worst)); the playlist was \(sizes.sorted().joined(separator: " "))"
}
func click(_ p: CGPoint, _ times: Int64) {
    post(.mouseMoved, p); pause(0.25)
    for n in 1...times { post(.leftMouseDown, p, n); pause(0.04); post(.leftMouseUp, p, n); pause(0.06) }
    pause(1)
}
func title(_ i: Int) -> CGPoint { let b = now()[i]; return CGPoint(x: b.minX + 60, y: b.minY + 7) }

var b = now()
say("at the start", b[0].maxY == b[1].minY && b[1].maxY == b[2].minY)

// The grip: 25 across, 29 down, in whole steps.
var g = CGPoint(x: b[2].maxX - 5, y: b[2].maxY - 5)
var how = pull(g, 60, 95, [(1, 2)])
b = now(); say("the playlist's grip pulled by 60, 95", b[2].width == 325 && (b[2].height == 203 || b[2].height == 232) && b[1].maxY == b[2].minY && b[2].minX == b[1].minX)
print(how)
g = CGPoint(x: b[2].maxX - 5, y: b[2].maxY - 5)
how = pull(g, -200, -300, [(1, 2)])
b = now(); say("and pushed back past its least", b[2].width == 275 && b[2].height == 116 && b[1].maxY == b[2].minY)
print(how)

// A seam between two that cannot resize moves the group (D35).
let was = b
how = pull(CGPoint(x: b[0].minX + 100, y: b[0].maxY - 2), 40, 30, [(0, 1), (1, 2)])
b = now(); say("the seam under Main pulled by 40, 30", (0..<3).allSatisfy { b[$0].minX == was[$0].minX + 40 && b[$0].minY == was[$0].minY + 30 })
print(how)

// Broken by a double-click: Main goes alone, the other two together.
click(CGPoint(x: b[0].minX + 100, y: b[0].maxY - 2), 2)
let at = now()
_ = pull(title(0), 400, 60)
b = now(); say("its seam double-clicked, Main pulled away", b[0].minX == at[0].minX + 400 && b[1] == at[1] && b[2] == at[2])
_ = pull(title(1), -30, 40)
b = now(); say("the EQ pulled: the playlist goes too, Main stays", b[1].minX == at[1].minX - 30 && b[2].minX == b[1].minX && b[1].maxY == b[2].minY && b[0].minX == at[0].minX + 400)

// Put back to within a few points, it snaps, and the three are one again.
_ = pull(title(0), b[1].minX + 5 - b[0].minX, b[1].minY - 116 - 6 - b[0].minY)
b = now(); say("Main let go 5 and 6 short of the EQ", b[0].minX == b[1].minX && b[0].maxY == b[1].minY)
let whole = b
how = pull(title(0), 60, 20, [(0, 1), (1, 2)])
b = now(); say("Main pulled by 60, 20", (0..<3).allSatisfy { b[$0].minX == whole[$0].minX + 60 && b[$0].minY == whole[$0].minY + 20 })
print(how)
for _ in 0..<10 { _ = pull(title(0), 173, 61); _ = pull(title(0), -173, -61) }
say("after twenty more drags", now() == b)
print("\(wrong) wrong")
