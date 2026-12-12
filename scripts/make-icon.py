r"""Convierte img/icons/icon.jpeg en img/icons/icon.ico (iconos de Windows).

Windows incrusta iconos .ico (varios tamaños) en el .exe; el JPEG solo sirve
como fuente. Recorta al cuadrado centrado y genera los tamaños estándar
16..256. Uso:  python scripts\make-icon.py   (requiere Pillow)
"""
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "img" / "icons" / "icon.jpeg"
DST = ROOT / "img" / "icons" / "icon.ico"
SIZES = [(s, s) for s in (16, 24, 32, 48, 64, 128, 256)]


def main() -> None:
    im = Image.open(SRC).convert("RGBA")
    w, h = im.size
    side = min(w, h)
    im = im.crop(((w - side) // 2, (h - side) // 2, (w + side) // 2, (h + side) // 2))
    sizes = [s for s in SIZES if s[0] <= side] or [(side, side)]
    im.save(DST, format="ICO", sizes=sizes)
    check = Image.open(DST)
    print(f"{DST.relative_to(ROOT)}: {sorted(check.ico.sizes())}")


if __name__ == "__main__":
    main()
