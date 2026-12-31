// Runs the macOS version and uses it with a simulated mouse, over a TextEdit window full of text.
//
// Usage: swiftc -o test macos/test.swift && ./test <program> <folder for screenshots>
//
// Takes over the mouse and TextEdit for about a minute. The terminal needs the Accessibility and
// Screen Recording permissions. Needs a primary screen of at least 1024x768.

import AppKit

let program = URL(fileURLWithPath: CommandLine.arguments[1])
let shots = URL(fileURLWithPath: CommandLine.arguments[2])
let config = FileManager.default.temporaryDirectory.appendingPathComponent("subtitle-hider-test-\(getpid())")
let screen = CGDisplayBounds(CGMainDisplayID())
var failures = 0

func check(_ what: String, _ ok: Bool, _ detail: Any = "") {
    print(ok ? "ok    " : "FAILED", what, detail)
    if !ok { failures += 1 }
}

/// Sleeps while letting AppKit notice changes such as a new active app.
func wait(_ seconds: Double) {
    let end = Date(timeIntervalSinceNow: seconds)
    while Date() < end {
        RunLoop.current.run(mode: .default, before: Date(timeIntervalSinceNow: 0.02))
        usleep(10_000)
    }
}

// MARK: The program

/// Starts the bar at a position measured from the top left of the screen.
func start(_ r: CGRect, blur: Int, tint: Int) -> Process {
    let settings = "rect=\(Int(r.minX)),\(Int(r.minY - screen.height)),\(Int(r.width)),\(Int(r.height))\nblur=\(blur)\ntint=\(tint)\n"
    try! FileManager.default.createDirectory(at: config, withIntermediateDirectories: true)
    try! settings.write(to: config.appendingPathComponent("settings.txt"), atomically: true, encoding: .utf8)
    let p = Process()
    p.executableURL = program
    p.environment = ProcessInfo.processInfo.environment.merging(["SUBTITLE_HIDER_CONFIG_DIR": config.path]) { $1 }
    try! p.run()
    wait(2)
    return p
}

func saved(_ key: String) -> String {
    let text = (try? String(contentsOf: config.appendingPathComponent("settings.txt"), encoding: .utf8)) ?? ""
    let line = text.split(separator: "\n").first { $0.hasPrefix(key + "=") }
    return line.map { String($0.dropFirst(key.count + 1)) } ?? "missing"
}

struct Window {
    let pid: pid_t, layer: Int, bounds: CGRect
}

/// Every window on screen, front to back.
func windows() -> [Window] {
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    return list.compactMap { w in
        guard let pid = w[kCGWindowOwnerPID as String] as? pid_t, let layer = w[kCGWindowLayer as String] as? Int,
            let b = w[kCGWindowBounds as String] as? NSDictionary, let bounds = CGRect(dictionaryRepresentation: b)
        else { return nil }
        return Window(pid: pid, layer: layer, bounds: bounds)
    }
}

/// The bar is the program's highest window level; a menu is any other window it has.
func bar(_ p: Process) -> CGRect {
    windows().filter { $0.pid == p.processIdentifier }.max { $0.layer < $1.layer }?.bounds ?? .null
}

func exited(_ p: Process) -> Bool {
    for _ in 0..<30 where p.isRunning { wait(0.1) }
    return !p.isRunning && p.terminationReason == .exit && p.terminationStatus == 0
}

// MARK: The mouse

func mouse(_ type: CGEventType, _ at: CGPoint, _ button: CGMouseButton = .left) {
    CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: at, mouseButton: button)!.post(tap: .cghidEventTap)
    wait(0.05)
}

func drag(from a: CGPoint, by d: CGVector) {
    let at = { (t: Double) in CGPoint(x: a.x + d.dx * t, y: a.y + d.dy * t) }
    mouse(.mouseMoved, a)
    mouse(.leftMouseDown, a)
    for i in 1...5 { mouse(.leftMouseDragged, at(Double(i) / 5)) }
    mouse(.leftMouseUp, at(1))
    wait(0.3)
}

func click(_ at: CGPoint, _ button: CGMouseButton = .left) {
    mouse(.mouseMoved, at)
    mouse(button == .left ? .leftMouseDown : .rightMouseDown, at, button)
    mouse(button == .left ? .leftMouseUp : .rightMouseUp, at, button)
    wait(0.7)
}

func scroll(_ notches: Int, command: Bool = false) {
    for _ in 0..<abs(notches) {
        let e = CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1, wheel1: Int32(notches.signum()), wheel2: 0, wheel3: 0)!
        e.flags = command ? .maskCommand : []
        e.post(tap: .cghidEventTap)
        wait(0.1)
    }
    wait(0.3)
}

// MARK: The screen

@discardableResult
func shot(_ name: String) -> NSBitmapImageRep {
    let file = shots.appendingPathComponent(name + ".png")
    run("/usr/sbin/screencapture", "-x", file.path)
    return NSBitmapImageRep(data: try! Data(contentsOf: file))!
}

/// The biggest brightness step between neighbouring pixels, 0 to 1. High for readable text.
func sharpness(_ image: NSBitmapImageRep, _ r: CGRect) -> Double {
    let scale = Double(image.pixelsWide) / screen.width
    var most = 0.0
    for y in Int(r.minY * scale)..<Int(r.maxY * scale) {
        var last: Double?
        for x in Int(r.minX * scale)..<Int(r.maxX * scale) {
            guard let c = image.colorAt(x: x, y: y) else { continue }
            let light = Double(c.redComponent + c.greenComponent + c.blueComponent) / 3
            if let last { most = max(most, abs(light - last)) }
            last = light
        }
    }
    return most
}

