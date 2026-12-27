// stage2.swift [owner-name]: docs/spike-macos.md stages 2 and 7, what is in
// front of what. Puts another app's window over part of the group, clicks as a
// person would, and prints the windows front to back after each click.
//
//   stage2           the harness
//   stage2 --cover X   the other app: one plain window from X points across,
//                      which it starts itself and ends itself
import AppKit
import CoreGraphics

setvbuf(stdout, nil, _IOLBF, 0)

if let i = CommandLine.arguments.firstIndex(of: "--cover") {
    let app = NSApplication.shared
    app.setActivationPolicy(.regular)
    let h = NSScreen.screens[0].frame.height
    let w = NSWindow(contentRect: NSRect(x: Double(CommandLine.arguments[i + 1])!, y: h - 520, width: 420, height: 420),
                     styleMask: [.titled], backing: .buffered, defer: false)
    w.title = "cover"
    w.backgroundColor = .systemOrange
    w.makeKeyAndOrderFront(nil)
    app.activate(ignoringOtherApps: true)
    // Never outlives the harness by much, whatever becomes of it.
    DispatchQueue.main.asyncAfter(deadline: .now() + 90) { exit(0) }
    app.run()
}

let owner = "hurricane-party"
func pause(_ s: Double) { usleep(UInt32(s * 1e6)) }

struct Win { let id: Int; let owner: String; let b: CGRect; let layer: Int }
func onScreen() -> [Win] {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as! [[String: Any]]
    return all.map { w in
        Win(id: w[kCGWindowNumber as String] as! Int,
            owner: (w[kCGWindowOwnerName as String] as? String) ?? "",
            b: CGRect(dictionaryRepresentation: w[kCGWindowBounds as String] as! CFDictionary)!,
            layer: w[kCGWindowLayer as String] as! Int)
    }
}

let classic = onScreen().filter { $0.owner == owner && ($0.b.width == 275 || $0.b.width == 550) }.sorted { $0.b.minY < $1.b.minY }
guard classic.count == 3 else { print("\(classic.count) classic windows on the screen, wanted 3"); exit(2) }
var names = [classic[0].id: "MAIN", classic[1].id: "EQ", classic[2].id: "LIST"]
for w in onScreen() where w.owner == owner && w.b.width >= 600 { names[w.id] = "library" }

/// The other app, from `x` points across. The classic windows are at 120 and
/// 275 wide: from 200 it covers all but their left edge, and from 420 none of
/// them.
func other(_ x: Int) -> Process {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
    p.arguments = ["--cover", "\(x)"]
    try! p.run()
    pause(2)
    for w in onScreen() where w.owner != owner && w.b.width == 420 { names[w.id] = "[cover]" }
    return p
}
var cover = other(200)

/// Every change to what is on the screen, and when, for `s` seconds.
func watch(_ s: Double) {
    let t0 = Date(); var last = ""
    while Date().timeIntervalSince(t0) < s {
        let is_ = onScreen().compactMap { names[$0.id] }.joined(separator: " > ")
        if is_ != last { print(String(format: "   %5.2f s  ", Date().timeIntervalSince(t0)) + is_); last = is_ }
        usleep(20000)
    }
}
func show(_ what: String) {
    let order = onScreen().compactMap { w in names[w.id].map { $0 + (w.layer == 0 ? "" : "(level \(w.layer))") } }
    let front = NSWorkspace.shared.frontmostApplication?.localizedName ?? "nobody"
    let pad = what.padding(toLength: 46, withPad: " ", startingAt: 0)
    print("\(pad) front to back: \(order.joined(separator: " > "))   active: \(front)")
}

let source = CGEventSource(stateID: .hidSystemState)
func post(_ t: CGEventType, _ p: CGPoint, _ n: Int64 = 1) {
    let e = CGEvent(mouseEventSource: source, mouseType: t, mouseCursorPosition: p, mouseButton: .left)!
    e.setIntegerValueField(.mouseEventClickState, value: t == .mouseMoved ? 0 : n)
    e.post(tap: .cghidEventTap)
}
func click(_ p: CGPoint, times: Int = 1) {
    post(.mouseMoved, p); pause(0.15)
    for n in 1...times { post(.leftMouseDown, p, Int64(n)); pause(0.04); post(.leftMouseUp, p, Int64(n)); pause(0.06) }
    pause(0.9)
}
func at(_ i: Int, _ dx: CGFloat, _ dy: CGFloat) -> CGPoint {
    let b = onScreen().first { $0.id == classic[i].id }?.b ?? classic[i].b
    return CGPoint(x: b.minX + dx, y: b.minY + dy)
}
let onCover = CGPoint(x: 560, y: 480)

