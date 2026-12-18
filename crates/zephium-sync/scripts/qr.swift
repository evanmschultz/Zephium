// Writes the text on standard input as a QR code PNG to the path given as
// the only argument. pair-qr.sh passes the pairing link on standard input,
// never as an argument, so it is not in any process list.
//
// Usage: /usr/bin/swift qr.swift OUTPUT.png < text

import CoreGraphics
import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// The longest text read; a pairing link is far shorter.
let maxInputBytes = 4096
/// About this many pixels a side, margin included.
let targetSide: CGFloat = 600
/// The white quiet zone around the code, in modules; scanners need four.
let marginModules: CGFloat = 4

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("qr.swift: \(message)\n".utf8))
    exit(1)
}

let arguments = CommandLine.arguments
guard arguments.count == 2 else {
    FileHandle.standardError.write(Data("usage: qr.swift OUTPUT.png < text\n".utf8))
    exit(2)
}
let output = URL(fileURLWithPath: arguments[1])

let input = FileHandle.standardInput.readDataToEndOfFile()
guard input.count <= maxInputBytes else { fail("the input is too long") }
guard
    let text = String(data: input, encoding: .utf8)?
        .trimmingCharacters(in: .whitespacesAndNewlines),
    !text.isEmpty
else { fail("no text on standard input") }

let generator = CIFilter.qrCodeGenerator()
generator.message = Data(text.utf8)
generator.correctionLevel = "M"
guard let code = generator.outputImage else { fail("Core Image made no code") }

// Whole pixels per module and nearest sampling keep every edge sharp.
let modules = code.extent.width
let scale = max(1, (targetSide / (modules + 2 * marginModules)).rounded(.down))
let side = (modules + 2 * marginModules) * scale
let placed = code
    .samplingNearest()
    .transformed(by: CGAffineTransform(scaleX: scale, y: scale))
    .transformed(by: CGAffineTransform(
        translationX: marginModules * scale - code.extent.minX * scale,
        y: marginModules * scale - code.extent.minY * scale))
let canvas = CGRect(x: 0, y: 0, width: side, height: side)
let image = placed.composited(over: CIImage(color: .white).cropped(to: canvas))

let context = CIContext(options: [.workingColorSpace: NSNull()])
guard let rendered = context.createCGImage(image, from: canvas) else {
    fail("the code could not be drawn")
}
guard
    let destination = CGImageDestinationCreateWithURL(
        output as CFURL, UTType.png.identifier as CFString, 1, nil)
else { fail("cannot write \(output.path)") }
CGImageDestinationAddImage(destination, rendered, nil)
guard CGImageDestinationFinalize(destination) else { fail("cannot write \(output.path)") }
