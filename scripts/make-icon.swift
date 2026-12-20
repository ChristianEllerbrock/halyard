// Draws the Halyard app icon as a 1024×1024 PNG: a sail on its mast, hoisted by a halyard
// (the blue line), on a dark rounded square in the One Dark colors the app uses.
//
//   swift scripts/make-icon.swift out.png
//
// scripts/make-icon.sh turns it into assets/Halyard.icns.

import AppKit
import CoreGraphics

let size: CGFloat = 1024
let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icon.png"

func rgb(_ hex: UInt32, _ a: CGFloat = 1) -> CGColor {
    CGColor(
        srgbRed: CGFloat((hex >> 16) & 0xff) / 255,
        green: CGFloat((hex >> 8) & 0xff) / 255,
        blue: CGFloat(hex & 0xff) / 255,
        alpha: a)
}

let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(
    data: nil, width: Int(size), height: Int(size), bitsPerComponent: 8, bytesPerRow: 0,
    space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!

// Coordinates below are top-down, like the design grid.
ctx.translateBy(x: 0, y: size)
ctx.scaleBy(x: 1, y: -1)

// macOS icon grid: an 824-point rounded square, centered, with a soft drop shadow.
let tile = CGRect(x: 100, y: 100, width: 824, height: 824)
let tilePath = CGPath(roundedRect: tile, cornerWidth: 185, cornerHeight: 185, transform: nil)
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: 12), blur: 28, color: rgb(0x000000, 0.35))
ctx.addPath(tilePath)
ctx.setFillColor(rgb(0x21252b))
ctx.fillPath()
ctx.restoreGState()

// Background: One Dark's panel colors, lighter at the top.
ctx.saveGState()
ctx.addPath(tilePath)
ctx.clip()
let bg = CGGradient(
    colorsSpace: space, colors: [rgb(0x353b45), rgb(0x1b1f25)] as CFArray,
    locations: [0, 1])!
ctx.drawLinearGradient(
    bg, start: CGPoint(x: 512, y: 100), end: CGPoint(x: 512, y: 924), options: [])

// Water: two calm bands at the bottom.
ctx.setFillColor(rgb(0x61afef, 0.16))
ctx.fill(CGRect(x: 100, y: 742, width: 824, height: 182))
ctx.setFillColor(rgb(0x61afef, 0.10))
ctx.fill(CGRect(x: 100, y: 800, width: 824, height: 124))

// Hull.
let hull = CGMutablePath()
hull.move(to: CGPoint(x: 268, y: 700))
hull.addLine(to: CGPoint(x: 772, y: 700))
hull.addLine(to: CGPoint(x: 700, y: 772))
hull.addLine(to: CGPoint(x: 340, y: 772))
hull.closeSubpath()
ctx.addPath(hull)
ctx.setFillColor(rgb(0xabb2bf))
ctx.fillPath()

// Mast.
let mastX: CGFloat = 440
ctx.setFillColor(rgb(0xd7dae0))
ctx.fill(CGRect(x: mastX - 10, y: 190, width: 20, height: 510))

// Sail, aft of the mast.
let sail = CGMutablePath()
sail.move(to: CGPoint(x: mastX + 28, y: 206))
sail.addQuadCurve(to: CGPoint(x: 770, y: 664), control: CGPoint(x: 720, y: 360))
sail.addLine(to: CGPoint(x: mastX + 28, y: 664))
sail.closeSubpath()
ctx.addPath(sail)
ctx.setFillColor(rgb(0xf2f4f8))
ctx.fillPath()

// The halyard: from the masthead down to a cleat on deck, in the app's accent blue.
ctx.setStrokeColor(rgb(0x61afef))
ctx.setLineWidth(16)
ctx.setLineCap(.round)
ctx.move(to: CGPoint(x: mastX, y: 190))
ctx.addQuadCurve(to: CGPoint(x: 318, y: 690), control: CGPoint(x: 330, y: 400))
ctx.strokePath()
ctx.setFillColor(rgb(0x61afef))
ctx.fillEllipse(in: CGRect(x: mastX - 26, y: 164, width: 52, height: 52))
ctx.fill(CGRect(x: 290, y: 680, width: 56, height: 20))

ctx.restoreGState()

let image = ctx.makeImage()!
let rep = NSBitmapImageRep(cgImage: image)
let data = rep.representation(using: .png, properties: [:])!
try! data.write(to: URL(fileURLWithPath: out))
print(out)
