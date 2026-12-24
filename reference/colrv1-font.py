"""Writes fixtures/colrv1.ttf, the COLRv1 font the text tests draw with.

Run: uv run --with fonttools reference/colrv1-font.py
"""

from pathlib import Path

from fontTools.colorLib.builder import buildCOLR
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables import otTables as ot

RED, GREEN, BLUE = range(3)


def box(x0, y0, x1, y1):
    pen = TTGlyphPen(None)
    pen.moveTo((x0, y0))
    for p in [(x0, y1), (x1, y1), (x1, y0)]:
        pen.lineTo(p)
    pen.closePath()
    return pen.glyph()


def solid(color):
    return {"Format": ot.PaintFormat.PaintSolid, "PaletteIndex": color, "Alpha": 1.0}


def filled(glyph, paint):
    return {"Format": ot.PaintFormat.PaintGlyph, "Glyph": glyph, "Paint": paint}


def stops(*colors):
    return {"Extend": "pad", "ColorStop": [{"StopOffset": i / (len(colors) - 1), "PaletteIndex": c, "Alpha": 1.0} for i, c in enumerate(colors)]}


paints = {
    "solid": filled("em", solid(RED)),
    "masked": {
        "Format": ot.PaintFormat.PaintComposite,
        "CompositeMode": "src_in",
        "SourcePaint": filled("em", solid(GREEN)),
        "BackdropPaint": filled("left", solid(RED)),
    },
    "linear": filled("em", {"Format": ot.PaintFormat.PaintLinearGradient, "ColorLine": stops(RED, BLUE), "x0": 0, "y0": 0, "x1": 1000, "y1": 0, "x2": 0, "y2": 1000}),
    "radial": filled("em", {"Format": ot.PaintFormat.PaintRadialGradient, "ColorLine": stops(RED, BLUE), "x0": 500, "y0": 500, "r0": 0, "x1": 500, "y1": 500, "r1": 500}),
    "moved": {"Format": ot.PaintFormat.PaintTranslate, "dx": 500, "dy": 500, "Paint": {"Format": ot.PaintFormat.PaintScale, "scaleX": 0.5, "scaleY": 0.5, "Paint": filled("em", solid(BLUE))}},
    "sweep": filled("em", {"Format": ot.PaintFormat.PaintSweepGradient, "ColorLine": stops(RED, BLUE), "centerX": 500, "centerY": 500, "startAngle": 0, "endAngle": 360}),
    "clipped": {
        "Format": ot.PaintFormat.PaintComposite,
        "CompositeMode": "src_in",
        "SourcePaint": filled("em", solid(GREEN)),
        "BackdropPaint": filled("em", solid(RED)),
    },
}
shapes = {".notdef": box(0, 0, 1, 1), "em": box(0, 0, 1000, 1000), "left": box(0, 0, 500, 1000)}
blank = TTGlyphPen(None).glyph()

font = FontBuilder(1000, isTTF=True)
order = [*shapes, *paints]
font.setupGlyphOrder(order)
font.setupCharacterMap({ord("A") + i: name for i, name in enumerate(paints)})
font.setupGlyf({**shapes, **{name: blank for name in paints}})
font.setupHorizontalMetrics({name: (1000, 0) for name in order})
font.setupHorizontalHeader(ascent=1000, descent=0)
font.setupNameTable({"familyName": "mddog COLRv1", "styleName": "Regular", "psName": "mddogCOLRv1-Regular"})
font.setupOS2(sTypoAscender=1000, sTypoDescender=0, usWinAscent=1000, usWinDescent=0)
font.setupPost()
font.setupCPAL([[(1, 0, 0, 1), (0, 1, 0, 1), (0, 0, 1, 1)]])
boxes = {name: (0, 0, 1000, 1000) for name in paints if name != "moved"}
boxes["clipped"] = (0, 0, 975, 1000)
font.font["COLR"] = buildCOLR(paints, version=1, clipBoxes=boxes, glyphMap=font.font.getReverseGlyphMap())
font.font["head"].created = font.font["head"].modified = 0
font.font.recalcTimestamp = False
font.save(Path(__file__).parent.parent / "fixtures/colrv1.ttf")
