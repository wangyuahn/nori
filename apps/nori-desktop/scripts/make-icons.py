"""Writes the app icons from apps/nori-ui/public/nori.png: python3 apps/nori-desktop/scripts/make-icons.py"""
from pathlib import Path
from PIL import Image

root = Path(__file__).resolve().parents[1]
source = Image.open(root.parent / 'nori-ui/public/nori.png').convert('RGBA')
# Centre the artwork on a square, as large as it fits without resampling it.
side = max(source.size)
master = Image.new('RGBA', (side, side), (0, 0, 0, 0))
master.paste(source, ((side - source.width) // 2, (side - source.height) // 2))
big = master.resize((1024, 1024), Image.NEAREST)

icons = root / 'icons'
icons.mkdir(exist_ok=True)
for name, size in (('32x32.png', 32), ('128x128.png', 128), ('128x128@2x.png', 256), ('icon.png', 512)):
    big.resize((size, size), Image.LANCZOS).save(icons / name)
big.save(icons / 'icon.ico', sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
big.save(icons / 'icon.icns', sizes=[(128, 128), (256, 256), (512, 512), (1024, 1024)])
print('icons written to', icons)
