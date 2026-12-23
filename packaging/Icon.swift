import AppKit
let image = NSImage(size:NSSize(width:1024,height:1024))
image.lockFocus()
NSGradient(starting:NSColor(calibratedRed:0.06,green:0.25,blue:0.57,alpha:1),ending:NSColor(calibratedRed:0.01,green:0.045,blue:0.13,alpha:1))!.draw(in:NSBezierPath(roundedRect:NSRect(x:54,y:54,width:916,height:916),xRadius:205,yRadius:205),angle:-90)
let mark=NSBezierPath()
for points: [(CGFloat,CGFloat)] in [[(126,337),(388,699),(649,337),(508,337),(388,506),(268,337)],[(515,583),(600,699),(885,337),(739,337),(603,513),(583,486)]]{
    mark.move(to:NSPoint(x:points[0].0,y:points[0].1))
    for p in points.dropFirst(){mark.line(to:NSPoint(x:p.0,y:p.1))}
    mark.close()
}
NSGradient(starting:NSColor(calibratedRed:0.12,green:0.49,blue:1,alpha:1),ending:NSColor(calibratedRed:0.59,green:0.91,blue:1,alpha:1))!.draw(in:mark,angle:80)
image.unlockFocus()
try NSBitmapImageRep(data:image.tiffRepresentation!)!.representation(using:.png,properties:[:])!.write(to:URL(fileURLWithPath:"target/icon.png"))
