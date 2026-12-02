// Draws the Notetaker app icon (1024x1024 PNG): a note page with a microphone.
//   swift make_icon.swift out.png

import AppKit

let size: CGFloat = 1024
let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icon.png"
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size), pixelsHigh: Int(size),
                           bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                           colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)

// background tile (macOS icon grid: 824 px tile centred in 1024)
let tile = NSRect(x: 100, y: 100, width: 824, height: 824)
let tilePath = NSBezierPath(roundedRect: tile, xRadius: 185, yRadius: 185)
NSGradient(starting: NSColor(red: 0.20, green: 0.42, blue: 0.95, alpha: 1),
           ending: NSColor(red: 0.42, green: 0.25, blue: 0.85, alpha: 1))!
    .draw(in: tilePath, angle: -90)

// note page
let page = NSRect(x: 250, y: 215, width: 430, height: 560)
NSColor(white: 0, alpha: 0.18).setFill()
NSBezierPath(roundedRect: page.offsetBy(dx: 0, dy: -14), xRadius: 48, yRadius: 48).fill()
NSColor.white.setFill()
NSBezierPath(roundedRect: page, xRadius: 48, yRadius: 48).fill()
NSColor(red: 0.78, green: 0.82, blue: 0.93, alpha: 1).setFill()
for (i, width) in [300.0, 340.0, 260.0, 320.0, 180.0].enumerated() {
    let y = 640 - CGFloat(i) * 80
    NSBezierPath(roundedRect: NSRect(x: 310, y: y, width: CGFloat(width) * 0.9, height: 30),
                 xRadius: 15, yRadius: 15).fill()
}

// microphone badge
let badge = NSRect(x: 560, y: 190, width: 300, height: 300)
NSColor(white: 0, alpha: 0.2).setFill()
NSBezierPath(ovalIn: badge.offsetBy(dx: 0, dy: -12)).fill()
NSColor(red: 0.98, green: 0.36, blue: 0.36, alpha: 1).setFill()
NSBezierPath(ovalIn: badge).fill()
if let mic = NSImage(systemSymbolName: "mic.fill", accessibilityDescription: nil)?
    .withSymbolConfiguration(.init(pointSize: 170, weight: .semibold)) {
    let tinted = NSImage(size: mic.size, flipped: false) { rect in
        mic.draw(in: rect)
        NSColor.white.set()
        rect.fill(using: .sourceAtop)
        return true
    }
    let s = tinted.size
    tinted.draw(in: NSRect(x: badge.midX - s.width / 2, y: badge.midY - s.height / 2,
                           width: s.width, height: s.height))
}

NSGraphicsContext.current = nil
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
