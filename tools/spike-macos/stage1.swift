// stage1.swift [owner-name]: docs/spike-macos.md stage 1, the drag loop.
//
// tools/spike-linux/stage1.py for a Mac, step for step, so the numbers compare:
// presses on Main's title strip, drags it right then back at a fixed speed in
// 8 ms steps (a 125 Hz mouse), reads where the window server has the window
// after every step, releases, and keeps reading to catch a runaway. Reports
// D39's numbers: steady lag, the window's update rate, floor = v / rate, excess
// over floor, latency in frames at 60 Hz, and where the window ends up against
// where the cursor says it should be. Everything is in points.
//
// Posting events needs Accessibility for whatever runs this. Without it macOS
// drops them and says nothing, so the pointer is read back first.
import AppKit
import CoreGraphics

let owner = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "hurricane-party"
setvbuf(stdout, nil, _IOLBF, 0)

func now() -> Double { Double(DispatchTime.now().uptimeNanoseconds) / 1e9 }
func pause(_ s: Double) { usleep(UInt32(max(0, s) * 1e6)) }

struct Win { let id: CGWindowID; let b: CGRect }

/// The classic windows are the only ones 275 or 550 points wide and not tall.
func classics() -> [Win] {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
    return all.compactMap { w in
        guard (w[kCGWindowOwnerName as String] as? String) == owner else { return nil }
        let b = CGRect(dictionaryRepresentation: w[kCGWindowBounds as String] as! CFDictionary)!
        guard b.width == 275 || b.width == 550 else { return nil }
        return Win(id: CGWindowID(w[kCGWindowNumber as String] as! Int), b: b)
    }.sorted { $0.b.minY < $1.b.minY }
}

func bounds(_ id: CGWindowID) -> CGRect {
    let a = CGWindowListCopyWindowInfo([.optionIncludingWindow], id) as? [[String: Any]] ?? []
    guard let w = a.first, let d = w[kCGWindowBounds as String] else { return .null }
    return CGRect(dictionaryRepresentation: d as! CFDictionary)!
}

/// Every window at one moment. Asked for one at a time, a window that moved
/// between two answers reads as apart from its neighbour.
func together(_ ids: [CGWindowID]) -> [CGRect] {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    var at: [CGWindowID: CGRect] = [:]
    for w in all { at[CGWindowID(w[kCGWindowNumber as String] as! Int)] = CGRect(dictionaryRepresentation: w[kCGWindowBounds as String] as! CFDictionary)! }
    return ids.map { at[$0] ?? .null }
}

func pointer() -> CGPoint { CGEvent(source: nil)!.location }

let source = CGEventSource(stateID: .hidSystemState)
func post(_ type: CGEventType, _ p: CGPoint) {
    let e = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: p, mouseButton: .left)!
    if type == .leftMouseDown || type == .leftMouseUp { e.setIntegerValueField(.mouseEventClickState, value: 1) }
    e.post(tap: .cghidEventTap)
}

func mean(_ v: [Double]) -> Double { v.isEmpty ? .nan : v.reduce(0, +) / Double(v.count) }
func f(_ v: Double, _ d: Int = 1) -> String { String(format: "%.\(d)f", v) }

let found = classics()
for w in found { print("classic \(w.id): \(w.b)") }
guard let main = found.first else { print("no classic window on the screen"); exit(2) }
let rest = found.dropFirst()

// Does an event land at all?
let probe = CGPoint(x: main.b.midX, y: main.b.maxY + 40)
post(.mouseMoved, probe); pause(0.2)
let got = pointer()
print("pointer sent to \(probe), reads \(got)")
if abs(got.x - probe.x) > 1 || abs(got.y - probe.y) > 1 { print("events are not reaching the screen"); exit(3) }

func run(_ speed: Double, _ dist: Double = 400, _ step: Double = 0.008) {
    let start = bounds(main.id)
    let offsets = rest.map { ($0.id, bounds($0.id).minX - start.minX, bounds($0.id).minY - start.minY) }
    let g = CGPoint(x: start.minX + 60, y: start.minY + 6)   // the title strip, left of the buttons
    post(.mouseMoved, g); pause(0.2)
    post(.leftMouseDown, g); pause(0.15)
    var samples: [(t: Double, c: Double, w: Double)] = []
    var sheared = 0, worst = 0.0
    let t0 = now()
    var cx = g.x
    for sign in [1.0, -1.0] {
        let n = max(1, Int(dist / (speed * step)))
        for _ in 0..<n {
            cx += sign * dist / Double(n)
            post(.leftMouseDragged, CGPoint(x: cx, y: g.y))
            let next = now() + step
            while now() < next {
                let all = together([main.id] + offsets.map { $0.0 })
                let b = all[0]
                samples.append((now() - t0, cx - g.x, b.minX - start.minX))
                for (i, o) in offsets.enumerated() {
                    let e = abs(all[i + 1].minX - b.minX - o.1)
                    if e > 0.5 { sheared += 1; worst = max(worst, e) }
                }
                pause(0.0005)
            }
        }
    }
    let released = now() - t0
    post(.leftMouseUp, CGPoint(x: cx, y: g.y))
    var after: [Double] = []
    let end = now() + 0.4
    while now() < end { after.append(bounds(main.id).minX - start.minX); pause(0.002) }

    // Steady state: the middle 60 % of the way out.
    let out = samples.filter { $0.c > 0 && $0.t < released / 2 }
    let mid = Array(out[Int(Double(out.count) * 0.2)..<Int(Double(out.count) * 0.8)])
    let lag = mean(mid.map { $0.c - $0.w })
    let changes = zip(mid, mid.dropFirst()).filter { $0.0.w != $0.1.w }.count
    let span = mid.count > 1 ? mid.last!.t - mid.first!.t : 1
    let rate = Double(changes) / span
    let floor = rate > 0 ? speed / rate : .nan
    let movesAfter = Set(after).count - 1
    print("v=\(Int(speed)) pt/s  lag \(f(lag))  rate \(f(rate))/s  floor \(f(floor))  excess \(f(lag - floor))  "
        + "latency \(f(lag / speed * 60, 2)) frames  end offset \(f(after.last ?? .nan))  "
        + "moves after release \(movesAfter)  samples \(samples.count)")
    print("   apart mid-drag in \(sheared) of \(samples.count * offsets.count) readings, worst \(f(worst)) pt; at rest: "
        + offsets.map { o in f(bounds(o.0).minX - bounds(main.id).minX - o.1) + "," + f(bounds(o.0).minY - bounds(main.id).minY - o.2) }
            .joined(separator: " "))
    pause(0.3)
}

// Three rounds: one number from a shared machine says little.
for _ in 0..<(CommandLine.arguments.count > 2 ? Int(CommandLine.arguments[2])! : 3) { for v in [200.0, 800, 3000] { run(v) } }
