// Draws the app icon: target/icon.png for macOS and the .ico file that the Windows build embeds.
// The mark has the same coordinates as `crates/mirage-app/src/art.rs`.
import AppKit

let ridge: [(CGFloat, CGFloat)] = [(0.06, 0.60), (0.31, 0.14), (0.50, 0.42), (0.69, 0.14), (0.94, 0.60)]
let horizon: CGFloat = 0.60
let slices: [(CGFloat, CGFloat, CGFloat)] = [
    (0.045, 0.115, 0.035), (0.165, 0.212, -0.050), (0.240, 0.280, 0.060),
    (0.315, 0.342, -0.045), (0.375, 0.392, 0.030),
]

/// The parts of the ridge at least `height` above the horizon.
func spans(_ height: CGFloat) -> [(CGFloat, CGFloat)] {
    var found: [(CGFloat, CGFloat)] = []
    var start: CGFloat?
    for (a, b) in zip(ridge, ridge.dropFirst()) {
        let (h0, h1) = (horizon - a.1, horizon - b.1)
        if h0 <= height && h1 > height {
            start = a.0 + (b.0 - a.0) * (height - h0) / (h1 - h0)
        } else if h0 > height && h1 <= height, let from = start {
            found.append((from, a.0 + (b.0 - a.0) * (h0 - height) / (h0 - h1)))
            start = nil
        }
    }
    return found
}

func draw(_ size: Int, margin: CGFloat) -> Data {
    let bitmap = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8, samplesPerPixel: 4,
        hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
    let side = CGFloat(size)
    let tile = NSRect(x: 0, y: 0, width: side, height: side).insetBy(dx: side * margin, dy: side * margin)
    let shape = NSBezierPath(roundedRect: tile, xRadius: tile.width * 0.225, yRadius: tile.width * 0.225)
    NSGradient(
        starting: NSColor(deviceRed: 0.965, green: 0.965, blue: 0.965, alpha: 1),
        ending: NSColor(deviceRed: 0.850, green: 0.850, blue: 0.850, alpha: 1))!.draw(in: shape, angle: -90)

    let scale = tile.width * 0.74
    let origin = NSPoint(x: tile.midX - scale / 2, y: tile.midY + scale * 0.565)
    func fill(_ points: [(CGFloat, CGFloat)], _ color: NSColor) {
        let path = NSBezierPath()
        for (n, p) in points.enumerated() {
            let at = NSPoint(x: origin.x + p.0 * scale, y: origin.y - p.1 * scale)
            n == 0 ? path.move(to: at) : path.line(to: at)
        }
        path.close()
        color.setFill()
        path.fill()
    }
    let ink = NSColor(deviceRed: 0.078, green: 0.078, blue: 0.078, alpha: 1)
    fill(ridge, ink)
    // Too fine to see in small icons.
    for (top, bottom, drift) in slices.prefix(size < 32 ? 2 : slices.count) {
        for (a, b) in zip(spans(top * 1.12), spans(bottom * 1.12)) {
            let corners = [
                (a.0 + drift, horizon + top), (a.1 + drift, horizon + top),
                (b.1 + drift, horizon + bottom), (b.0 + drift, horizon + bottom),
            ]
            fill(corners, ink)
        }
    }
    NSGraphicsContext.restoreGraphicsState()
    return bitmap.representation(using: .png, properties: [:])!
}

try draw(1024, margin: 0.098).write(to: URL(fileURLWithPath: "target/icon.png"))

// An .ico file is a directory of images. Windows reads PNG data in it.
let sizes = [16, 24, 32, 48, 64, 128, 256]
let images = sizes.map { draw($0, margin: 0.02) }
func bytes<T: FixedWidthInteger>(_ value: T) -> Data { withUnsafeBytes(of: value.littleEndian) { Data($0) } }
var ico = bytes(UInt16(0)) + bytes(UInt16(1)) + bytes(UInt16(sizes.count))
var offset = 6 + 16 * sizes.count
for (size, image) in zip(sizes, images) {
    ico += [UInt8(size & 0xFF), UInt8(size & 0xFF), 0, 0]
    ico += bytes(UInt16(1)) + bytes(UInt16(32)) + bytes(UInt32(image.count)) + bytes(UInt32(offset))
    offset += image.count
}
images.forEach { ico += $0 }
try ico.write(to: URL(fileURLWithPath: "crates/mirage-app/resources/mirage.ico"))
