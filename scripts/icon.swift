// Draws the app icon: three strokes of ink on paper, the middle one in the voice colour.
//   swift scripts/icon.swift   → packaging/mac/Murmur.icns and packaging/windows/murmur.ico
import AppKit

func png(_ size: Int, inset: CGFloat) -> Data {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8, samplesPerPixel: 4,
                               hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let s = CGFloat(size), card = NSRect(x: 0, y: 0, width: s, height: s).insetBy(dx: s * inset, dy: s * inset), w = card.width
    let paper = NSBezierPath(roundedRect: card, xRadius: w * 0.225, yRadius: w * 0.225)
    NSGradient(starting: NSColor(red: 1, green: 1, blue: 1, alpha: 1), ending: NSColor(red: 0.93, green: 0.94, blue: 0.95, alpha: 1))!.draw(in: paper, angle: -90)
    let ink = NSColor(red: 0.086, green: 0.094, blue: 0.106, alpha: 1), voice = NSColor(red: 0.059, green: 0.616, blue: 0.455, alpha: 1)
    for (x, height, colour) in [(-0.21, 0.30, ink), (0.0, 0.56, voice), (0.21, 0.30, ink)] {
        let r = NSRect(x: card.midX + w * x - w * 0.055, y: card.midY - w * height / 2, width: w * 0.11, height: w * height)
        colour.setFill()
        NSBezierPath(roundedRect: r, xRadius: r.width / 2, yRadius: r.width / 2).fill()
    }
    return rep.representation(using: .png, properties: [:])!
}

// Mac icons leave a margin around the card; Windows icons fill the square.
let set = FileManager.default.temporaryDirectory.appendingPathComponent("Murmur.iconset")
try? FileManager.default.createDirectory(at: set, withIntermediateDirectories: true)
for n in [16, 32, 128, 256, 512] {
    try! png(n, inset: 0.098).write(to: set.appendingPathComponent("icon_\(n)x\(n).png"))
    try! png(n * 2, inset: 0.098).write(to: set.appendingPathComponent("icon_\(n)x\(n)@2x.png"))
}
let p = Process()
p.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
p.arguments = ["-c", "icns", set.path, "-o", "packaging/mac/Murmur.icns"]
try! p.run()
p.waitUntilExit()

let sizes = [16, 20, 24, 32, 40, 48, 64, 256], images = sizes.map { png($0, inset: 0.02) }
func le<T: FixedWidthInteger>(_ v: T) -> Data { withUnsafeBytes(of: v.littleEndian) { Data($0) } }
var ico = le(UInt16(0)) + le(UInt16(1)) + le(UInt16(sizes.count)), at = 6 + 16 * sizes.count
for (n, d) in zip(sizes, images) {
    ico += Data([UInt8(n % 256), UInt8(n % 256), 0, 0]) + le(UInt16(1)) + le(UInt16(32)) + le(UInt32(d.count)) + le(UInt32(at))
    at += d.count
}
images.forEach { ico += $0 }
try! ico.write(to: URL(fileURLWithPath: "packaging/windows/murmur.ico"))
try! png(512, inset: 0.098).write(to: URL(fileURLWithPath: "/tmp/murmur-icon.png"))
