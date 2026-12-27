// Is a page drawn at all on this Mac, with none of our app in it?
// Four windows, each with a label of AppKit's own and a web view under it:
//   1 as it comes, 2 as wry makes one (no title bar, no background of its own),
//   3 as it comes with DOM rendering kept out of WebKit's GPU process,
//   4 as it comes, over loopback-free HTML with only plain boxes and text.
// After a few seconds it saves what WebKit says each page looks like, and
// waits to be photographed.
import AppKit
import Metal
import WebKit

setvbuf(stdout, nil, _IOLBF, 0)
let html = """
<body style='margin:0;font:20px sans-serif;color:#fff;background:#224'>
<div style='padding:8px'>words on a page <b style='color:#7df'>in blue</b></div>
<div style='height:20px;background:linear-gradient(90deg,#f30,#3f0,#03f)'></div>
<canvas id=c width=200 height=40></canvas>
<div style='width:80px;height:20px;background:#fc0;border-radius:8px'></div>
<div style='width:80px;height:20px;background:#f0f;will-change:transform'></div>
<script>const x=c.getContext('2d');x.fillStyle='#0f8';x.fillRect(0,0,200,40);
document.title=devicePixelRatio+' '+navigator.userAgent</script></body>
"""
let app = NSApplication.shared
app.setActivationPolicy(.regular)
print("Metal device: \(MTLCreateSystemDefaultDevice()?.name ?? "none")")

/// WebKit's own switches, by name.
func features() -> [NSObject] {
    let s = NSSelectorFromString("_features")
    guard WKPreferences.responds(to: s) else { print("no list of features"); return [] }
    return (WKPreferences.perform(s)?.takeUnretainedValue() as? [NSObject]) ?? []
}
let gpu = features().filter { ("\($0.value(forKey: "key") ?? "")").contains("GPUProcess") || ("\($0.value(forKey: "key") ?? "")").contains("AcceleratedDrawing") }
for f in gpu { print("feature \(f.value(forKey: "key") ?? "?") default \(f.value(forKey: "defaultValue") ?? "?")") }

var views: [WKWebView] = [], windows: [NSWindow] = []
let top = NSScreen.screens[0].frame.height
for i in 0..<4 {
    let c = WKWebViewConfiguration()
    if i == 2 {
        let set = NSSelectorFromString("_setEnabled:forFeature:")
        typealias F = @convention(c) (AnyObject, Selector, Bool, AnyObject) -> Void
        for f in gpu where "\(f.value(forKey: "key") ?? "")".contains("DOMRendering") {
            if c.preferences.responds(to: set), let m = class_getMethodImplementation(WKPreferences.self, set) {
                unsafeBitCast(m, to: F.self)(c.preferences, set, false, f)
                print("window 3: \(f.value(forKey: "key") ?? "?") off")
            }
        }
    }
    let r = NSRect(x: 40 + CGFloat(i % 2) * 460, y: top - 340 - CGFloat(i / 2) * 320, width: 420, height: 260)
    let w = NSWindow(contentRect: r, styleMask: i == 1 ? [.borderless] : [.titled], backing: .buffered, defer: false)
    w.title = "window \(i + 1)"
    let v = WKWebView(frame: NSRect(x: 0, y: 0, width: 420, height: 230), configuration: c)
    if i == 1 { v.setValue(false, forKey: "drawsBackground") }
    let l = NSTextField(labelWithString: "AppKit's own words, window \(i + 1)")
    l.frame = NSRect(x: 8, y: 234, width: 400, height: 20)
    w.contentView!.addSubview(v); w.contentView!.addSubview(l)
    v.loadHTMLString(html, baseURL: nil)
    w.makeKeyAndOrderFront(nil)
    views.append(v); windows.append(w)
}
app.activate(ignoringOtherApps: true)
DispatchQueue.main.asyncAfter(deadline: .now() + 6) {
    for (i, v) in views.enumerated() {
        print("window \(i + 1): title \(v.title ?? "none")")
        v.takeSnapshot(with: nil) { image, error in
            if let t = image?.tiffRepresentation, let b = NSBitmapImageRep(data: t), let p = b.representation(using: .png, properties: [:]) {
                try? p.write(to: URL(fileURLWithPath: "shots/snapshot-\(i + 1).png"))
                print("window \(i + 1): snapshot \(p.count) bytes")
            } else { print("window \(i + 1): no snapshot, \(String(describing: error))") }
        }
    }
}
DispatchQueue.main.asyncAfter(deadline: .now() + 45) { exit(0) }
app.run()
