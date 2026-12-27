import Foundation
import CoreGraphics
import ImageIO

let input = URL(fileURLWithPath: CommandLine.arguments[1])
let assets = URL(fileURLWithPath: CommandLine.arguments[2])
let source = CGImageSourceCreateWithURL(input as CFURL, nil)!
let logo = CGImageSourceCreateImageAtIndex(source, 0, nil)!
let canvas = CGContext(data: nil, width: 1024, height: 1024, bitsPerComponent: 8,
                       bytesPerRow: 4096, space: CGColorSpaceCreateDeviceRGB(),
                       bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
let bounds = CGRect(x: 0, y: 0, width: 1024, height: 1024)
canvas.setFillColor(red: 0.065, green: 0.09, blue: 0.27, alpha: 1)
canvas.fill(bounds)
canvas.interpolationQuality = .high
canvas.draw(logo, in: bounds)
for folder in ["AppIcon.appiconset", "Prism.imageset"] {
    let url = assets.appendingPathComponent(folder).appendingPathComponent("Prism.png")
    let file = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil)!
    CGImageDestinationAddImage(file, canvas.makeImage()!, nil)
    precondition(CGImageDestinationFinalize(file))
}
