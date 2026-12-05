"""Build AppIcon.png (1024x1024) from the pixel mark: a white macOS-style tile, the mark scaled
crisply (nearest neighbour) in the middle. Usage: python3 make_icon.py <mark.png> <out.png>"""
import sys
from PIL import Image, ImageDraw, ImageFilter
src = Image.open(sys.argv[1]).convert("RGBA")
# back to the art's own pixel grid (the 512 px file is drawn with 5 px dots), white made clear
cell = int(sys.argv[3]) if len(sys.argv) > 3 else 5
mark = src.resize((src.width // cell, src.height // cell), Image.NEAREST)
ink = mark.convert("L").point(lambda v: 255 if v < 128 else 0)
mark = Image.new("RGBA", mark.size, (0, 0, 0, 255))
mark.putalpha(ink)
mark = mark.crop(mark.getbbox())
S, body, r = 1024, 824, 185  # Apple's grid: 824 px tile on a 1024 canvas
icon = Image.new("RGBA", (S, S), (0, 0, 0, 0))
o = (S - body) // 2
shadow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
ImageDraw.Draw(shadow).rounded_rectangle([o, o + 12, o + body, o + body + 12], r, fill=(0, 0, 0, 70))
icon.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(14)))
ImageDraw.Draw(icon).rounded_rectangle([o, o, o + body, o + body], r, fill=(255, 255, 255, 255), outline=(225, 225, 225, 255), width=2)
target = 600
k = max(1, round(target / max(mark.size)))
m = mark.resize((mark.width * k, mark.height * k), Image.NEAREST)
icon.alpha_composite(m, ((S - m.width) // 2, (S - m.height) // 2 + 6))
icon.save(sys.argv[2])
