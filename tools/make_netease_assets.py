"""Build the two icon assets for the NetEase edition from the square source art:
  assets/netease-wheel.png     1024x1024, circular, transparent corners (the control panel's overlay badge)
  assets/netease_icon_rgba.bin 256x256 straight RGBA8, row-major, 262144 bytes (the radio wheel icon the DLL uploads)
"""
import os
from PIL import Image, ImageDraw

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = os.path.join(ROOT, "assets", "netease-icon.png")

im = Image.open(SRC).convert("RGBA")
side = min(im.size)
im = im.crop(((im.width - side) // 2, (im.height - side) // 2, (im.width + side) // 2, (im.height + side) // 2))

# circular badge
badge = im.resize((1024, 1024), Image.LANCZOS)
mask = Image.new("L", (1024, 1024), 0)
ImageDraw.Draw(mask).ellipse((0, 0, 1023, 1023), fill=255)
badge.putalpha(mask)
badge.save(os.path.join(ROOT, "assets", "netease-wheel.png"))

# wheel icon: 256x256 straight RGBA, the same circular badge on transparent corners
icon = im.resize((256, 256), Image.LANCZOS)
small = Image.new("L", (256, 256), 0)
ImageDraw.Draw(small).ellipse((0, 0, 255, 255), fill=255)
icon.putalpha(small)
out = os.path.join(ROOT, "assets", "minuo_radio_icon_rgba.bin")
open(out, "wb").write(icon.tobytes())
print("netease-wheel.png", badge.size, "| minuo_radio_icon_rgba.bin", os.path.getsize(out), "bytes")