show("the other app opened over them")
click(at(0, 40, 6)); show("clicked Main's title")
click(onCover); show("clicked the other app")
click(at(1, 40, 6)); show("clicked the EQ's title")
click(at(2, 40, 6)); show("clicked the playlist's title")
click(onCover); show("clicked the other app")
click(at(2, 40, 60)); show("clicked inside the playlist")
click(onCover); show("clicked the other app")

// The first click on a button of a window while another app is in front: once
// as fast as a click gets, once as a person's. The other app stands aside, or
// it would be over the button.
cover.terminate(); pause(1); cover = other(420)
for held in [0.03, 0.12] {
var took = 0
for _ in 0..<10 {
    click(onCover)
    let before = onScreen().first { $0.id == classic[1].id }!.b.height
    let p = at(1, 264, 6)
    post(.mouseMoved, p); pause(0.05); post(.leftMouseDown, p); pause(held); post(.leftMouseUp, p); pause(0.6)
    if onScreen().first(where: { $0.id == classic[1].id })!.b.height != before { took += 1 }
}
print("the EQ's roll-up button took the first click, from another app, held \(Int(held * 1000)) ms, \(took) times in 10")
// The same with the app already in front, to know the button is where it is.
}
click(at(1, 40, 6)); var second = 0
for _ in 0..<4 {
    let before = onScreen().first { $0.id == classic[1].id }!.b.height
    click(at(1, 264, 6))
    if onScreen().first(where: { $0.id == classic[1].id })!.b.height != before { second += 1 }
}
print("and with the player in front, \(second) times in 4")
cover.terminate(); pause(1); cover = other(200)
click(onCover); show("clicked the other app")

// Shaded, Main floats and takes its group with it (D61).
click(at(0, 40, 6), times: 2); show("double-clicked Main's title: rolled up")
for i in 0..<3 { if let w = onScreen().first(where: { $0.id == classic[i].id }) { print("   \(names[w.id]!) \(w.b)") } }
click(onCover); show("clicked the other app")
// The strip is the mini-player now, so its roll-up button and not its title.
click(at(0, 230, 6)); show("clicked its roll-up button: unrolled")
for i in 0..<3 { if let w = onScreen().first(where: { $0.id == classic[i].id }) { print("   \(names[w.id]!) \(w.b)") } }

// Main's minimise button, the first of the four at the right of its title. The
// other app covers it, so it goes first.
cover.terminate(); pause(1)
show("the other app closed")
let m = at(0, 213, 7)
post(.mouseMoved, m); pause(0.3); post(.leftMouseDown, m); pause(0.05); post(.leftMouseUp, m)
print("clicked Main's minimise"); watch(4); show("four seconds on")
let left = onScreen().filter { names[$0.id] != nil }.map { names[$0.id]! }
print("   still on the screen: \(left)")
func run(_ tool: String, _ args: [String]) {
    let p = Process(); p.executableURL = URL(fileURLWithPath: tool); p.arguments = args
    try? p.run(); p.waitUntilExit()
}
run("/usr/sbin/screencapture", ["-x", "shots/minimised.png"])
// Back as the Dock does it: the app is asked to open again.
if CommandLine.arguments.count > 1 {
    run("/usr/bin/open", [CommandLine.arguments[1]]); watch(3); show("opened again, as a click in the Dock does")
    for i in 0..<3 { if let w = onScreen().first(where: { $0.id == classic[i].id }) { print("   \(names[w.id]!) \(w.b)") } }
} else if let app = NSWorkspace.shared.runningApplications.first(where: { $0.localizedName == owner }) {
    print("   activate: \(app.activate())"); pause(1.5); show("activated, as Cmd+Tab does")
}