@discardableResult
func run(_ tool: String, _ arguments: String...) -> Int32 {
    let p = try! Process.run(URL(fileURLWithPath: tool), arguments: arguments)
    p.waitUntilExit()
    return p.terminationStatus
}

func front() -> String { NSWorkspace.shared.frontmostApplication?.localizedName ?? "none" }

// MARK: The test

setvbuf(stdout, nil, _IOLBF, 0)
try! FileManager.default.createDirectory(at: shots, withIntermediateDirectories: true)
check("may control the mouse", CGPreflightPostEventAccess())

let page = FileManager.default.temporaryDirectory.appendingPathComponent("subtitles.txt")
try! String(repeating: String(repeating: "HARDCODED SUBTITLE 1234567890 ", count: 3) + "\n", count: 200).write(to: page, atomically: true, encoding: .utf8)
run("/usr/bin/open", "-a", "TextEdit", page.path)
wait(5)
let editor = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.TextEdit").first?.processIdentifier ?? 0
let text = windows().first { $0.pid == editor && $0.layer == 0 }?.bounds ?? .null
check("TextEdit is open and active", !text.isNull && front() == "TextEdit", "\(text) \(front())")

// Over the left part of the text, wide enough to leave room for moving and resizing.
let first = CGRect(x: text.minX + 40, y: text.minY + 100, width: 400, height: 100)
let inside = first.insetBy(dx: 40, dy: 15)
let outside = inside.offsetBy(dx: 0, dy: 150)

var app = start(first, blur: 50, tint: 0)
check("starts where it was saved", bar(app) == first, bar(app))
var image = shot("1-blur")
check("text beside the bar is sharp", sharpness(image, outside) > 0.4, sharpness(image, outside))
check("text under the bar is blurred", sharpness(image, inside) < 0.08, sharpness(image, inside))

drag(from: CGPoint(x: first.midX, y: first.midY), by: CGVector(dx: 50, dy: 40))
let moved = first.offsetBy(dx: 50, dy: 40)
check("moves", bar(app) == moved, bar(app))

drag(from: CGPoint(x: moved.maxX - 3, y: moved.maxY - 3), by: CGVector(dx: 60, dy: 30))
let sized = CGRect(x: moved.minX, y: moved.minY, width: 460, height: 130)
check("resizes from the corner", bar(app) == sized, bar(app))

drag(from: CGPoint(x: sized.minX + 3, y: sized.midY), by: CGVector(dx: 900, dy: 0))
let narrow = CGRect(x: sized.maxX - 80, y: sized.minY, width: 80, height: 130)
check("stops at the smallest width", bar(app) == narrow, bar(app))
drag(from: CGPoint(x: narrow.minX + 3, y: narrow.midY), by: CGVector(dx: -380, dy: 0))
check("resizes from the left edge", bar(app) == sized, bar(app))
check("saves its position", saved("rect") == "\(Int(sized.minX)),\(Int(sized.minY - screen.height)),460,130", saved("rect"))

let middle = CGPoint(x: sized.midX, y: sized.midY)
mouse(.mouseMoved, middle)
scroll(3)
check("scrolling up blurs more", saved("blur") == "65", saved("blur"))
scroll(-5)
check("scrolling down blurs less", saved("blur") == "40", saved("blur"))
scroll(6, command: true)
check("Cmd+scroll changes the tint", saved("tint") == "30" && saved("blur") == "40", "tint \(saved("tint")) blur \(saved("blur"))")
shot("2-hover")
check("TextEdit stays active", front() == "TextEdit", front())

let close = CGPoint(x: sized.maxX - 18, y: sized.minY + 18)
mouse(.mouseMoved, close)
shot("3-over-x")
mouse(.leftMouseDown, close)
mouse(.leftMouseDragged, middle)
mouse(.leftMouseUp, middle)
wait(0.5)
check("letting go outside the X does nothing", app.isRunning && bar(app) == sized, bar(app))
click(close)
check("the X quits", exited(app))

app = start(first, blur: 50, tint: 50)
check("starts again", bar(app) == first, bar(app))
click(CGPoint(x: first.midX, y: first.midY), .right)
shot("4-menu")
let menu = windows().first { $0.pid == app.processIdentifier && $0.bounds != first }
check("right-click opens a menu", menu != nil, menu.map { "\($0)" } ?? "")
if let menu {
    // Quit is the last row.
    click(CGPoint(x: menu.bounds.minX + 40, y: menu.bounds.maxY - 16))
    check("Quit in the menu quits", exited(app))
}
if app.isRunning { app.terminate() }

let fullscreen = "tell application \"System Events\" to tell process \"TextEdit\" to set value of attribute \"AXFullScreen\" of window 1 to true"
app = start(first, blur: 50, tint: 0)
check("TextEdit accepts going fullscreen", run("/usr/bin/osascript", "-e", fullscreen) == 0)
wait(4)
let stack = windows()
let below = stack.firstIndex { $0.pid == editor && $0.layer == 0 && $0.bounds.width == screen.width }
let above = stack.firstIndex { $0.pid == app.processIdentifier }
check("stays above a fullscreen app", above != nil && below != nil && above! < below!, "bar \(above ?? -1), TextEdit \(below ?? -1)")
image = shot("5-fullscreen")
check("still blurs in fullscreen", sharpness(image, inside) < 0.08 && sharpness(image, outside) > 0.4, "\(sharpness(image, inside)) \(sharpness(image, outside))")
app.terminate()

try? FileManager.default.removeItem(at: config)
print(failures == 0 ? "All passed" : "\(failures) failed")
exit(failures == 0 ? 0 : 1)
