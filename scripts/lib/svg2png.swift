// SVG → 透明底 PNG（macOS 自带 AppKit，无第三方依赖）。用法：swift svg2png.swift in.svg out.png 像素边长
import AppKit

let a = CommandLine.arguments
guard a.count == 4, let img = NSImage(contentsOfFile: a[1]), let px = Int(a[3]) else {
    FileHandle.standardError.write(Data("usage: svg2png.swift in.svg out.png px\n".utf8))
    exit(2)
}
guard let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8, samplesPerPixel: 4,
    hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)
else { exit(1) }
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
NSColor.clear.set()
NSRect(x: 0, y: 0, width: px, height: px).fill(using: .copy)
img.draw(in: NSRect(x: 0, y: 0, width: px, height: px), from: .zero, operation: .sourceOver, fraction: 1)
NSGraphicsContext.restoreGraphicsState()
guard let data = rep.representation(using: .png, properties: [:]) else { exit(1) }
try data.write(to: URL(fileURLWithPath: a[2]))
