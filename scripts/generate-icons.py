"""Render the QuickDownload mark into desktop installer icon formats."""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

SIZE = 1024
ROOT = Path(__file__).resolve().parent.parent
ICONS = ROOT / 'src-tauri' / 'icons'
FOREGROUND = (215, 237, 145, 255)


def mark_stroke(draw, points, width=65):
    draw.line(points, fill=FOREGROUND, width=width, joint='curve')
    radius = width / 2
    for x, y in (points[0], points[-1]):
        draw.ellipse((x-radius, y-radius, x+radius, y+radius), fill=FOREGROUND)


def render():
    shadow = Image.new('L', (SIZE, SIZE))
    ImageDraw.Draw(shadow).rounded_rectangle((97, 121, 927, 951), radius=182, fill=105)
    shadow = shadow.filter(ImageFilter.GaussianBlur(28))
    icon = Image.new('RGBA', (SIZE, SIZE), (8, 18, 14, 0))
    icon.putalpha(shadow)

    face = Image.new('RGBA', icon.size)
    amplitude = (25, 45, 29)
    base = (12, 35, 27)
    draw_face = ImageDraw.Draw(face)
    for row in range(SIZE):
        factor = 1 - row / (SIZE - 1)
        color = tuple(value + round(delta * factor) for value, delta in zip(base, amplitude))
        draw_face.line(((0, row), (SIZE, row)), fill=(*color, 255))
    mask = Image.new('L', icon.size)
    ImageDraw.Draw(mask).rounded_rectangle((97, 84, 927, 914), radius=182, fill=255)
    face.putalpha(mask)
    ImageDraw.Draw(face).rounded_rectangle((99, 86, 925, 912), radius=179,
                                              outline=(75, 112, 79, 255), width=3)
    icon.alpha_composite(face)

    mark = ImageDraw.Draw(icon)
    mark_stroke(mark, [(512, 243), (512, 546)])
    mark_stroke(mark, [(393, 425), (512, 546), (631, 425)])
    mark_stroke(mark, [(298, 576), (298, 686), (302, 704), (313, 719),
                       (330, 725), (694, 725), (712, 719), (723, 704),
                       (727, 686), (727, 576)])
    return icon


def main():
    ICONS.mkdir(parents=True, exist_ok=True)
    icon = render()
    icon.save(ICONS / 'icon.png', optimize=True)
    for size, name in ((32, '32x32.png'), (128, '128x128.png'), (256, '128x128@2x.png')):
        icon.resize((size, size), Image.Resampling.LANCZOS).save(ICONS / name, optimize=True)
    icon.save(ICONS / 'icon.ico', sizes=[(16,16), (24,24), (32,32), (48,48), (64,64), (128,128), (256,256)])
    icon.save(ICONS / 'icon.icns')


if __name__ == '__main__':
    main()
