import AppKit

// Reuse the desktop logo, composited on opaque navy for iOS.
let input = NSImage(contentsOfFile: CommandLine.arguments[1])!
let assets = URL(fileURLWithPath: CommandLine.arguments[2])
let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 1024, pixelsHigh: 1024,
    bitsPerSample: 8, samplesPerPixel: 3, hasAlpha: false, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
NSColor(srgbRed: 0.065, green: 0.09, blue: 0.27, alpha: 1).setFill()
let bounds = NSRect(x: 0, y: 0, width: 1024, height: 1024)
bounds.fill()
input.draw(in: bounds)
NSGraphicsContext.restoreGraphicsState()
let png = bitmap.representation(using: .png, properties: [:])!
try png.write(to: assets.appendingPathComponent("AppIcon.appiconset/Prism.png"))
try png.write(to: assets.appendingPathComponent("Prism.imageset/Prism.png"))
